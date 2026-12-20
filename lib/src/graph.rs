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

//! The graph runtime and its contracts, behind every [`crate::DrasiLib`] instance.
//!
//! This module's API is the list of names it re-exports below, one path per
//! name; its submodules are private. Contract types (`drasi_contracts`) are
//! re-exported here when graph code and embedders use them together. The
//! names are not yet a stable compatibility promise.
//!
//! Server configuration and plugin loading remain the embedding host's
//! responsibility. Plugins use the ABI 0.1.0 contract and envelope wire
//! version 1; rebuild plugins against the matching SDK when upgrading.
//!
//! [`Graph`] runs owned sources, continuous models and reactions without
//! a Continuous Query. [`BoundedPipe`] supplies volatile FIFO/backpressure.
//! It also powers every [`crate::DrasiLib`] source, query and reaction API.
//!
//! Every data-plane boundary carries [`ChangeEnvelope`]: a shared immutable
//! [`ChangeEvent`] describing a set diff and a branch-owned appendable list of
//! immutable context entries. [`ChangeEnvelope::append_annotation`] extends only
//! that envelope's history. Clones share the event and existing annotations;
//! [`ChangeEnvelope::derive`] creates a new event without changing its input.
//!
//! Records contain immutable, schema-defined bytes. A [`RecordValidator`] must
//! check their encoding, domain constraints, and embedded identity where applicable.
//! [`RecordReference`] validates schema-specific keys even for image-less deletes.
//! The library additionally checks complete schema descriptors, operation ordering,
//! image roles, and cross-image identity. Providers are responsible for the truth
//! of their validators and capability declarations.
//!
//! Records/envelopes do not implement automatic serialization. [`EnvelopeCodec`]
//! explicitly encodes versioned graph storage and validates registered
//! schemas when decoding. Record payload encoding is schema-specific, not a
//! Drasi wire standard. [`GraphChangeCodec`] and [`QueryChangeCodec`] preserve
//! typed graph/query boundaries. The embedding host remains responsible for
//! loading plugins.
//!
//! ```
//! use drasi_lib::graph::{
//!     PipeCapabilities, PipeCapability, PipeRequirements, SchemaVersion,
//! };
//! use std::num::NonZeroUsize;
//!
//! assert!(SchemaVersion::try_new(0).is_err());
//! let pipe = PipeCapabilities::volatile_bounded(NonZeroUsize::new(16).unwrap());
//! let durable = PipeRequirements::new([PipeCapability::DurableAcceptance]);
//! assert!(pipe.validate(&durable).is_err());
//! ```
//!
//! # Scoped runtime lifecycle
//!
//! Build validates declared interfaces and graph constraints before pipe creation
//! or lifecycle hooks. Missing resources, factories and port connections remain
//! explicit [`DependencyWait`] entries; they are not terminal configuration errors.
//! The existing controller resumes eligible work when the prerequisites arrive.
//! [`Graph::start`] exclusively borrows the graph and returns a
//! caller-polled [`GraphRun`]; constructing it alone runs nothing. Subscribers are
//! considered before producers, but activation is independent unless a relationship
//! explicitly requires a running dependency. Every eligible component is attempted.
//! Each top-level node runs in an independently scheduled, graph-owned Tokio
//! task. Mutable operations on one instance remain serialized. A multi-thread
//! runtime can run CPU work in parallel; a current-thread runtime provides
//! concurrency only. Cancellation is cooperative, not native fault isolation.
//! Dropping the controller retains task joins and cleanup ownership on the graph.
//!
//! `Ready -> Starting -> Running -> Stopping -> Completed` is the clean path.
//! Only `Completed` can restart with retained component ownership, retained
//! sequence high-watermarks and fresh pipes. A component's start hook may
//! reset its finite input cursor, but must not regress its output stream sequence.
//! Startup reports retain per-component successes and failures. Failed activation
//! does not erase desired nodes, stop independent components, or close bound pipes.
//! [`Graph::run`] separates deployment from activation and accepts live
//! revision-checked lifecycle/policy commands through [`GraphControl`].
//! Component generations and operation epochs reject stale health observations.
//! [`ComponentSpecification`] and [`ComponentFactory`] separate desired definitions
//! from constructed instances. Configuration, reference, role, implementation and
//! resource-cardinality checks run before construction. [`ResourceSpecification`]
//! describes scoped ownership; [`ResourceHandle`] holds an actual instance outside
//! desired snapshots. [`Graph::dispose`] awaits owned-resource cleanup.
//! [`GraphControl::preview`] and [`GraphControl::reconcile`] apply revision-bound
//! desired mutations without restarting unaffected upstream components. Mutable
//! processing is parked at safe boundaries; retained input ownership survives
//! reaction replacement. Changed bindings use provider-backed drain checks, not
//! metrics or generation-local send counts. Cleanup failures preserve desired
//! specifications and keep invalidated bindings quiesced. [`RemovalPolicy`]
//! makes rejection, dependent cascade, permissible orphaning and handled drain
//! explicit; accepted-only external effects are never promoted to handled drain.
//! Cancellation is not rollback. Cleanup errors preserve their causes and leave
//! `CleanupRequired`.
//!
//! Use [`GraphControl::stop_components`] for graceful drain of selected components.
//! A drain timeout does not authorize abandoning accepted work. For explicit
//! cancellation, call [`GraphControl::cancel`] and keep awaiting the run so the
//! graph can join its owned work and attempt stop hooks. Cancellation is a request,
//! not proof that a task or external effect has ended.
//!
//! Dropping an unfinished [`GraphRun`] requests cancellation, drops the caller's
//! controller future and publishes [`GraphState::CleanupRequired`]. Component
//! tasks and resources remain tracked by the graph until cleanup is awaited.
//! Call [`Graph::shutdown`] afterwards; use
//! [`Graph::dispose`] to also release graph-owned external resources.
//! The configured cleanup timeout is reused by cleanup operations; it is not one
//! overall startup/shutdown deadline. No asynchronous cleanup is performed by
//! `Drop`, and arbitrary component-owned threads or blocking work cannot be
//! assumed stopped when a run is dropped.
//!
//! # Bootstrap on the graph
//!
//! Connect data ports once. A binding that needs initial state owns a separate
//! addressed reply lane for its subscriber; it is not a second desired edge.
//! Only a component-local seed uses an explicit [`ComponentRole::BootstrapProvider`]
//! attachment. A declared but unconnected port imposes no startup dependency.
//!
//! A subscriber opens one session per bootstrap input edge by sending a
//! [`BootstrapRequest`] upstream over the control plane
//! ([`ControlNotification::BootstrapRequest`]). The producer answers only on
//! that subscriber's edge, never by fanout: `bootstrap/begin`, records,
//! then `bootstrap/complete` with watermarks and optional completion state, or
//! `bootstrap/failed` with a reason (see [`BootstrapMarker`]). Components
//! receive their bootstrap pipe ends through
//! [`Component::bind_bootstrap`].
//!
//! - [`PipeBootstrapProvider`] adapts a subscriber's bootstrap edges to
//!   [`SubscriberBootstrapProvider`] and merges its sessions. Queries use it
//!   whenever their `bootstrap` input is connected; with a local provider edge
//!   their data inputs are never asked.
//! - [`BootstrapProviderComponent`] is a provider node serving one provider
//!   instance per session; stopping it fails in-flight sessions.
//! - [`BootstrapRelay`] lets a source serve each downstream session from its
//!   provider, completing with the source's own handover watermarks. Every
//!   session, including one for a subscriber that subscribes later, gets its own
//!   snapshot and handover boundary; the live stream is not paused for it, and
//!   the subscriber skips live changes its snapshot covers. Only a source's very
//!   first start, with no saved position for any subscriber, holds its live
//!   stream until the first boundary ([`BootstrapRelay::hold_live`]).
//! - The graph opens registered output readers on the actual data port and
//!   distributes batches or retained changes independently of live processing.
//!   Outside startup, [`OutputHandle::current_state`] reads a baseline without
//!   subscribing; [`OutputHandle::current_state_and_follow`] also protects the suffix.
//!
//! # Routing and volatile boundaries
//!
//! Each output port explicitly binds one unique producer stream. Emissions must
//! use that stream and an increasing sequence, irrespective of timestamp. Full
//! schema descriptors and all outputs in a transform result are checked before
//! forwarding any of that result. Opaque logical envelope IDs remain caller-owned;
//! duplicates within a result are rejected, but there is no unbounded global ID
//! deduplication index. [`emission_id`] is an optional stream/sequence ID convention.
//!
//! Every declared data port must connect; sources have data outputs only, reactions
//! data inputs only, and continuous models both. Bootstrap ports
//! ([`PortKind::Bootstrap`]) are optional and are described under
//! [Bootstrap on the graph](#bootstrap-on-the-graph). Complete disconnected
//! pipelines are allowed. Graph IDs
//! are local, not registered process-wide. Exact duplicate edges, cycles,
//! unbounded pipes and unsupported delivery capabilities are errors. Broadcast
//! lag is explicit. Retained providers name their actual registered store resource
//! and acknowledge local handling separately from enqueue acceptance.
//! A producer output may not route through multiple input ports of the same
//! component; independent queues for that one stream could violate its FIFO.
//!
//! Fanout sends sequentially in edge declaration order, shares immutable payloads,
//! and preserves branch-local context. A slow branch applies backpressure to its
//! producer (not isolation from other branches). Fanin preserves each stream's
//! FIFO for FIFO transports, not a global order. [`InputMergePolicy::EventTimeAcrossStreams`] orders
//! currently available stream heads without violating that FIFO or waiting on an
//! unavailable source. Only actual finite exhaustion closes outgoing pipes,
//! so filters and fanin drain naturally even if providers retained sender clones.
//! Failed or stopped producers leave their bindings idle, not falsely exhausted.
//! Count-only capacity is the default. [`ByteBoundedPipeConfig`] and optional
//! retained/non-shared QoS journal budgets also charge full binary-envelope size.
//! They do not bound component-local state, in-flight processing, or a transform's
//! caller-allocated result vector. Persistent journals can opt into bounded
//! history pages without weakening full startup validation.
//! Continuous-query pipelines explicitly use [`RankedInputQueue`]:
//! one shared bounded queue ordered by producer progress, merging available
//! stream heads by wrapper event time and declaration rank. Scheduled signals
//! have their own stream and due time.
//! [`PipeCapability::RankedEventOrder`] is distinct from producer FIFO. This
//! orders admitted events, without waiting for quiet sources or promising a
//! watermark over unseen events.
//! For explicit bounded waiting and within-source timestamp reordering, use
//! [`SourceTimeMergeModel`]. Its source timestamps are mandatory; late
//! inputs follow an explicit policy rather than entering an already-advanced
//! ordered output. It does not change other pipe/query scheduling.
//!
//! Acceptance is not handling, acknowledgement or durability. Operational errors
//! remain visible on their component; independent components remain activated.
//! Contract violations and forwarding errors terminate the run with their causes.
//! A forwarding error reports prior branch acceptances;
//! cancellation can also leave partial fanout or external effects. Neither is
//! retried or rolled back. Explicit pipe close drains accepted events; cancellation
//! may discard volatile queued/in-flight events. [`RetainedPipe`] preserves
//! unacknowledged stored work; durable providers distinguish uncertain commit
//! outcomes rather than claiming definite rejection. Generic cross-component
//! transactions and exactly-once external effects are not inferred from these
//! profiles. The query plugin's component owns query evaluation/publication and
//! scheduled work.
//! [`MiddlewareModel::new_durable`] adds restart-safe graph-change
//! middleware using an atomic persistent index bundle and lossless durable
//! outgoing pipes. [`GraphProducerProgress`] separates logical replay identity
//! from fresh transport emissions and preserved raw source provenance.
//! [`TransactionModel`] runs a configured linear sequence of opt-in
//! [`TransactionalContinuousModel`] implementations in one shared storage transaction,
//! with isolated step state and no internal pipes or independently scheduled nodes.

// Modules by topic. Their names are re-exported below; the modules stay private
// to the crate.
mod bootstrap;
mod component;
mod continuous_models;
mod control;
mod delivery;
mod engine;
pub(crate) mod incarnations;
mod inspection;
pub(crate) mod instance;
mod output;
mod pipe;
mod query;
mod recovery;
pub(crate) mod runtime;
mod test_clock;

pub use instance::components::{ComponentBatch, ComponentBatchBuilder};
pub use instance::creation::ComponentIds;
pub use instance::ops::InstanceConfigurationSnapshot;
pub use instance::{GraphCleanupError, GraphInfo};

pub use bootstrap::output::OutputBootstrapProvider;
pub use bootstrap::ports::{BootstrapInputEdge, BootstrapOutputEdge, BootstrapPorts};
pub use bootstrap::{
    is_catch_up_failure, served_source, BootstrapLabels, BootstrapMarker,
    BootstrapProviderComponent, BootstrapProviderFactory, BootstrapRelay, BootstrapRequest,
    BootstrapSessionEvent, BootstrapSessionId, BootstrapSessionItem, BootstrapSessionReader,
    BootstrapSnapshotServer, BootstrapStateIntent, CatchUpFailure, PipeBootstrapProvider,
    SourceCatchUp, BOOTSTRAP_COMPLETE, BOOTSTRAP_PROVIDER_OUTPUT_PORT, QUERY_SCHEDULED_HELPER,
};
pub use component::transaction::TransactionContext;
pub use continuous_models::middleware::{
    MiddlewareModel, MiddlewareModelDefinition, MiddlewareModelFactory,
    TRANSACTIONAL_MIDDLEWARE_KIND,
};
pub use continuous_models::middleware_recovery::{
    DurableMiddlewareOptions, MiddlewareRecoveryError,
};
pub(crate) use continuous_models::time_merge::SourceTimeMergeFactory;
pub use continuous_models::time_merge::{
    LateEventPolicy, SourceTimeMergeDefinition, SourceTimeMergeError, SourceTimeMergeModel,
    SourceTimeMergeSnapshot, SourceTimeMergeStorage,
};
pub use continuous_models::transaction::{
    TransactionModel, TransactionModelDefinition, TransactionModelFactory,
    TransactionStepDefinition, TransactionalContinuousModel, TransactionalContinuousModelFactory,
    TransactionalContinuousModelRegistry, TransactionalContinuousModelRegistryResource,
};
pub(crate) use control::ControlPlane;
pub use control::{
    ComponentControl, ControlDirection, ControlError, ControlHandler, ControlNotification,
    InvalidPayloadCause, PeerMessage,
};
pub(crate) use delivery::holds_unconfirmed_deliveries;
pub(crate) use delivery::DeliveryRetirement;
pub use delivery::{
    DeliveryBatch, DeliveryBatchIdentity, DeliveryError, DeliveryHandler, DeliveryItem,
    DeliveryOptions, DeliveryProgress, DeliveryReactionResource, DeliveryRetirementState,
    DeliveryRunner, DeliveryScope, TransactionalDeliveryHandler,
};
pub use drasi_contracts::resources::ResourceEntry;
pub use drasi_contracts::{
    check_bootstrap_edge, relayed_completion, BootstrapAcceptance, BootstrapCompletionKind,
    BootstrapCoordination, BootstrapInputDescription, BootstrapOutputDescription,
    BootstrapProtocol, ElementIdentity, ElementNamespace, ServedNamespace,
};
pub use drasi_contracts::{
    check_dependency, check_edge, delivery_failure_class, BoundClaims, Capability, Claim,
    ComponentDescription, DeliveryFailure, DeliveryFailureClass, Fingerprints, IdentityGrade,
    Incompatibility, InstanceClaims, InstanceDeclaration, KindCapabilities, KindSites,
    OutputRelation, PermanentFailurePolicy, PortDescription, Site,
};
pub use drasi_contracts::{
    IndependentStateProvider, OutputCapability, OutputCursor, OutputEndpoint, OutputFollow,
    OutputFollowHub, OutputFollowLimits, OutputPortReaders, OutputReadError, OutputReaders,
    OutputReplay, OutputSnapshot, OutputSnapshotFollow, ReplayProvider, SnapshotFollowProvider,
    SnapshotProvider, StateProjector, StateScan, WeakOutputPortReaders, WeakOutputReaders,
};
pub use drasi_contracts::{InputPositionComparator, InputPositionPolicy};
pub use drasi_contracts::{QueryIdentityError, QueryRecoveryIdentity};
#[cfg(test)]
use drasi_query_common::query_output;
pub use inspection::entities::{
    ComponentEntity, ComponentEntityConstruction, GraphEntity, GraphEntityId, GraphEntityKind,
    GraphEntityLink, GraphEntityLinkKind, GraphTopology, PipeEntity, PipeRepresentation,
    PluginEntity, PluginFamilyEntity, ResourceEntity, SubscriptionPipeEntity,
};
pub use inspection::inventory::{
    GraphInventory, GraphScope, GraphScopeOwner, GraphScopeSnapshot, ScopedGraphEntityId,
    ScopedGraphEntityLink,
};
pub(crate) use inspection::PublicationObserver;
pub use inspection::{GraphInspection, GraphInspector, TopologySource, TopologySourceFactory};
pub use output::bindings::{
    OutputBindingError, OutputBindingState, OutputBindings, OutputDestination, OutputReservations,
    CHECKPOINT as OUTPUT_BINDINGS_CHECKPOINT,
};
pub use output::catalogue::{
    CurrentStateRead, OutputCatalogue, OutputCatchUp, OutputHandle, OutputReadDescription,
    Provision,
};
pub use output::state_transfer::{
    CurrentStateOptions, SnapshotBatchLimits, SnapshotBatches, StateTransfer,
};
pub(crate) use pipe::qos::holds_unread_admission;
pub use pipe::ranked::{RankedInputPipeConfig, RankedInputQueue};
pub use pipe::shared_storage::SharedStorageGroup;
pub use query::api::QueryApi;
pub(crate) use query::configuration::QueryDeclaration;
pub use query::configuration::{QueryExecutionSettings, QueryMiddlewareResource};
pub use query::construction::{
    QueryAuthoring, QueryConstruction, QueryConstructor, QueryFactoryNotRegistered,
    QUERY_DECLARATION_FIELD,
};
#[cfg(test)]
pub(crate) use query::fixture::{test_query_factory, ContinuousQueryModel, TEST_QUERY_KIND};
pub use query::pipeline::PipelineBuilder;
pub(crate) use query::scheduling::QUERY_SCHEDULED_KIND;
pub use query::scheduling::{
    QueryScheduledSource, QueryScheduledSourceFactory, QuerySchedulingResource,
};
pub(crate) use recovery::producer_progress::ProducerBoundary;
pub use recovery::producer_progress::{
    GraphInputProgress, GraphProducerIdentity, GraphProducerProgress,
};
pub use recovery::source_progress::{
    CommittedProgressPublication, QuerySourceProgress, QuerySourceProgressResource,
    SourceProgressKey, SourceProgressProvider, SourceProgressReader, SourceProgressSnapshot,
    SourceProgressUpdates, SourceProgressView,
};
pub(crate) use recovery::ProcessingRecovery;
pub use recovery::{
    ComponentRecovery, RecoveryGuarantee, RecoveryIncompatibility, RecoveryIssue,
    RecoveryParticipant, RecoveryPathReport, RecoveryRequirement, RecoveryScope,
    RecoveryValidationError,
};
pub use test_clock::{TestClock, TestClockObservation, TestClockSession};
#[cfg(test)]
pub(crate) use {delivery::stage_delivery_progress, pipe::qos::stage_admission_journal};

pub use bootstrap::composite::{
    CompositeBootstrapProvider, MAX_COMPOSITE_BOOTSTRAP_PROVIDERS,
    MAX_COMPOSITE_BOOTSTRAP_WATERMARKS,
};
pub use component::contract::{
    BootstrapProvider, Component, ComponentManagement, ComponentUpdateData,
    ComponentUpdateDirective, ComponentUpdateMode, ComponentUpdatePlan, ContinuousModel,
    EnvelopeMessage, ExecutionContext, InputEnvelope, LiveAnswer, LiveAssessor, ObserverDelivery,
    OutputEnvelope, Reaction, ReactionBatching, ReactionCompletion, Service, SnapshotReader,
    Source, SourceSchemaReader, WakeupSource, WorkerFailures,
};
pub use component::hooks::{
    failure_kind, unsupported, ApplyContext, ApplyError, Assessment, CancellationToken,
    DisposeContext, DisposeReason, FailureKind, InitializeContext, LifecycleError, LifecycleResult,
    OperationScope, PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    UpdateBoundary,
};
pub(crate) use component::lifecycle::{
    bounded_panic_message, ForceCancellationResourceUnavailable, OperationDeadline, ResourceUnwind,
    StartupSupersededError,
};
pub use component::lifecycle::{
    ActivationCoupling, BindingState, BootstrapWindowLimits, ComponentFailure, ComponentGeneration,
    ComponentHealth, ComponentInterrupted, ComponentLifecycle, ComponentOperationError,
    ComponentPanic, ComponentUnwind, CreationOutcome, DataAvailability, DependencyWait,
    DeploymentReport, FailureDisposition, FailurePhase, ForceCancellationReport,
    ForceCancellationScopeError, GraphRevision, GraphSelection, HealthObservation, LifecycleHook,
    LifecyclePolicy, LifecycleReportError, LifecycleState, LifecycleTimeoutError,
    ObservedComponent, ObservedGraph, ObservedRelationship, ObservedResource, OperationEpoch,
    OperationSummary, RealizationState, RelationshipPolicy, RemovalPolicy, ResourceRealization,
    StartOutcome, StartReport, StopOutcome, StopReport, DEFAULT_ACTIVATION_TIMEOUT,
    DEFAULT_CLEANUP_TIMEOUT, DEFAULT_CONSTRUCTION_TIMEOUT, DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
    DEFAULT_RETRY_LIMIT, DEFAULT_RETRY_RESET_AFTER, DEFAULT_SHUTDOWN_TIMEOUT,
    DEFAULT_STARTUP_TIMEOUT,
};
pub use component::owned_state::{
    OwnedStateEntry, OwnedStateInventory, OwnedStateQuery, OwnedStateReach,
};
pub use component::state::{
    ComponentState, ComponentStateError, StateMutation, MAX_STATE_BYTES, MAX_STATE_ENTRIES,
    MAX_STATE_KEY_BYTES, MAX_STATE_MUTATIONS, MAX_STATE_VALUE_BYTES,
};
pub use drasi_contracts::data::{
    validate_identifier, validate_schema, ChangeOperation, ChangeSet, ChangeSetId, ChangeSetRef,
    ComponentId, ComponentIdentityError, ComponentName, EnvelopeId, PortId, Record, RecordId,
    RecordImage, RecordReference, RecordValidationError, RecordValidator, ResourceId, Schema,
    SchemaDescriptor, SchemaFingerprint, SchemaId, SchemaVersion, StreamId, UpdateSemantics,
};
pub use drasi_contracts::error::{ContractError, Result};
pub use drasi_contracts::graph::ports::{
    validate_connection, validate_reaction_completion, ComponentDescriptor, OutputProgress,
    PipeCapabilities, PipeCapability, PipeRequirements, PortDescriptor, PortDirection, PortKind,
};
pub use drasi_contracts::source::transaction::{
    SourceTransactionBuilder, SourceTransactionCodec, SourceTransactionError,
    SourceTransactionLimit, SourceTransactionLimits,
};
pub use drasi_contracts::wire::binary_codec::{
    decode_bounded_messagepack, encode_bounded_messagepack, BinaryEnvelopeCodec,
    BinaryEnvelopeCodecError,
};
pub use drasi_contracts::wire::codec::{EnvelopeCodec, EnvelopeCodecError};
pub use drasi_contracts::wire::envelope::{
    ChangeEnvelope, ChangeEvent, ChangeOrdering, ContextEntry, ContextValue, ControlMessage,
    ProcessingContext, SystemMetadata,
};
pub use drasi_contracts::wire::graph_codec::{
    ElementBeforeImage, GraphChangeCodec, ResultNodeProjector, ResultOperationMetadata,
};
pub use drasi_contracts::wire::query_codec::{
    DecodedQueryRow, QueryChangeCodec, QueryCodecError, QueryInputOrigin, QueryOutputMetadata,
    QueryRowKind, QUERY_PROJECTION,
};
pub use drasi_contracts::FingerprintChange;
pub use drasi_contracts::{ElementImage, ElementPatch};
pub(crate) use engine::comparable_inputs;
pub(crate) use engine::CreationCheck;
pub(crate) use engine::RejectedResources;
pub use engine::{
    change_class, plan_for_change, resource_update_plan, specification_fallback,
    specification_fingerprints, state_rebuild, stored_configuration, takes_starting_state,
    UpdateSide, SPECIFICATION_FINGERPRINT_VERSION,
};
pub(crate) use engine::{
    configuration_settings, kind_admits, literal_configuration, literal_setting,
    refused_at_placeholder, ComponentUpdateExecution, GraphRegistrySnapshot, RecoveryFreeze,
};
pub use engine::{
    emission_id, BindingToken, CapturedComponentConfiguration, ComponentAddition,
    ComponentConflict, ComponentConstruction, ComponentCreationError, ComponentFactory,
    ComponentHandle, ComponentRole, ComponentSpecification, ComponentUpdateContext,
    ConfigurationField, ConfigurationResolver, ConfigurationResolverResource, ConfigurationSchema,
    ConfigurationType, ConfigurationValue, ConstructedComponent, ConstructionContext,
    DeclareContext, DesiredComponent, DesiredMutation, DesiredPipe, DesiredRelationship,
    DesiredTopology, EdgeDefinition, EdgeSnapshot, Endpoint, FactoryDescriptor, FactoryRegistry,
    Graph, GraphBuilder, GraphConfigurationSnapshot, GraphControl, GraphError, GraphResult,
    GraphRun, GraphSnapshot, GraphState, ImplementationIdentity, InputBinding, NodeSnapshot,
    PipeDefinitionError, PluginIdentity, PortFormatAlternative, PortFormatCatalogue, PortPrimaries,
    ReconciliationPreview, ReconciliationReport, RejectedAddition, ResourceCleanup,
    ResourceConstructor, ResourceHandle, ResourceOwnership, ResourcePurpose, ResourceRequirement,
    ResourceSpecification, TopologyBindings, DESIRED_TOPOLOGY_VERSION, PORT_FORMATS_KEY,
};
pub(crate) use inspection::GraphInspectionResource;
pub use pipe::bounded::{
    BoundedPipe, BoundedPipeConfig, ByteBoundedPipeConfig, PipeControl, PipeProvider, ProvidedPipe,
};
pub use pipe::broadcast::{BroadcastLagPolicy, BroadcastPipe, BroadcastPipeConfig};
pub use pipe::metrics::PipeMetricsSnapshot;
pub(crate) use pipe::qos::QosRetirement;
pub use pipe::qos::{
    AdmissionOptions, AdmissionReceipt, AdmissionRejection, FeedbackAdmission, ProducerSession,
    ProducerStatus, QosChannel, QosChannelDefinition, QosChannelProgress, QosJournalOptions,
    QosPipeConfig, QosRecoveryOptions, ReplayOptions, ReplayRejection, SourceAdmission,
    SubscriptionStart,
};
pub use pipe::retained::{
    ReplayGapPolicy, RetainedPipe, RetainedPipeConfig, RetainedStoreResource,
};
pub use pipe::retained_store::{
    IndexedEnvelopeStore, IndexedJournalOptions, MemoryEnvelopeStore, RetainedEnvelopeStore,
    RetentionPolicy, StoredEnvelope,
};
pub use pipe::{
    AcceptanceState, Acknowledgement, BatchSendFailure, Delivery, EnqueueReceipt, EnvelopeReceiver,
    EnvelopeSender, HandlingOutcome, InputMergePolicy, Pipe, PipeError, RetainedInput,
    RetainedInputs, SendFailure,
};
pub use query::bootstrap::{
    BootstrapPreparation, BootstrapRetirement, BootstrapSnapshot, BootstrapState,
    BootstrapWatermark, QueryBootstrapResource, QueryOptions, QueryPublicationMode,
    QueryRecoveryError, QueryRecoveryPolicy, SubscriberBootstrapProvider,
    MAX_BOOTSTRAP_STATE_BYTES,
};
pub use query::{
    state_store_claims, ContinuousQueryDefinition, ContinuousQueryFactory, GraphQueryLanguage,
    QueryHistoryError, QueryRecoveryView, QueryResultSnapshot, QueryResults,
    QueryStateStoreResource,
};
