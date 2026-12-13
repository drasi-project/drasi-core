// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! In-process application delivery from the graph.
//!
//! The graph polls this reaction directly: there is no Reaction trait adapter,
//! extra processing queue, subscription forwarder or callback task. Channel
//! delivery is acceptance-only; callbacks complete at their returned future.
//! Neither boundary establishes durable or exactly-once external effects.

use std::{
    any::Any, collections::HashMap, future::Future, num::NonZeroUsize, panic::AssertUnwindSafe,
};

use crate::graph::{
    Component, ComponentDescriptor, ComponentId, ComponentPanic, ComponentSemanticKind, Endpoint,
    EnvelopeReaction, InputEnvelope, PipeRequirements, PortDescriptor, PortDirection, PortId,
    ReactionCompletion, SchemaDescriptor, StartContext, StopContext,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures::{future::BoxFuture, FutureExt};
use tokio::sync::{mpsc, Mutex};

const INPUT_PORT: &str = "in";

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
    Channel(mpsc::Sender<InputEnvelope>),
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
/// for query results. Queries use the same transformer; connect their
/// declared output and read initial rows through the query snapshot API.
/// The external receiver/callback binding is deliberately not reconstructible
/// from a configuration snapshot and never crosses a plugin ABI.
///
/// This preconstructed reaction requires a `DrasiLib` built with
/// `with_allow_external_component_ids(true)`. Its generated UUID is independent
/// of the validated name supplied at admission.
///
/// ```no_run
/// use std::num::NonZeroUsize;
/// use drasi_lib::{ComponentName, DrasiLib, graph::*};
/// use drasi_lib::application::ApplicationReaction;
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
///     let component = drasi.add_component(ComponentAddition::new(
///         ComponentName::try_new("application")?,
///         ConstructedComponent::reaction(Box::new(reaction)),
///     )).await?;
///     let report = drasi.graph_control()?.connect(
///         EdgeDefinition::new(query_output, input),
///         Box::new(BoundedPipeConfig { capacity: 64 }),
///         RelationshipPolicy::default(),
///     ).await?;
///     anyhow::ensure!(report.summary == OperationSummary::Completed, "{report:?}");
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
}

impl ApplicationReaction {
    /// Bounded, volatile handoff, with no worker or completion receipt.
    ///
    /// The receiver is single-consumer and remains usable across soft restarts.
    /// Dropping it closes admission. Stop does not drain this application-owned
    /// queue; close/drain it explicitly when the application no longer needs it.
    /// Cancelling a send before capacity is available publishes nothing.
    pub fn channel(
        id: ComponentId,
        schema: SchemaDescriptor,
        capacity: NonZeroUsize,
    ) -> Result<(Self, mpsc::Receiver<InputEnvelope>)> {
        let descriptor = Self::descriptor_for(id, schema)?;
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
                delivery: Delivery::Channel(sender),
                state: State::Stopped,
                properties: None,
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
    pub fn callback<F, Fut>(
        id: ComponentId,
        schema: SchemaDescriptor,
        mut handler: F,
    ) -> Result<Self>
    where
        F: FnMut(InputEnvelope) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Ok(Self {
            descriptor: Self::descriptor_for(id, schema)?,
            delivery: Delivery::Callback(Mutex::new(Callback {
                handler: Box::new(move |input| Box::pin(handler(input))),
                pending: None,
                poisoned: false,
            })),
            state: State::Stopped,
            properties: None,
        })
    }

    /// Returns a channel reaction ([`Self::channel`]) for the application
    /// component `context` describes, with its ID and the input schema its
    /// connections give it.
    ///
    /// # Errors
    ///
    /// Returns an error if the component has no input port, or as for
    /// [`Self::channel`].
    pub fn channel_for(
        context: &super::ApplicationContext,
        capacity: NonZeroUsize,
    ) -> Result<(Self, mpsc::Receiver<InputEnvelope>)> {
        Self::channel(
            context.component_id.clone(),
            Self::input_schema(context)?,
            capacity,
        )
    }

    /// Returns a callback reaction ([`Self::callback`]) for the application
    /// component `context` describes.
    ///
    /// # Errors
    ///
    /// Returns an error if the component has no input port.
    pub fn callback_for<F, Fut>(context: &super::ApplicationContext, handler: F) -> Result<Self>
    where
        F: FnMut(InputEnvelope) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self::callback(
            context.component_id.clone(),
            Self::input_schema(context)?,
            handler,
        )
    }

    fn input_schema(context: &super::ApplicationContext) -> Result<SchemaDescriptor> {
        context
            .descriptor()
            .ports()
            .iter()
            .find(|port| port.direction() == PortDirection::Input)
            .map(|port| port.schema().clone())
            .context("an application reaction has the input port `in`")
    }

    /// Expose explicit application metadata, not a serializable receiver or callback.
    pub fn with_properties(mut self, properties: HashMap<String, serde_json::Value>) -> Self {
        self.properties = Some(properties);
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
        )?
        .with_semantic_kind(ComponentSemanticKind::Reaction))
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

#[async_trait]
impl Component for ApplicationReaction {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        let properties = self
            .properties
            .as_ref()
            .context("application reaction has no declared configuration metadata")?;
        Ok(serde_json::json!({
            "kind": "application",
            "properties": properties,
        }))
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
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
            Delivery::Channel(sender) => anyhow::ensure!(
                !sender.is_closed(),
                ApplicationReactionError::ReceiverClosed
            ),
        }
        self.state = State::Running;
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
impl EnvelopeReaction for ApplicationReaction {
    fn completion(&self) -> ReactionCompletion {
        match &self.delivery {
            Delivery::Channel(_) => ReactionCompletion::Accepted,
            Delivery::Callback(_) => ReactionCompletion::Handled,
        }
    }

    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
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
        match &mut self.delivery {
            Delivery::Channel(sender) => sender
                .send(input)
                .await
                .map_err(|_| ApplicationReactionError::ReceiverClosed.into()),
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

#[cfg(test)]
mod tests;
