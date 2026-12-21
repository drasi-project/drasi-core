// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! In-process application delivery from the graph.
//!
//! The graph polls this reaction directly: there is no Reaction trait adapter,
//! extra processing queue, subscription forwarder or callback task. Channel
//! delivery is acceptance-only; callbacks complete at their returned future.
//! Neither boundary establishes durable or exactly-once external effects.
//!
//! A reaction whose constructor declares a snapshot input
//! ([`super::ApplicationConstructor::snapshot_input`]) receives its starting
//! state at every start, before any change: for each input stream, one
//! envelope on its bootstrap input port (`bootstrap`) holding the stream's
//! whole current contents (no operations when its producer holds nothing),
//! which replaces what the application holds for that stream. The changes
//! after it follow on `in`, with no gap and no duplicate. A reaction that
//! must see every change ([`ApplicationReaction::with_covered_changes`])
//! also receives, on [`COVERED_PORT`], the changes the starting state
//! already covers, instead of having them skipped.

use std::{
    any::Any,
    collections::{BTreeMap, HashMap},
    future::Future,
    num::NonZeroUsize,
    panic::AssertUnwindSafe,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use crate::graph::{
    BootstrapPorts, Component, ComponentControl, ComponentDescriptor, ComponentId, ComponentPanic,
    Endpoint, InputBinding, InputEnvelope, ObserverDelivery, OutputCursor, PipeRequirements,
    PortDescriptor, PortDirection, PortId, PortKind, Reaction, ReactionCompletion,
    SchemaDescriptor, StartContext, StopContext, StreamId,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use futures::{future::BoxFuture, FutureExt};
use tokio::sync::{mpsc, Mutex};

const INPUT_PORT: &str = "in";

/// The input port on which a reaction that hands over covered changes
/// ([`ApplicationReaction::with_covered_changes`]) receives each change its
/// starting state already covers.
pub const COVERED_PORT: &str = "covered";

/// A failure of an [`ApplicationReaction`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ApplicationReactionError {
    /// The requested channel capacity is larger than the runtime supports.
    #[error("application channel capacity {capacity} exceeds the runtime maximum {maximum}")]
    Capacity {
        /// The requested capacity.
        capacity: usize,
        /// The largest supported capacity.
        maximum: usize,
    },
    /// The reaction received input while not running.
    #[error("application reaction is not running")]
    NotRunning,
    /// A previous stop has not finished.
    #[error("application reaction must finish stop before starting or handling more input")]
    CleanupRequired,
    /// Input arrived on a port the reaction does not declare.
    #[error("application reaction received an undeclared input port: {0}")]
    InputPort(PortId),
    /// The input's schema differs from the reaction's declared schema.
    #[error("input schema differs from the application reaction's full schema descriptor")]
    SchemaMismatch,
    /// The application dropped its receiver.
    #[error("application receiver is closed")]
    ReceiverClosed,
    /// The application callback panicked.
    #[error("application callback panicked: {0}")]
    CallbackPanicked(String),
    /// An earlier callback panic poisoned the callback.
    #[error("application callback was poisoned by a panic; replace the component")]
    CallbackPoisoned,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Stopped,
    Running,
    CleanupRequired,
}

struct Callback {
    handler: Box<dyn FnMut(InputEnvelope) -> BoxFuture<'static, Result<()>> + Send>,
    pending: Option<BoxFuture<'static, Result<()>>>,
    poisoned: bool,
}

enum Delivery {
    Channel(mpsc::Sender<InputEnvelope>, Arc<UnreadApplication>),
    // Component calls are exclusively borrowed. get_mut avoids a lock
    // on the data path while allowing Send-only futures in a Sync component.
    Callback(Mutex<Callback>),
}

/// An application-owned destination that the graph itself polls.
///
/// Connect a producer's declared output to [`Self::input`]. When building a
/// complete batch, use `ComponentBatch::builder().reaction(Box::new(reaction))`;
/// when connecting to an existing node, use the node-first API below.
/// The schema is explicit; use `QueryChangeCodec::schema().descriptor().clone()`
/// for query results. To start from a query's current results, declare the
/// reaction in a graph definition with a snapshot input
/// ([`super::snapshot_input`]) and build it for its context
/// ([`Self::channel_for`], [`Self::callback_for`]).
/// The external receiver/callback binding is deliberately not reconstructible
/// from a configuration snapshot and never crosses a plugin ABI.
///
/// This preconstructed reaction requires a `DrasiLib` built with
/// `with_allow_external_component_ids(true)`. Its generated UUID is independent
/// of the validated name supplied at admission.
///
/// ```no_run
/// use std::num::NonZeroUsize;
/// use drasi_lib::{ComponentName, DrasiLib, definition::GraphDefinition, graph::*};
/// use drasi_lib::application::ApplicationReaction;
/// use drasi_lib::management::Request;
///
/// async fn connect(
///     drasi: &DrasiLib,
///     query_output: Endpoint,
/// ) -> anyhow::Result<(ComponentHandle, tokio::sync::mpsc::Receiver<InputEnvelope>)> {
///     let (reaction, receiver) = ApplicationReaction::channel(
///         ComponentId::generate(), QueryChangeCodec::schema().descriptor().clone(),
///         NonZeroUsize::new(64).unwrap(),
///     )?;
///     let input = reaction.input();
///     let name = ComponentName::try_new("application")?;
///     let batch = ComponentBatch::builder()
///         .reaction(name.clone(), Box::new(reaction))
///         .connect(
///             EdgeDefinition::new(query_output, input),
///             Box::new(BoundedPipeConfig { capacity: 64 }),
///         )
///         .build()?;
///     let outcome = drasi
///         .apply(Request::merge(GraphDefinition::new()))
///         .provide(batch)
///         .await?;
///     drasi.settled(outcome.revision()).await?;
///     let component = drasi.graph_control()?.component_handle_by_name(&name)?;
///     component.wait_created().await?;
///     // Start a stopped instance, or await this handle on a running instance,
///     // before publishing input. Apply a caller-chosen readiness deadline.
///     Ok((component, receiver))
/// }
/// ```
pub struct ApplicationReaction {
    descriptor: ComponentDescriptor,
    delivery: Delivery,
    state: State,
    properties: Option<HashMap<String, serde_json::Value>>,
    starting: StartingState,
}

/// What a reaction with a snapshot input needs to read its starting state.
#[derive(Default)]
struct StartingState {
    /// The graph the reaction runs in; set for a reaction built for a
    /// definition context.
    graph: Option<Arc<str>>,
    /// The bootstrap input of the snapshot input, when the descriptor has one.
    port: Option<PortId>,
    ports: Option<BootstrapPorts>,
    control: Option<ComponentControl>,
    bindings: Vec<InputBinding>,
    /// Where this activation's starting state cut each producer's output.
    cuts: BTreeMap<StreamId, OutputCursor>,
    /// Hand the changes the starting state covers to the application, on
    /// [`COVERED_PORT`], instead of skipping them.
    covered_changes: bool,
}

impl ApplicationReaction {
    /// Bounded, volatile handoff, with no worker or completion receipt.
    ///
    /// The receiver is single-consumer and remains usable across soft restarts.
    /// Dropping it closes admission. Stop does not drain this application-owned
    /// queue; close/drain it explicitly when the application no longer needs it.
    /// Cancelling a send before capacity is available publishes nothing.
    /// A stop does not wait for an application that is not reading: the
    /// graph interrupts a send the full queue cannot take and keeps the
    /// change unconfirmed; it is handed over again when the reaction next
    /// processes (through its pipe, at the next start).
    pub fn channel(
        id: ComponentId,
        schema: SchemaDescriptor,
        capacity: NonZeroUsize,
    ) -> Result<(Self, mpsc::Receiver<InputEnvelope>)> {
        Self::channel_with(Self::descriptor_for(id, schema)?, capacity)
    }

    fn channel_with(
        descriptor: ComponentDescriptor,
        capacity: NonZeroUsize,
    ) -> Result<(Self, mpsc::Receiver<InputEnvelope>)> {
        if capacity.get() > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(ApplicationReactionError::Capacity {
                capacity: capacity.get(),
                maximum: tokio::sync::Semaphore::MAX_PERMITS,
            }
            .into());
        }
        let (sender, receiver) = mpsc::channel(capacity.get());
        Ok((
            Self {
                descriptor,
                delivery: Delivery::Channel(sender, Arc::default()),
                state: State::Stopped,
                properties: None,
                starting: StartingState::default(),
            },
            receiver,
        ))
    }

    /// Invoke one asynchronous callback at a time, directly from the graph.
    ///
    /// Success means the callback future completed, not that arbitrary remote
    /// effects became durable. Errors retain their original cause. Cancellation
    /// retains the future for stop to finish; a cancelled/timed-out stop must be
    /// retried before restart. A panic permanently poisons this callback binding.
    ///
    /// Callbacks must cooperate with the async runtime and must not spawn
    /// unowned work. Returning after queuing work does not confirm that work.
    pub fn callback<F, Fut>(id: ComponentId, schema: SchemaDescriptor, handler: F) -> Result<Self>
    where
        F: FnMut(InputEnvelope) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Ok(Self::callback_with(
            Self::descriptor_for(id, schema)?,
            handler,
        ))
    }

    fn callback_with<F, Fut>(descriptor: ComponentDescriptor, mut handler: F) -> Self
    where
        F: FnMut(InputEnvelope) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self {
            descriptor,
            delivery: Delivery::Callback(Mutex::new(Callback {
                handler: Box::new(move |input| Box::pin(handler(input))),
                pending: None,
                poisoned: false,
            })),
            state: State::Stopped,
            properties: None,
            starting: StartingState::default(),
        }
    }

    /// Returns a channel reaction ([`Self::channel`]) for the application
    /// component `context` describes: its descriptor, and so its ID and the
    /// input schema its connections give it. When its input is a snapshot
    /// input, the starting state arrives on the channel first, on the
    /// bootstrap input port (see the module documentation).
    ///
    /// # Errors
    ///
    /// Returns an error if the component has no input port, or as for
    /// [`Self::channel`].
    pub fn channel_for(
        context: &super::ApplicationContext,
        capacity: NonZeroUsize,
    ) -> Result<(Self, mpsc::Receiver<InputEnvelope>)> {
        let (reaction, receiver) =
            Self::channel_with(Self::context_descriptor(context)?, capacity)?;
        Ok((reaction.for_context(context), receiver))
    }

    /// Returns a callback reaction ([`Self::callback`]) for the application
    /// component `context` describes. When its input is a snapshot input,
    /// the callback receives the starting state first, on the bootstrap
    /// input port (see the module documentation).
    ///
    /// # Errors
    ///
    /// Returns an error if the component has no input port.
    pub fn callback_for<F, Fut>(context: &super::ApplicationContext, handler: F) -> Result<Self>
    where
        F: FnMut(InputEnvelope) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Ok(Self::callback_with(Self::context_descriptor(context)?, handler).for_context(context))
    }

    fn context_descriptor(context: &super::ApplicationContext) -> Result<ComponentDescriptor> {
        let descriptor = context.descriptor().clone();
        anyhow::ensure!(
            descriptor.ports().first().is_some_and(|port| {
                port.id().as_str() == INPUT_PORT
                    && port.direction() == PortDirection::Input
                    && port.kind() == PortKind::Data
            }),
            "an application reaction has the input port `in`"
        );
        Ok(descriptor)
    }

    fn for_context(mut self, context: &super::ApplicationContext) -> Self {
        self.starting.graph = Some(Arc::from(context.graph_id.as_str()));
        self.starting.port = self
            .descriptor
            .ports()
            .iter()
            .find(|port| {
                port.kind() == PortKind::Bootstrap && port.direction() == PortDirection::Input
            })
            .map(|port| port.id().clone());
        self
    }

    /// Expose explicit application metadata, not a serializable receiver or callback.
    pub fn with_properties(mut self, properties: HashMap<String, serde_json::Value>) -> Self {
        self.properties = Some(properties);
        self
    }

    /// For a reaction that must see every change its inputs make, not only
    /// their current contents: with a snapshot input, it also receives the
    /// changes its starting state already covers, instead of having them
    /// skipped. They arrive after the starting state, in order, on the input
    /// port [`COVERED_PORT`] (`covered`), and the changes after the starting
    /// state's cut follow on `in`.
    ///
    /// A covered change happened at or before the cut, so the starting state
    /// already reflects it: act on it as a transition, but do not apply it to
    /// a view the starting state replaced. Over a persistent `qos` pipe, a
    /// restart gives the reaction again every change it had not confirmed,
    /// so it then misses none: those the starting state covers on `covered`,
    /// the rest on `in`. Without a snapshot input this has no effect.
    pub fn with_covered_changes(mut self) -> Self {
        self.starting.covered_changes = true;
        self
    }

    /// Returns the reaction's input endpoint, for connecting it to a producer.
    pub fn input(&self) -> Endpoint {
        Endpoint::new(
            self.descriptor.id().clone(),
            self.descriptor.ports()[0].id().clone(),
        )
    }

    fn descriptor_for(id: ComponentId, schema: SchemaDescriptor) -> Result<ComponentDescriptor> {
        Ok(ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::new(
                PortId::try_new(INPUT_PORT)?,
                PortDirection::Input,
                schema,
                PipeRequirements::default(),
            )],
        )?)
    }
}

fn callback_panic(payload: Box<dyn Any + Send>) -> anyhow::Error {
    let message = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| {
            payload
                .downcast_ref::<&str>()
                .map(|message| message.to_string())
        })
        .unwrap_or_else(|| "non-string panic payload".into());
    // ComponentPanic makes the graph quarantine this generation instead of
    // retrying delivery into a poisoned callback.
    ComponentPanic::new(ApplicationReactionError::CallbackPanicked(message)).into()
}

fn is_callback_panic(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref(),
            Some(ApplicationReactionError::CallbackPanicked(_))
        )
    })
}

async fn finish_callback(callback: &mut Callback) -> Result<()> {
    let Some(pending) = callback.pending.as_mut() else {
        return Ok(());
    };
    let result = pending.await;
    callback.pending = None;
    if result.as_ref().err().is_some_and(is_callback_panic) {
        callback.poisoned = true;
    }
    result
}

/// The declaration of an application reaction: with a snapshot input (a
/// bootstrap input in its descriptor) it requires `startingState` of the
/// producers of its data inputs; otherwise it claims nothing.
pub(crate) fn application_reaction_declaration(
    descriptor: &ComponentDescriptor,
) -> drasi_contracts::InstanceDeclaration {
    let declaration = drasi_contracts::InstanceDeclaration::undeclared();
    if descriptor
        .ports()
        .iter()
        .any(|port| port.kind() == PortKind::Bootstrap && port.direction() == PortDirection::Input)
    {
        declaration.requiring_on_inputs(descriptor, drasi_contracts::Capability::StartingState)
    } else {
        declaration
    }
}

#[async_trait]
impl Component for ApplicationReaction {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        application_reaction_declaration(&self.descriptor).claims()
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        let properties = self
            .properties
            .as_ref()
            .context("application reaction has no declared configuration metadata")?;
        Ok(serde_json::json!({
            "kind": "drasi.reaction/application",
            "properties": properties,
        }))
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    /// A reaction with a snapshot input takes its bindings, to name the
    /// stream of a producer whose current contents are empty.
    fn binds_inputs(&self) -> bool {
        self.starting.port.is_some()
    }

    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> Result<()> {
        self.starting.bindings = bindings.to_vec();
        Ok(())
    }

    fn bind_control(&mut self, control: ComponentControl) {
        self.starting.control = Some(control);
    }

    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        if self.starting.port.is_some() {
            self.starting.ports = Some(ports);
        }
    }

    crate::passive_component_lifecycle!(initialize, pause, resume);

    async fn start(&mut self, _context: &StartContext) -> Result<()> {
        if self.state != State::Stopped {
            return Err(ApplicationReactionError::CleanupRequired.into());
        }
        match &mut self.delivery {
            Delivery::Callback(callback) => {
                anyhow::ensure!(
                    !callback.get_mut().poisoned,
                    ApplicationReactionError::CallbackPoisoned
                );
            }
            Delivery::Channel(sender, _) => anyhow::ensure!(
                !sender.is_closed(),
                ApplicationReactionError::ReceiverClosed
            ),
        }
        self.state = State::Running;
        if let Err(error) = self.deliver_starting_state().await {
            self.state = match self.state {
                State::Running => State::Stopped,
                state => state,
            };
            return Err(error);
        }
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> Result<()> {
        self.state = State::CleanupRequired;
        if let Delivery::Callback(callback) = &mut self.delivery {
            finish_callback(callback.get_mut()).await?;
        }
        self.state = State::Stopped;
        Ok(())
    }

    crate::passive_component_lifecycle!(dispose);
}

#[async_trait]
impl Reaction for ApplicationReaction {
    fn completion(&self) -> ReactionCompletion {
        match &self.delivery {
            Delivery::Channel(..) => ReactionCompletion::Accepted,
            Delivery::Callback(_) => ReactionCompletion::Handled,
        }
    }

    fn observer_delivery(&self) -> Option<Arc<dyn ObserverDelivery>> {
        match &self.delivery {
            Delivery::Channel(_, unread) => Some(unread.clone()),
            Delivery::Callback(_) => None,
        }
    }

    async fn handle(&mut self, mut input: InputEnvelope) -> Result<()> {
        match self.state {
            State::Stopped => return Err(ApplicationReactionError::NotRunning.into()),
            State::CleanupRequired => {
                return Err(ApplicationReactionError::CleanupRequired.into());
            }
            State::Running => {}
        }
        let port = &self.descriptor.ports()[0];
        if &input.port != port.id() {
            return Err(ApplicationReactionError::InputPort(input.port).into());
        }
        if input.envelope.changes().schema() != port.schema() {
            return Err(ApplicationReactionError::SchemaMismatch.into());
        }
        if self.covered(&input)? {
            if !self.starting.covered_changes {
                return Ok(());
            }
            input.port = PortId::try_new(COVERED_PORT)?;
        }
        self.deliver(input).await
    }
}

/// The application side of a channel reaction (see [`ObserverDelivery`]).
#[derive(Default)]
struct UnreadApplication {
    /// A delivery waits for capacity the application has not made.
    stalled: AtomicBool,
    wake: std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl UnreadApplication {
    /// Marks a delivery waiting for the application until the guard drops,
    /// and wakes the graph so stops do not wait for this reader.
    fn stall(&self) -> Stalled<'_> {
        self.stalled.store(true, Ordering::Release);
        let wake = self.wake.lock_recover().clone();
        if let Some(wake) = wake {
            wake();
        }
        Stalled(&self.stalled)
    }
}

struct Stalled<'a>(&'a AtomicBool);

impl Drop for Stalled<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl ObserverDelivery for UnreadApplication {
    // Nothing to release: the graph interrupts a waiting delivery when the
    // reaction quiesces, and the input stays unconfirmed.
    fn release_observers(&self) {}

    fn reclaim_observers(&self) {}

    fn stalled(&self) -> bool {
        self.stalled.load(Ordering::Acquire)
    }

    fn bind_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.wake.lock_recover() = Some(wake);
    }
}

impl ApplicationReaction {
    /// Hands `input` to the application.
    async fn deliver(&mut self, input: InputEnvelope) -> Result<()> {
        match &mut self.delivery {
            Delivery::Channel(sender, unread) => {
                // Cancel-safe: a stop does not wait for an application that
                // is not reading. The graph abandons this call when the
                // reaction quiesces; nothing is sent then, and the input
                // stays unconfirmed, to be handed over again.
                let input = match sender.try_send(input) {
                    Ok(()) => return Ok(()),
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        return Err(ApplicationReactionError::ReceiverClosed.into())
                    }
                    Err(mpsc::error::TrySendError::Full(input)) => input,
                };
                let _stalled = unread.stall();
                sender
                    .reserve()
                    .await
                    .map_err(|_| anyhow::Error::from(ApplicationReactionError::ReceiverClosed))?
                    .send(input);
                Ok(())
            }
            Delivery::Callback(callback) => {
                self.state = State::CleanupRequired;
                let callback = callback.get_mut();
                let future = match std::panic::catch_unwind(AssertUnwindSafe(|| {
                    (callback.handler)(input)
                })) {
                    Ok(future) => future,
                    Err(payload) => {
                        callback.poisoned = true;
                        return Err(callback_panic(payload));
                    }
                };
                callback.pending = Some(Box::pin(async move {
                    AssertUnwindSafe(future)
                        .catch_unwind()
                        .await
                        .map_err(callback_panic)?
                }));
                // A callback that returned an error has finished, so the graph
                // may retry the input; only a panic leaves it unusable.
                let result = finish_callback(callback).await;
                if !callback.poisoned {
                    self.state = State::Running;
                }
                result
            }
        }
    }
}

mod starting_state;
#[cfg(test)]
mod tests;
