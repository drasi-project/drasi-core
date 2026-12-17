// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![deny(missing_docs, clippy::unwrap_used, clippy::expect_used)]

//! Host-owned lifecycle and processing contracts for graph components.

use async_trait::async_trait;

use crate::graph::{ApplyError, Assessment, ComponentDescriptor, PortId};

pub use drasi_contracts::telemetry::ExecutionContext;
pub use drasi_contracts::{
    ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan, EnvelopeMessage, InputEnvelope,
    OutputEnvelope, ReactionBatching, ReactionCompletion, SnapshotReader, SourceSchemaReader,
    WakeupSource,
};

/// Owner-issued execution intent accompanying a planned reconstruction.
/// Possessing or serializing this value does not grant configuration authority.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentUpdateDirective {
    /// Stable operation ID from the accepted configuration record.
    pub operation_id: std::sync::Arc<str>,
    /// Explicit factory-assessed plan after host capability validation.
    pub plan: ComponentUpdatePlan,
}

/// Host-owned component lifecycle.
///
/// The DAG host owns `Box<dyn ...>` instances, validates roles/ports before
/// starting, serializes all mutable calls, and owns cancellation and error policy.
/// Call processing methods only after successful start; drain/cancel processing
/// before stop. Dropping a cancelled future does not imply rollback of component
/// state or external effects. These traits do not promise restart, recovery, or
/// transactional lifecycle; see [`crate::graph::Graph`] for host policy.
///
/// The descriptor must remain unchanged throughout the owned component's life.
/// Every lifecycle hook is required; [`crate::passive_component_lifecycle!`]
/// opts a component with no lifecycle work into successful no-ops.
#[async_trait]
pub trait Component: Send + Sync {
    /// Immutable identity, semantic role and declared ports for this instance.
    fn descriptor(&self) -> &ComponentDescriptor;
    /// This instance's relational facts (bootstrap pairing, served
    /// namespace, element identity, relay relations, ...), compared by the
    /// graph when it binds the instance's edges. Undeclared facts satisfy no
    /// requirement; they are never assumed.
    fn description(&self) -> drasi_contracts::ComponentDescription;
    /// This instance's claims: the capabilities it provides and requires at
    /// its sites. The graph matches them when it binds the instance's edges
    /// and resources. A component built by a factory reports exactly the
    /// claims its factory declared ([`crate::graph::ComponentFactory::declare`]);
    /// the graph refuses one that differs. The default claims nothing: a
    /// capability that is not claimed is not provided, and a requirement
    /// that is not claimed requires nothing.
    fn claims(&self) -> drasi_contracts::InstanceClaims {
        drasi_contracts::InstanceClaims::default()
    }
    /// Captured at construction, activation and reconfiguration, never per envelope.
    /// Unknown is not a recovery guarantee. Implementations must identify their
    /// actual admission, processing and publication boundary.
    fn recovery_contract(&self) -> crate::graph::ComponentRecovery {
        crate::graph::ComponentRecovery::default()
    }
    /// Publish read-only query capabilities at construction/reconfiguration
    /// boundaries. Non-query components do not expose a query API.
    fn query_api(&self) -> Option<std::sync::Arc<crate::graph::QueryApi>> {
        None
    }
    /// Publish optional source-data schema inspection independently of mutable
    /// processing. The graph captures this handle at construction/reconfiguration;
    /// the getter must not perform discovery or other network I/O.
    fn source_schema_reader(&self) -> Option<std::sync::Arc<dyn SourceSchemaReader>> {
        None
    }
    /// Optional snapshot/replay providers registered per declared output port.
    /// Capability is exactly the set of registered providers: a component that
    /// cannot actually serve a read registers nothing. Captured by the graph at
    /// construction/reconfiguration boundaries, never per envelope; the getter
    /// must not perform I/O. Providers must stay bound to this component
    /// generation's own state and return typed errors when they cannot answer.
    fn output_readers(&self) -> crate::graph::OutputReaders {
        crate::graph::OutputReaders::default()
    }
    /// Configuration values, not live processing state. Identity, lifecycle
    /// policy and external resource bindings are recorded by the graph.
    /// Values may change only through construction or reconfiguration, not
    /// through processing, so the host can publish them at those boundaries.
    ///
    /// Persistence may contain secrets; this is not a redacted inspection API.
    /// An opaque externally supplied component must report that configuration
    /// is unavailable rather than return an empty, apparently complete object.
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!(
            "component {} does not expose its configuration; retain its external binding",
            self.descriptor().id()
        )
    }
    /// Opt in to the graph's resolved incoming bindings
    /// ([`Self::bind_inputs`]). A component supplied already constructed has no
    /// factory context, so this is how it learns the actual producing output and
    /// stream of each input; it must not infer a producer from payloads or
    /// stream spelling. Factory-created components read
    /// [`crate::graph::ConstructionContext::input_bindings`] instead.
    fn binds_inputs(&self) -> bool {
        false
    }
    /// Called only for an opted-in component, before every start and before each
    /// processing operation, with the validated declared incoming edges ordered by
    /// input port then producer output. The call is repeated (with possibly
    /// different bindings) after a live rebind, and implementations compare
    /// with what they hold. It happens at an operation boundary, never during
    /// data handling. An error fails that operation; it is never ignored.
    async fn bind_inputs(
        &mut self,
        _bindings: &[crate::graph::InputBinding],
    ) -> anyhow::Result<()> {
        Ok(())
    }
    /// Supplies a generation-bound sender. This is optional for components that
    /// do not originate control notifications.
    fn bind_control(&mut self, _control: crate::graph::ComponentControl) {}
    /// Supplies this generation's bootstrap pipe ends. The view is shared with
    /// the graph, so it reflects bootstrap edges bound or removed later.
    fn bind_bootstrap(&mut self, _ports: crate::graph::BootstrapPorts) {}
    /// Called before every start of a continuous model, with the test clock
    /// its name was given (`test-support`), if any: a component that takes
    /// it reads the clock's time as its physical time, wakes only for the
    /// clock's drain requests and reports each drain's output frontier
    /// ([`crate::graph::TestClock`]). Also binds generation-scoped failure
    /// observation for it.
    #[doc(hidden)]
    fn bind_test_support(
        &mut self,
        _inspector: &crate::graph::GraphInspector,
        _generation: crate::graph::ComponentGeneration,
        _clock: Option<crate::graph::TestClock>,
    ) {
    }
    /// The shared handler is polled independently of mutable data operations.
    fn control_handler(&self) -> Option<std::sync::Arc<dyn crate::graph::ControlHandler>> {
        None
    }
    /// Failures of work the activation owns outside its operations (owned
    /// workers such as a listener or replication task). While the component
    /// processes, the graph waits on it alongside the processing loop, so a
    /// failed worker fails the node promptly as a retryable `Processing`
    /// failure even when no operation is in flight. `None` (the default)
    /// means such failures surface only through the component's operations.
    fn worker_failures(&self) -> Option<std::sync::Arc<dyn WorkerFailures>> {
        None
    }
    /// Nested hosts may finish their start hook before their underlying
    /// component is ready. Such hosts explicitly report `control.ready()`.
    fn requires_readiness_confirmation(&self) -> bool {
        false
    }
    /// Initialize this object once after mandatory bindings, before its first start.
    /// Failed initialization retires the object with
    /// [`crate::graph::DisposeReason::InitializationFailure`]; it is never retried on that object.
    async fn initialize(&mut self, context: &crate::graph::InitializeContext)
        -> anyhow::Result<()>;
    /// Activate owned work before processing can begin. A failed or cancelled
    /// start is settled by [`Self::stop`].
    async fn start(&mut self, context: &crate::graph::StartContext) -> anyhow::Result<()>;
    /// Gate independently owned processing at a graph-coordinated boundary.
    /// The activation continues. A component that cannot pause returns
    /// [`crate::graph::unsupported`]; it never succeeds as a no-op.
    async fn pause(&mut self, context: &crate::graph::PauseContext) -> anyhow::Result<()>;
    /// Resume a completed pause without a new activation or initialization.
    async fn resume(&mut self, context: &crate::graph::ResumeContext) -> anyhow::Result<()>;
    /// Stop and join activation work, including a partial start. The object is
    /// restartable. An interrupted wait is not completed cleanup.
    async fn stop(&mut self, context: &crate::graph::StopContext) -> anyhow::Result<()>;
    /// Release instance-lifetime resources at final retirement, including after
    /// failed initialization. With [`crate::graph::StateIntent::Erase`], first erase state this
    /// generation owns; erasure must tolerate retries. Failure retains this object
    /// for a retry with the same reason and intent. Success is final.
    async fn dispose(&mut self, context: &crate::graph::DisposeContext) -> anyhow::Result<()>;
    /// Optional instance management for Pause- and Stop-boundary updates.
    /// Replacement updates are planned by the graph from the fingerprints and
    /// need no instance interface.
    /// Implement together with [`Self::management_mut`]; both return the same object.
    fn management(&self) -> Option<&dyn ComponentManagement> {
        None
    }
    /// Mutable access to the management interface returned by [`Self::management`].
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        None
    }
}

/// Instance-level update assessment and application for a live component.
///
/// Assessment is pure: it inspects live facts but performs no I/O that changes
/// state. Application runs only after the owner accepted the assessed plan and
/// the graph established its boundary.
#[async_trait]
pub trait ComponentManagement: Send + Sync {
    /// Assess a proposed specification against this live object. The plan
    /// the fingerprints give is authoritative (7.3): an answer may only
    /// lower its boundary within the change's class, and `None` keeps it.
    fn assess(
        &self,
        _current: &crate::graph::ComponentSpecification,
        _proposed: &crate::graph::ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Ok(None)
    }
    /// Execute an accepted retained-object update at the boundary in `context`.
    /// The operation ID is stable across recovery and retry. Implementations must
    /// safely settle repeated or interrupted execution; the descriptor stays immutable.
    async fn apply(
        &mut self,
        context: &crate::graph::ApplyContext,
        update: crate::graph::ComponentUpdateContext,
    ) -> Result<(), ApplyError>;
    /// A handle that assesses changes as [`Self::assess`] does while the
    /// object runs and the graph cannot borrow it. Without one, a running
    /// object cannot be asked ([`LiveAnswer::Unavailable`]). The handle is
    /// taken again each time the graph gets the object back, so it may
    /// describe the object as it was then.
    fn live_assessor(&self) -> Option<std::sync::Arc<dyn LiveAssessor>> {
        None
    }
}

/// Assesses a proposed change for a live object while it runs
/// ([`ComponentManagement::live_assessor`]). It is synchronous and free of
/// side effects.
pub trait LiveAssessor: Send + Sync {
    /// Assesses the change from `current` to `proposed` as
    /// [`ComponentManagement::assess`] would, or reports that the object
    /// cannot be asked now (it is busy).
    fn assess(
        &self,
        current: &crate::graph::ComponentSpecification,
        proposed: &crate::graph::ComponentSpecification,
    ) -> anyhow::Result<LiveAnswer>;
}

/// What asking a live object to assess a change gave (7.3).
#[derive(Debug, Clone, PartialEq)]
pub enum LiveAnswer {
    /// The object answered: its assessment, or `None` when it has no
    /// opinion, which keeps the plan the fingerprints give.
    Assessed(Option<Assessment>),
    /// The object could not be asked: it is not built, or busy. The plan
    /// takes the cheapest boundary the kind declares within the change's
    /// class ([`crate::graph::ComponentFactory::live_update_modes`]), and
    /// the object checks it when the update is applied.
    Unavailable,
}

/// A constructed service or nested graph with lifecycle but no data ports.
/// Its work runs in an independently scheduled, graph-owned Tokio task.
#[async_trait]
pub trait Service: Component {
    /// Drive service work until completion or graph-owned cancellation.
    async fn run(&mut self) -> anyhow::Result<()>;
}

/// A graph node that serves bootstrap sessions on bootstrap output ports. It has
/// no data ports; requests arrive as control notifications and replies leave on
/// the requesting subscriber's bootstrap edge only.
#[async_trait]
pub trait BootstrapProvider: Component {}

/// A producer. Its descriptor has output ports only.
#[async_trait]
pub trait Source: Component {
    /// Read capability used by this source. External readers are not evidence
    /// of a local owner; the host adapter must retain its actual bound resource.
    fn recovery_reader(&self) -> Option<crate::graph::SourceProgressReader> {
        self.recovery_progress().map(Into::into)
    }
    /// Delegate ingress to graph-validated publication into the actual outgoing
    /// QoS journal. When present, the graph drives this handle instead of `next`.
    /// Fast sources return None and retain their existing data path.
    fn admission(&self) -> Option<std::sync::Arc<crate::graph::SourceAdmission>> {
        None
    }

    /// The immediate subscriber whose committed input permits this source to
    /// resume/prune history. The host rejects routing through another component
    /// (or fanout to another boundary) while using this subscriber's checkpoint.
    fn recovery_progress(&self) -> Option<std::sync::Arc<crate::graph::QuerySourceProgress>> {
        None
    }

    /// Wait for the next event; None means exhausted, never temporarily idle.
    ///
    /// Cancel-safe: the graph drops an in-flight `next` whenever the node
    /// quiesces (a graph change that rewires it, a stop, shutdown), because a
    /// source waiting for its next event may never return. Take an event, and
    /// advance any position, only in the step that returns it, as a channel
    /// receive does: an event held across an await is lost when the call is
    /// dropped.
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>>;
}

/// A stateful continuous model with declared input and output ports.
#[async_trait]
pub trait ContinuousModel: Component {
    /// Built-in query instrumentation selects its processing boundary only once
    /// actual input, replay or scheduled work is known. Other continuous models leave
    /// observation with the graph. The returned context also covers zero outputs.
    #[doc(hidden)]
    fn processing_context(&self) -> Option<crate::graph::ExecutionContext> {
        None
    }

    #[doc(hidden)]
    fn observes_input(&self, _input: &InputEnvelope) -> bool {
        false
    }

    /// Called after startup and before processing/replay, with the graph's actual
    /// receipt-tracked destinations. Participating producers persist these using
    /// their existing transaction and reject changes while output is unconfirmed.
    /// The default does not claim durable destination tracking.
    async fn bind_output_destinations(
        &mut self,
        bindings: &crate::graph::OutputBindings,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            bindings.destinations().is_empty(),
            "this continuous model does not support durable output destination tracking"
        );
        Ok(())
    }

    /// Called only after every outgoing branch accepted every envelope in this
    /// batch. A continuous model relying on durable acceptance must require it on its
    /// output ports. This is not downstream handling or external-effect completion.
    ///
    /// The host also calls this for wakeups and continuations, before continuing
    /// or acknowledging the input. Failure/cancellation must retain recoverable
    /// pending output; the host never claims that an interrupted hook succeeded.
    async fn delivery_completed(&mut self, _outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        Ok(())
    }

    /// A bounded continuation of the current input. The host finishes these
    /// emissions before accepting another input or acknowledging this one.
    fn has_pending_emissions(&self) -> bool {
        false
    }
    /// Produce the next bounded emission batch for the current input.
    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::bail!("this continuous model has no continuation")
    }

    /// Observe scheduling notifications without requiring another input envelope.
    fn wakeup_source(&self) -> Option<std::sync::Arc<dyn WakeupSource>> {
        None
    }
    /// Process due work and return its ordered output emissions.
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::bail!("this continuous model does not implement scheduled processing")
    }
    /// Produce zero, one, or many ordered emissions. Use ChangeEnvelope::derive to
    /// preserve input context and lineage, with this producer's output sequence.
    ///
    /// Success means local transformation completed, not that outputs have been
    /// enqueued/handled or the input acknowledged. The host calls
    /// `delivery_completed` after all branches accept. Cancellation/error can
    /// leave state changed; atomic staging/recovery remains component-specific.
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>>;
}

/// A subscriber. Its descriptor has input ports only.
#[async_trait]
pub trait Reaction: Component {
    /// Administrative/forwarding outlets can complete their local contract
    /// without performing terminal effect work. Their success must not produce
    /// source-to-handled latency or be mistaken for the downstream worker.
    fn observes_handled_branch_latency(&self) -> bool {
        true
    }

    /// Read only at an operation boundary. The graph owns bounded collection,
    /// timers and delivery receipts; no success is reported merely for buffering.
    fn batching(&self) -> anyhow::Result<Option<ReactionBatching>> {
        Ok(None)
    }
    /// Handle a host-collected batch at the declared completion boundary.
    async fn handle_batch(&mut self, _inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        anyhow::bail!("this reaction does not implement host-owned batching")
    }
    /// The handler that replaces this reaction's state from a snapshot on `port`, if
    /// that input registered one. Capability is per input port and read at
    /// construction/operation boundaries: it must perform no I/O and must not
    /// appear or disappear after activation. `None` means snapshots on that
    /// port are unsupported and are rejected, never silently accepted.
    fn snapshot_reader(&mut self, _port: &PortId) -> Option<&mut dyn SnapshotReader> {
        None
    }
    /// Immutable for this component instance. A reaction that only enqueues work
    /// must declare Accepted, never Handled. ExplicitAcknowledgement on a pipe
    /// cannot upgrade this declaration.
    fn completion(&self) -> ReactionCompletion;

    /// Observer-only deliveries this reaction makes, which a stop must not wait on.
    /// Captured at construction/operation boundaries; `None` (the default) means
    /// every delivery is an obligation that stop drains. Durable obligations,
    /// such as QoS journals and delivery runners, must not use this.
    ///
    /// A reaction that declares it keeps [`Self::handle`] cancel-safe: when
    /// the reaction quiesces (a stop or pause), the graph abandons a `handle`
    /// call that has not finished, confirms and acknowledges nothing for it,
    /// and hands the input over again when the reaction next processes.
    fn observer_delivery(&self) -> Option<std::sync::Arc<dyn ObserverDelivery>> {
        None
    }

    /// Success meets exactly the instance's declared completion boundary.
    /// It does not automatically acknowledge a Delivery or establish
    /// durability/atomicity of external effects.
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()>;
}

/// Asynchronous failures of work an activation owns outside its operations.
///
/// See [`Component::worker_failures`]. The graph waits on it only
/// while the component processes and drops the wait at every operation
/// boundary, so an implementation must be cancellation-safe and must report a
/// failure that happened while nobody was waiting on the next wait.
#[async_trait]
pub trait WorkerFailures: Send + Sync {
    /// Completes with the failure once owned work of the current activation
    /// has failed. Stays pending while that work is healthy; never reports a
    /// failure of an earlier activation.
    async fn wait(&self) -> anyhow::Error;
}

/// Live observers of a reaction's deliveries (for example query-result
/// subscribers) that backpressure while the component runs but are not
/// delivery obligations. When a stop of the component is requested the graph
/// releases them, so the stop's drain never waits for an observer that is not
/// reading; an observer that falls behind while released is reported a typed
/// gap instead of silently missing deliveries. A delivery that waits for an
/// observer without capacity reports itself [`Self::stalled`]: the graph then
/// does not wait for that reader, and interrupts the delivery when the reaction
/// stops, keeping its input unconfirmed (see
/// [`Reaction::observer_delivery`]). The graph reclaims them when
/// the stop is withdrawn or the component starts again.
pub trait ObserverDelivery: Send + Sync {
    /// A stop was requested: stop waiting for observers without capacity.
    fn release_observers(&self);
    /// The stop was withdrawn or the component is starting: observers
    /// backpressure deliveries again.
    fn reclaim_observers(&self);
    /// Whether a delivery is waiting, now, for an observer without capacity,
    /// so the reaction is not reading its input. A stop of one of its
    /// producers does not wait for it. The default never stalls.
    fn stalled(&self) -> bool {
        false
    }
    /// Binds the graph's wake-up, which the implementation calls whenever
    /// [`Self::stalled`] becomes true. The default ignores it.
    fn bind_wake(&self, _wake: std::sync::Arc<dyn Fn() + Send + Sync>) {}
}
