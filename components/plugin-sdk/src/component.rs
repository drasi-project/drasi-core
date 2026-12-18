// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Plugin-side operations supported by the plugin ABI. Host-only query APIs,
//! storage owners, graph control handlers and construction contexts are absent.

pub(crate) mod control;
pub(crate) mod delivery_reaction;

use async_trait::async_trait;
use drasi_contracts::{
    BootstrapCompletion, BootstrapStatus, ComponentDescriptor, ComponentId, InputBinding,
    InputEnvelope, InputPositionPolicy, OutputEnvelope, OutputReaders, PortId, ReactionBatching,
    ReactionCompletion, SnapshotReader, SourceCatchUp, SourceProgressView, SourceSchemaReader,
    WakeupSource,
};
use drasi_core_types::interface::StorageDurability;
use std::sync::Arc;

use crate::{
    lifecycle::{
        ApplyContext, ApplyError, Assessment, DisposeContext, InitializeContext, LifecycleResult,
        PauseContext, ResumeContext, StartContext, StopContext,
    },
    wire::ApplyUpdateRequest,
    wire::UpdateRequest,
};

/// The lifecycle and configuration every component implements.
///
/// Each component kind adds its processing on top: [`PluginSource`],
/// [`PluginContinuousModel`], [`PluginReaction`] and [`PluginService`].
///
/// A capability the factory declares in its metadata is served by a typed
/// handler, returned by an accessor whose default is `None`: management,
/// input bindings, output readers, a position policy, a source's schema
/// reader, recovery reader and re-read check, a continuous model's bootstrap
/// input, durable output, continuations and wakeups, a reaction's batching
/// and snapshot readers. A handler is present exactly when the capability is
/// declared; the SDK refuses a component whose handlers differ from its
/// factory's declaration, in either direction, when it constructs it, so no
/// capability falls back to a default that fails at run time or does
/// nothing. The few hooks with a working default are optional, and each says
/// why its default is the right answer.
#[async_trait]
pub trait PluginComponent: Send + Sync {
    /// Returns the component's descriptor: its identity and ports.
    fn descriptor(&self) -> &ComponentDescriptor;
    /// Returns the component's current literal configuration. Required: the Host
    /// validates it against the factory schema at construction and uses it for
    /// update planning and reconstruction.
    fn configuration(&self) -> anyhow::Result<serde_json::Value>;
    /// Returns the instance management for Pause and Stop boundary updates. Presence must
    /// match `Capabilities::management`; it is fixed for the object's lifetime.
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        None
    }
    /// Returns the input-binding update handler. Present exactly when the factory
    /// declares `Capabilities::input_binding_updates`; fixed for the object's
    /// lifetime.
    fn input_bindings(&mut self) -> Option<&mut dyn PluginInputBindings> {
        None
    }
    /// Returns the snapshot and/or replay providers for this component's declared output
    /// ports. Obtaining them performs no I/O and does not take the component's
    /// processing slot; each provider must read its own state independently of
    /// pending `next`/`transform` work and return a typed error when it cannot
    /// answer. Registration is fixed at construction: factory metadata lists
    /// exactly the output ports with a snapshot (`output_snapshots`) and replay
    /// (`output_replays`) provider, and activation cannot add or remove them.
    /// Retained updates must return clones of the same provider Arcs, not
    /// replacement readers. A query provider's description may change after an
    /// approved update; the exporter reflects it only after successful validation.
    /// Reads are served while the component is started, including while it is
    /// paused.
    fn output_readers(&self) -> OutputReaders {
        OutputReaders::default()
    }
    /// Returns the source's stable cursor semantics, independent of mutable processing.
    fn input_position_policy(&self) -> Option<Arc<InputPositionPolicy>> {
        None
    }
    /// Sets up instance-lifetime resources once after construction has bound
    /// context/services, before the first start. Do not start normal processing
    /// or wait for the graph to become live. Failure/cancellation retires this
    /// object: only Dispose(InitializationFailure, Preserve) follows.
    async fn initialize(&mut self, ctx: &InitializeContext) -> LifecycleResult;
    /// Starts an activation on an initialized object. Credentials, when the
    /// factory declares them, are in the context; never persist them. A partial
    /// failure or cancellation still requires Stop before retry or Dispose.
    /// Readiness, when declared, is signalled separately with `Ready`.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult;
    /// Pauses processing without ending activation: no new output, workers
    /// gated, obligations accounted for. Return `unsupported` rather than
    /// succeeding when independent work cannot actually be settled.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult;
    /// Resumes a completed pause, without another Start or Initialize.
    async fn resume(&mut self, ctx: &ResumeContext) -> LifecycleResult;
    /// Settles activation-owned work, including a partial Start, and retains
    /// resources needed for a later Start. `Drain` completes in-flight work;
    /// `Abort` cancels promptly. Incomplete cleanup must be retry-safe;
    /// cancellation is not completion. This does not end the object's lifetime.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult;
    /// Retires the object, including after partial initialization. Called only
    /// after activation cleanup has completed. `StateIntent::Erase` permits
    /// permanently erasing state and external resources this component owns;
    /// never borrowed or shared state. A failed attempt is retried with the
    /// same reason and intent and must be retry-safe. Success is final.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult;
}

/// Receives the graph's current incoming bindings (declared by
/// `Capabilities::input_binding_updates`).
#[async_trait]
pub trait PluginInputBindings: Send + Sync {
    /// Called before start and before processing with the current declared
    /// incoming edges. Calls are serialized with processing and may repeat the
    /// same bindings; implementations must tolerate repetition and cancellation.
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> anyhow::Result<()>;
}

/// Provider-driven initialization of a continuous model input. Declared by
/// `Capabilities::quiescent_bootstrap` (the handler is
/// [`BootstrapInput::Quiescent`]), `Capabilities::bounded_bootstrap`
/// ([`BootstrapInput::Bounded`], with validated [`crate::BoundedBootstrapCuts`]
/// to install for this activation), or `Capabilities::durable_bootstrap`
/// ([`BootstrapInput::Durable`]); the input port comes from that declaration.
#[async_trait]
pub trait PluginBootstrapInput<Completion = BootstrapCompletion>: Send + Sync {
    /// Returns whether this instance's configuration requests initialization and
    /// whether it is complete. A durable input also says whether a reset is
    /// allowed.
    fn bootstrap_status(&self) -> anyhow::Result<BootstrapStatus>;
    /// Applies one initialization input.
    ///
    /// # Errors
    ///
    /// Returns an error when the input cannot be applied.
    async fn bootstrap(&mut self, input: InputEnvelope) -> anyhow::Result<()>;
    /// Completes initialization.
    ///
    /// # Errors
    ///
    /// Returns an error when initialization cannot be completed.
    async fn bootstrap_completed(&mut self, completion: Completion) -> anyhow::Result<()>;
}

/// Durable initialization: atomic completion with the processing owner's
/// state, and an explicit reset when the provider can no longer resume.
#[async_trait]
pub trait PluginDurableBootstrapInput: PluginBootstrapInput {
    /// Accepts an authoritative replacement read without destroying the installed
    /// view. On completion, install the new cut and publish only its difference.
    /// `after` is the installed input cut, or `None` for a first input added
    /// after this output's empty view was already installed downstream.
    ///
    /// Optional: the default answers `false`, declining the rebuild; the
    /// Host then resets the input and reads a fresh snapshot, as its recovery
    /// policy allows, which is correct for a model that cannot compare a
    /// replacement read with its installed view.
    fn begin_rebuild(
        &mut self,
        _after: Option<drasi_contracts::OutputCursor>,
    ) -> anyhow::Result<bool> {
        Ok(false)
    }
    /// Discards partial initialization state; called only while initializing
    /// and only when `bootstrap_status` allowed a reset.
    async fn reset_bootstrap(&mut self) -> anyhow::Result<()>;
}

/// The bootstrap handler a continuous model exposes, matching its declaration.
pub enum BootstrapInput<'a> {
    /// Initialization while the graph is quiescent.
    Quiescent(&'a mut dyn PluginBootstrapInput),
    /// Initialization up to validated per-input cuts.
    Bounded(&'a mut dyn PluginBootstrapInput<crate::BoundedBootstrapCuts>),
    /// Durable, resumable initialization.
    Durable(&'a mut dyn PluginDurableBootstrapInput),
}

impl BootstrapInput<'_> {
    /// Returns the handler's bootstrap status.
    ///
    /// # Errors
    ///
    /// Returns the handler's error.
    pub fn bootstrap_status(&self) -> anyhow::Result<BootstrapStatus> {
        match self {
            Self::Quiescent(input) => input.bootstrap_status(),
            Self::Bounded(input) => input.bootstrap_status(),
            Self::Durable(input) => input.bootstrap_status(),
        }
    }
    /// Applies one initialization input.
    ///
    /// # Errors
    ///
    /// Returns the handler's error.
    pub async fn bootstrap(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        match self {
            Self::Quiescent(handler) => handler.bootstrap(input).await,
            Self::Bounded(handler) => handler.bootstrap(input).await,
            Self::Durable(handler) => handler.bootstrap(input).await,
        }
    }
    /// Completes initialization.
    ///
    /// # Errors
    ///
    /// Returns the handler's error, or an error when a bounded handler receives
    /// a completion without cuts.
    pub async fn bootstrap_completed(
        &mut self,
        completion: BootstrapCompletion,
    ) -> anyhow::Result<()> {
        match self {
            Self::Quiescent(handler) => handler.bootstrap_completed(completion).await,
            Self::Bounded(handler) => handler.bootstrap_completed(completion.try_into()?).await,
            Self::Durable(handler) => handler.bootstrap_completed(completion).await,
        }
    }
}

/// Delivery tracking for a continuous model declaring `Capabilities::durable_output`:
/// retained output trims only through these hooks, so both are required.
#[async_trait]
pub trait PluginDurableOutput: Send + Sync {
    /// Tells the continuous model that the Host delivered `outputs` to every
    /// destination, so it can trim them.
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()>;
    /// Resumes delivering retained, unacknowledged output after the Host bound
    /// its output destinations.
    fn resume_delivery(&mut self) -> anyhow::Result<()>;
}

/// Bounded continuations of the current input, for a continuous model
/// declaring `Capabilities::continuations`. The Host finishes these
/// emissions before it accepts another input or acknowledges this one.
#[async_trait]
pub trait PluginContinuations: Send + Sync {
    /// Returns whether the continuous model has more output to emit through
    /// [`Self::continue_transform`].
    fn has_pending_emissions(&self) -> bool;
    /// Emits the next part of pending output.
    ///
    /// # Errors
    ///
    /// Returns an error when the output cannot be produced.
    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>>;
}

/// Scheduled processing without another input, for a continuous model
/// declaring `Capabilities::wakeups`.
#[async_trait]
pub trait PluginWakeups: Send + Sync {
    /// Returns the source of the continuous model's wakeups. Obtaining it
    /// performs no I/O; it is read once, at construction.
    fn wakeup_source(&self) -> Arc<dyn WakeupSource>;
    /// Processes a wakeup.
    ///
    /// # Errors
    ///
    /// Returns an error when processing fails.
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>>;
}

/// Host-collected input batches, for a reaction declaring
/// `HostServices::reaction_batching` in `Capabilities::services`.
#[async_trait]
pub trait PluginReactionBatching: Send + Sync {
    /// Returns the limits of the batches the Host collects for
    /// [`Self::handle_batch`], or `None` when this configuration receives
    /// inputs one at a time. Read at construction and at operation
    /// boundaries.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration's limits are invalid.
    fn policy(&self) -> anyhow::Result<Option<ReactionBatching>>;
    /// Handles a batch of inputs collected by the Host.
    ///
    /// # Errors
    ///
    /// Returns an error when the batch cannot be handled.
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()>;
}

/// Updates a retained object at a Pause or Stop boundary. Replace is never an
/// instance operation: the host disposes the old object and constructs anew.
#[async_trait]
pub trait PluginManagement: Send + Sync {
    /// Side-effect-free assessment of a proposed change using live facts. A
    /// failure is an error, never an implicit Replace.
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment>;
    /// Applies an accepted change at the established boundary. Expose the
    /// proposed configuration from `configuration()` on success; omitted
    /// fields may expose the factory's published defaults only. `Refused` and
    /// `Failed` must leave the object unchanged and may be retried; `Damaged`
    /// retires it. An interrupted or cancelled attempt is never retried on the
    /// same object: only Stop and Dispose remain admissible.
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError>;
}

/// A source: produces the graph's input envelopes.
#[async_trait]
pub trait PluginSource: PluginComponent {
    /// Returns an independent reader of the live source's data schema. Obtaining the
    /// reader performs no I/O and must not acquire the source processing lock.
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        None
    }
    /// Returns the source's reader of its negotiated progress owner. A source
    /// that returns one must be bound to source progress.
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        None
    }
    /// Returns the retention at the actual source boundary, paired with its negotiated reader.
    fn replay_retention(&self) -> Option<(StorageDurability, ComponentId)> {
        None
    }
    /// Returns the source's answer to whether it can still re-read its live stream
    /// after a returning subscriber's saved position. Present exactly when
    /// the factory declares `Capabilities::reread_check`; obtaining it
    /// performs no I/O and must not acquire the source processing lock.
    fn reread_check(&self) -> Option<Arc<dyn SourceRereadCheck>> {
        None
    }
    /// None means permanently exhausted, not temporarily idle.
    ///
    /// Cancel-safe: the host cancels an in-flight NEXT, which drops this
    /// future, whenever the source quiesces (a graph change that rewires it,
    /// a stop, shutdown). Take an event, and advance any position, only in
    /// the step that returns it, as a channel receive does: an event held
    /// across an await is lost when the future is dropped. A NEXT that
    /// returned is never discarded: it completes inside the host's poll,
    /// which takes its reply.
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>>;
}

/// A source that declares `ComponentDescription::rereads` re-reads its live
/// stream when its port view moves back for a returning subscriber. Before
/// the graph asks for that re-read, the source's bootstrap relay asks this
/// check whether the subscriber's position is still available. `false` fails
/// only that subscriber's catch-up with `CatchUpFailure::PositionUnavailable`,
/// so it resets or fails as its recovery policy says, at its start.
///
/// The Host calls it while the source starts or runs, independently of
/// `next` and of lifecycle operations, so it must not wait on the source's
/// processing. While the source is still starting, its live state may not
/// exist yet; the check then answers from what the source has stored.
#[async_trait]
pub trait SourceRereadCheck: Send + Sync {
    /// Returns whether every change after `after` (the subscriber's saved position
    /// and logical sequence for this source) can still be re-read.
    async fn can_reread(&self, after: &SourceCatchUp) -> anyhow::Result<bool>;
}

/// A continuous model: turns input envelopes into output envelopes.
#[async_trait]
pub trait PluginContinuousModel: PluginComponent {
    /// Returns the provider-driven initialization handler. Present exactly when the
    /// factory declares quiescent, bounded or durable bootstrap, as the matching
    /// variant.
    fn bootstrap_input(&mut self) -> Option<BootstrapInput<'_>> {
        None
    }
    /// Returns the durable delivery handler. Present exactly when the factory
    /// declares `Capabilities::durable_output`.
    fn durable_output(&mut self) -> Option<&mut dyn PluginDurableOutput> {
        None
    }
    /// Receives the delivery notification of a continuous model without
    /// durable output. Optional: such a model retains nothing the
    /// notification could trim, so the default does nothing; a durable
    /// continuous model receives it through
    /// [`PluginDurableOutput::delivery_completed`] instead.
    async fn delivery_completed(&mut self, _outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        Ok(())
    }
    /// Returns the continuation handler. Present exactly when the factory
    /// declares `Capabilities::continuations`; fixed for the object's
    /// lifetime.
    fn continuations(&mut self) -> Option<&mut dyn PluginContinuations> {
        None
    }
    /// Returns the scheduled-processing handler. Present exactly when the
    /// factory declares `Capabilities::wakeups`; fixed for the object's
    /// lifetime.
    fn wakeups(&mut self) -> Option<&mut dyn PluginWakeups> {
        None
    }
    /// Transforms one input into its outputs.
    ///
    /// # Errors
    ///
    /// Returns an error when the input cannot be processed.
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>>;
}

/// A reaction: consumes input envelopes, usually with external effects.
#[async_trait]
pub trait PluginReaction: PluginComponent {
    /// Returns the batch handler. Present exactly when the factory declares
    /// `HostServices::reaction_batching`; fixed for the object's lifetime.
    fn batching(&mut self) -> Option<&mut dyn PluginReactionBatching> {
        None
    }
    /// Returns the handler that replaces this reaction's state from a snapshot on `port`, if
    /// that input registered one. Obtaining it performs no I/O and its presence
    /// is fixed at construction: factory metadata lists exactly the input ports
    /// that return a handler, and activation cannot add or remove support. The
    /// handler receives the input's starting state at each start
    /// ([`SnapshotReader`]).
    fn snapshot_reader(&mut self, _port: &PortId) -> Option<&mut dyn SnapshotReader> {
        None
    }
    /// Returns what a successful [`Self::handle`] means.
    fn completion(&self) -> ReactionCompletion;
    /// Handles one input.
    ///
    /// # Errors
    ///
    /// Returns an error when the input cannot be handled.
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()>;
}

/// A service: a component with no data ports that runs its own processing.
#[async_trait]
pub trait PluginService: PluginComponent {
    /// Performs service processing. This is not a lifecycle alias; temporary
    /// quiescence uses PluginComponent::pause/resume.
    async fn run(&mut self) -> anyhow::Result<()>;
}
