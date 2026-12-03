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
//! [`Graph`] runs owned sources, transformers and reactions without
//! a Continuous Query. [`BoundedPipe`] supplies volatile FIFO/backpressure.
//! It also powers every [`crate::DrasiLib`] source, query and reaction API.
//!
//! Every data-plane boundary carries [`ChangeEnvelope`]: a shared immutable
//! [`ChangeEvent`] describing a set diff and a branch-owned appendable list of
//! immutable context entries. [`ChangeEnvelope::append_annotation`] extends only
//! that envelope's history. Clones share the event and existing annotations;
//! [`ChangeEnvelope::derive`] creates a new event without changing its input.
//! [`Envelope`] remains a compatibility name for the same envelope type.
//!
//! Records contain immutable, schema-defined bytes. A [`RecordValidator`] must
//! check their encoding, domain constraints, and embedded identity where applicable.
//! [`RecordReference`] validates schema-specific keys even for image-less deletes.
//! The library additionally checks complete schema descriptors, operation ordering,
//! image roles, and cross-image identity. Providers are responsible for the truth
//! of their validators and capability declarations.
//!
//! Records/envelopes do not implement automatic serialization. [`EnvelopeCodec`]
//! explicitly encodes versioned computation storage and validates registered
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
//! caller-polled [`GraphRun`]; constructing it alone runs nothing. Consumers are
//! considered before producers, but activation is independent unless a relationship
//! explicitly requires a running dependency. Every eligible component is attempted.
//! Each top-level node runs in an independently scheduled, graph-owned Tokio
//! task. Mutable operations on one instance remain serialized. A multithreaded
//! runtime can run native CPU work in parallel; a current-thread runtime provides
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
//! A consumer opens one session per bootstrap input edge by sending a
//! [`BootstrapRequest`] upstream over the control plane
//! ([`ControlNotification::BootstrapRequest`]). The producer answers only on
//! that consumer's edge, never by fanout: `bootstrap/begin`, records,
//! then `bootstrap/complete` with watermarks and optional completion state, or
//! `bootstrap/failed` with a reason (see [`BootstrapMarker`]). Components
//! receive their bootstrap pipe ends through
//! [`Component::bind_bootstrap`].
//!
//! - [`PipeBootstrapProvider`] adapts a consumer's bootstrap edges to
//!   [`SubscriberBootstrapProvider`] and merges its sessions. Queries use it
//!   whenever their `bootstrap` input is connected; with a local provider edge
//!   their data inputs are never asked.
//! - [`BootstrapProviderComponent`] is a provider node serving one provider
//!   instance per session; stopping it fails in-flight sessions.
//! - [`BootstrapRelay`] lets a source serve each downstream session from its
//!   provider, completing with the source's own handover watermarks. Every
//!   session, including one for a consumer that subscribes later, gets its own
//!   snapshot and handover boundary; the live stream is not paused for it, and
//!   the consumer skips live changes its snapshot covers. Only a source's very
//!   first start, with no saved position for any consumer, holds its live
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
//! data inputs only, and transformers both. Bootstrap ports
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
//! [`SourceTimeMergeTransformer`]. Its source timestamps are mandatory; late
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
//! [`MiddlewareTransformer::new_durable`] adds restart-safe graph-change
//! middleware using an atomic persistent index bundle and lossless durable
//! outgoing pipes. [`GraphProducerProgress`] separates logical replay identity
//! from fresh transport emissions and preserved raw source provenance.
//! [`TransactionTransformer`] runs a configured linear sequence of opt-in
//! [`TransactionalTransformer`] implementations in one shared storage transaction,
//! with isolated step state and no internal pipes or independently scheduled nodes.

pub(crate) mod components;
pub(crate) mod creation;
pub(crate) mod instance;
mod instance_ops;
pub(crate) mod runtime;

pub use components::{ComponentBatch, ComponentBatchBuilder};
pub use creation::ComponentIds;
pub use instance::{GraphCleanupError, GraphInfo};
pub use instance_ops::InstanceConfigurationSnapshot;

mod bootstrap_ports;
mod bootstrap_window;
pub use bootstrap_ports::{BootstrapInputEdge, BootstrapOutputEdge, BootstrapPorts};
mod binary_codec;
mod bounded_pipe;
mod broadcast_pipe;
mod codec;
mod component;
mod hooks;
mod output_bindings;
mod output_identity;
mod shared_storage;
pub use output_bindings::{
    OutputBindingError, OutputBindingState, OutputBindings, OutputDestination, OutputReservations,
    CHECKPOINT as OUTPUT_BINDINGS_CHECKPOINT,
};
pub use shared_storage::SharedStorageGroup;
mod recovery;
pub(crate) use recovery::ProcessingRecovery;
pub use recovery::{
    ComponentRecovery, RecoveryGuarantee, RecoveryIncompatibility, RecoveryIssue,
    RecoveryParticipant, RecoveryPathReport, RecoveryRequirement, RecoveryScope,
    RecoveryValidationError,
};
mod control;
pub(crate) use control::ControlPlane;
pub use control::{
    ComponentControl, ControlDirection, ControlError, ControlHandler, ControlNotification,
    PeerMessage,
};
mod entities;
pub use entities::{
    ComponentEntity, ComponentEntityConstruction, ComponentSemanticKind, GraphEntity,
    GraphEntityId, GraphEntityKind, GraphEntityLink, GraphEntityLinkKind, GraphTopology,
    PipeEntity, PipeRepresentation, PluginEntity, PluginFamilyEntity, ResourceEntity,
    SubscriptionPipeEntity,
};
mod component_state;
mod consumer_recovery;
mod delivery;
pub(crate) use delivery::DeliveryRetirement;
pub use delivery::{
    DeliveryBatch, DeliveryBatchIdentity, DeliveryError, DeliveryHandler, DeliveryItem,
    DeliveryOptions, DeliveryProgress, DeliveryReactionResource, DeliveryRetirementState,
    DeliveryRunner, DeliveryScope, TransactionalDeliveryHandler,
};
mod data;
mod engine;
mod envelope;
mod error;
mod factories;
mod graph_codec;
mod pipeline;
mod source_transaction;
pub use pipeline::PipelineBuilder;
pub(crate) mod ordered_heap;
mod ranked_pipe;
pub use ranked_pipe::{RankedInputPipeConfig, RankedInputQueue};
mod query_scheduling;
pub use query_scheduling::{
    QueryScheduledSource, QueryScheduledSourceFactory, QuerySchedulingObservation,
    QuerySchedulingResource, QuerySchedulingSession,
};
mod lifecycle;
mod middleware;
pub use middleware::{
    MiddlewareTransformer, MiddlewareTransformerDefinition, MiddlewareTransformerFactory,
};
mod middleware_recovery;
pub use middleware_recovery::{DurableMiddlewareOptions, MiddlewareRecoveryError};
mod transaction_state;
pub use transaction_state::TransactionContext;
mod transaction_transformer;
pub use transaction_transformer::{
    TransactionStepDefinition, TransactionTransformer, TransactionTransformerDefinition,
    TransactionTransformerFactory, TransactionalTransformer, TransactionalTransformerFactory,
    TransactionalTransformerRegistry, TransactionalTransformerRegistryResource,
};
mod time_merge;
pub(crate) use time_merge::SourceTimeMergeFactory;
pub use time_merge::{
    LateEventPolicy, SourceTimeMergeDefinition, SourceTimeMergeError, SourceTimeMergeSnapshot,
    SourceTimeMergeStorage, SourceTimeMergeTransformer,
};
mod pipe;
mod pipe_metrics;
mod ports;
mod producer_progress;
pub(crate) use producer_progress::ProducerBoundary;
pub use producer_progress::{GraphInputProgress, GraphProducerIdentity, GraphProducerProgress};
mod query;
mod query_api;
#[cfg(test)]
mod query_fixture;
pub use query_api::QueryApi;
#[cfg(test)]
pub(crate) use query_fixture::{test_query_factory, ContinuousQueryTransformer, TEST_QUERY};
mod query_identity;
pub use query_identity::{QueryIdentityError, QueryRecoveryIdentity};
mod query_configuration;
mod query_construction;
pub(crate) use query_configuration::QueryDeclaration;
pub use query_configuration::{QueryExecutionSettings, QueryMiddlewareResource};
pub use query_construction::{
    QueryAuthoring, QueryConstruction, QueryConstructor, QueryFactoryNotRegistered,
};
mod query_catalog;
pub(crate) use query_catalog::{CatalogSubscription, QuerySubscriptionHead};
pub use query_catalog::{QueryResultsCatalog, QueryResultsOutlet, QueryResultsOutletFactory};
mod graph_bootstrap;
pub use graph_bootstrap::{
    is_catch_up_failure, served_source, BootstrapLabels, BootstrapMarker,
    BootstrapProviderComponent, BootstrapProviderFactory, BootstrapRelay, BootstrapRequest,
    BootstrapSessionEvent, BootstrapSessionId, BootstrapSessionItem, BootstrapSessionReader,
    BootstrapSnapshotServer, BootstrapStateIntent, CatchUpFailure, PipeBootstrapProvider,
    SourceCatchUp, BOOTSTRAP_COMPLETE, BOOTSTRAP_PROVIDER_OUTPUT_PORT, QUERY_SCHEDULED_HELPER,
};
mod output_bootstrap;
pub use output_bootstrap::OutputBootstrapProvider;
mod output_catalogue;
mod state_transfer;
pub use drasi_contracts::{
    check_bootstrap_edge, relayed_completion, BootstrapAcceptance, BootstrapCompletionKind,
    BootstrapCoordination, BootstrapInputDescription, BootstrapOutputDescription,
    BootstrapProtocol, ElementIdentity, ElementNamespace, ServedNamespace,
};
pub use drasi_contracts::{
    check_dependency, check_edge, delivery_failure_class, ComponentCapabilities,
    ComponentDescription, DeliveryFailure, DeliveryFailureClass, DependencyCapabilities,
    DependencyRequirement, DurabilityRequirement, Incompatibility, InputDelivery, InputDescription,
    OutputDescription, OutputIdentity, OutputRelation, PermanentFailurePolicy, PortDescription,
    ProgressPersistence, ReplayAbility, ResourceCapabilities, ResourceDurability,
};
pub use drasi_contracts::{
    IndependentStateProvider, OutputCapability, OutputCursor, OutputEndpoint, OutputFollow,
    OutputFollowHub, OutputFollowLimits, OutputPortReaders, OutputReadError, OutputReaders,
    OutputReplay, OutputSnapshot, OutputSnapshotFollow, ReplayProvider, SnapshotFollowProvider,
    SnapshotProvider, StateProjector, StateScan, WeakOutputPortReaders, WeakOutputReaders,
};
use drasi_query_common::query_output;
pub use output_catalogue::{
    CurrentStateRead, OutputCatalogue, OutputCatchUp, OutputHandle, OutputReadDescription,
    Provision,
};
pub use state_transfer::{
    CurrentStateOptions, SnapshotBatchLimits, SnapshotBatches, StateTransfer,
};
mod inspection;
pub(crate) use inspection::PublicationObserver;
pub use inspection::{GraphInspection, GraphInspector, TopologySource, TopologySourceFactory};
mod inventory;
pub use inventory::{
    GraphInventory, GraphScope, GraphScopeOwner, GraphScopeSnapshot, ScopedGraphEntityId,
    ScopedGraphEntityLink,
};
mod composite_bootstrap;
mod feedback;
mod journal_budget;
mod qos_pipe;
mod query_bootstrap;
mod query_codec;
mod retained_pipe;
mod retained_store;
mod source_progress;
pub use drasi_contracts::{InputPositionComparator, InputPositionPolicy};
pub use source_progress::{
    CommittedProgressPublication, QuerySourceProgress, QuerySourceProgressResource,
    SourceProgressKey, SourceProgressProvider, SourceProgressReader, SourceProgressSnapshot,
    SourceProgressUpdates, SourceProgressView,
};

pub use binary_codec::{
    decode_bounded_messagepack, encode_bounded_messagepack, BinaryEnvelopeCodec,
    BinaryEnvelopeCodecError,
};
pub use bounded_pipe::{
    BoundedPipe, BoundedPipeConfig, ByteBoundedPipeConfig, PipeControl, PipeProvider, ProvidedPipe,
};
pub use broadcast_pipe::{BroadcastLagPolicy, BroadcastPipe, BroadcastPipeConfig};
pub use codec::{EnvelopeCodec, EnvelopeCodecError};
pub use component::{
    BootstrapProvider, Component, ComponentManagement, ComponentUpdateData,
    ComponentUpdateDirective, ComponentUpdateMode, ComponentUpdatePlan, EnvelopeMessage,
    EnvelopeReaction, EnvelopeSource, ExecutionContext, InputEnvelope, ObserverDelivery,
    OutputEnvelope, ReactionBatching, ReactionCompletion, Service, SnapshotConsumer,
    SourceSchemaReader, Transformer, WakeupSource, WorkerFailures,
};
pub use component_state::{
    ComponentState, ComponentStateError, StateMutation, MAX_STATE_BYTES, MAX_STATE_ENTRIES,
    MAX_STATE_KEY_BYTES, MAX_STATE_MUTATIONS, MAX_STATE_VALUE_BYTES,
};
pub use composite_bootstrap::{
    CompositeBootstrapProvider, MAX_COMPOSITE_BOOTSTRAP_PROVIDERS,
    MAX_COMPOSITE_BOOTSTRAP_WATERMARKS,
};
pub use consumer_recovery::{
    CheckpointedReaction, ConsumerCheckpoint, ConsumerRecoveryAction, ConsumerRecoveryDecision,
    ConsumerRecoveryError, ConsumerRecoveryPolicy, DeliveryProgressResource, DeliveryProgressStore,
    IndexDeliveryProgress, MemoryDeliveryProgress, QueryReplayFactory, QueryReplayTransformer,
};
pub use data::{
    validate_identifier, validate_schema, ChangeOperation, ChangeSet, ChangeSetId, ChangeSetRef,
    ComponentId, ComponentIdentityError, ComponentName, EnvelopeId, PortId, Record, RecordId,
    RecordImage, RecordReference, RecordValidationError, RecordValidator, ResourceId, Schema,
    SchemaDescriptor, SchemaFingerprint, SchemaId, SchemaVersion, StreamId, UpdateSemantics,
};
pub(crate) use engine::RejectedResources;
pub use engine::{
    emission_id, BindingToken, CapturedComponentConfiguration, ComponentAddition,
    ComponentConflict, ComponentConstruction, ComponentCreationError, ComponentFactory,
    ComponentHandle, ComponentRole, ComponentSpecification, ComponentUpdateContext,
    ConfigurationField, ConfigurationResolver, ConfigurationResolverResource, ConfigurationSchema,
    ConfigurationType, ConfigurationValue, ConstructedComponent, ConstructionContext,
    DesiredComponent, DesiredMutation, DesiredPipe, DesiredRelationship, DesiredTopology,
    EdgeDefinition, EdgeSnapshot, Endpoint, FactoryDescriptor, FactoryRegistry, Graph,
    GraphBuilder, GraphConfigurationSnapshot, GraphControl, GraphError, GraphResult, GraphRun,
    GraphSnapshot, GraphState, ImplementationIdentity, InputBinding, NodeSnapshot,
    PipeDefinitionError, PluginIdentity, PortFormatAlternative, PortFormatCatalogue, PortPrimaries,
    ReconciliationPreview, ReconciliationReport, RejectedAddition, ResourceCleanup,
    ResourceConstructor, ResourceHandle, ResourceOwnership, ResourceRequirement, ResourceRole,
    ResourceSpecification, TopologyBindings, DESIRED_TOPOLOGY_VERSION, PORT_FORMATS_KEY,
};
pub(crate) use engine::{ComponentUpdateExecution, GraphRegistrySnapshot, RecoveryFreeze};
pub use envelope::{
    ChangeEnvelope, ChangeEvent, ChangeOrdering, ContextEntry, ContextValue, ControlMessage,
    ProcessingContext, SystemMetadata,
};
pub use error::{ContractError, Result};
pub use graph_codec::{
    ElementBeforeImage, ElementImage, ElementPatch, GraphChangeCodec, ResultNodeProjector,
    ResultOperationMetadata,
};
pub use hooks::{
    failure_kind, unsupported, ApplyContext, ApplyError, Assessment, CancellationToken,
    DisposeContext, DisposeReason, FailureKind, InitializeContext, LifecycleError, LifecycleResult,
    OperationScope, PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    UpdateBoundary,
};
pub(crate) use lifecycle::{
    bounded_panic_message, ForceCancellationResourceUnavailable, OperationDeadline, ResourceUnwind,
    StartupSupersededError,
};
pub use lifecycle::{
    ActivationCoupling, BindingState, BootstrapWindowLimits, ComponentFailure, ComponentGeneration,
    ComponentHealth, ComponentInterrupted, ComponentLifecycle, ComponentOperationError,
    ComponentPanic, ComponentUnwind, CreationOutcome, DataAvailability, DependencyWait,
    DeploymentReport, FailureDisposition, FailurePhase, ForceCancellationReport,
    ForceCancellationScopeError, GraphRevision, GraphSelection, HealthObservation, LifecyclePolicy,
    LifecycleReportError, LifecycleTimeoutError, ObservedComponent, ObservedGraph,
    ObservedRelationship, ObservedResource, OperationEpoch, OperationSummary, RealizationState,
    RelationshipPolicy, RemovalPolicy, ResourceRealization, StartOutcome, StartReport, StopOutcome,
    StopReport, DEFAULT_ACTIVATION_TIMEOUT, DEFAULT_CLEANUP_TIMEOUT, DEFAULT_CONSTRUCTION_TIMEOUT,
    DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT, DEFAULT_SHUTDOWN_TIMEOUT, DEFAULT_STARTUP_TIMEOUT,
};
pub use pipe::{
    AcceptanceState, Acknowledgement, BatchSendFailure, Delivery, EnqueueReceipt, EnvelopeReceiver,
    EnvelopeSender, HandlingOutcome, InputMergePolicy, Pipe, PipeError, RetainedInput,
    RetainedInputs, SendFailure,
};
pub use pipe_metrics::PipeMetricsSnapshot;
pub use ports::{
    validate_connection, validate_reaction_completion, ComponentDescriptor, OutputProgress,
    PipeCapabilities, PipeCapability, PipeRequirements, PortDescriptor, PortDirection, PortKind,
};
pub(crate) use qos_pipe::QosRetirement;
pub use qos_pipe::{
    AdmissionOptions, AdmissionReceipt, AdmissionRejection, FeedbackAdmission, ProducerSession,
    ProducerStatus, QosChannel, QosChannelDefinition, QosChannelProgress, QosJournalOptions,
    QosPipeConfig, QosRecoveryOptions, ReplayOptions, ReplayRejection, SourceAdmission,
    SubscriptionStart,
};
pub use query::{
    index_provider_capabilities, ContinuousQueryDefinition, ContinuousQueryFactory,
    GraphQueryLanguage, QueryHistoryError, QueryIndexProviderResource, QueryRecoveryView,
    QueryResultSnapshot, QueryResults,
};
pub use query_bootstrap::{
    BootstrapPreparation, BootstrapRetirement, BootstrapSnapshot, BootstrapState,
    BootstrapWatermark, QueryBootstrapResource, QueryOptions, QueryPublicationMode,
    QueryRecoveryError, QueryRecoveryPolicy, SubscriberBootstrapProvider,
    MAX_BOOTSTRAP_STATE_BYTES,
};
pub use query_codec::{
    DecodedQueryRow, QueryChangeCodec, QueryCodecError, QueryInputOrigin, QueryOutputMetadata,
    QueryRowKind, QUERY_PROJECTION,
};
pub use retained_pipe::{ReplayGapPolicy, RetainedPipe, RetainedPipeConfig, RetainedStoreResource};
pub use retained_store::{
    IndexedEnvelopeStore, IndexedJournalOptions, MemoryEnvelopeStore, RetainedEnvelopeStore,
    RetentionPolicy, StoredEnvelope,
};
pub use source_transaction::{
    SourceTransactionBuilder, SourceTransactionCodec, SourceTransactionError,
    SourceTransactionLimit, SourceTransactionLimits,
};
