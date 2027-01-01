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
//! a Continuous Query. It also powers every [`crate::DrasiLib`] source, query
//! and reaction API. The data between components moves in the graph runner: one
//! buffer for each OUT port, with a position for each reader.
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
//! use drasi_lib::graph::SchemaVersion;
//!
//! assert!(SchemaVersion::try_new(0).is_err());
//! ```
//!
//! # Scoped runtime lifecycle
//!
//! Build validates declared interfaces and graph constraints before any
//! lifecycle hook. Missing resources, component types and port connections remain
//! explicit [`DependencyWait`] entries; they are not terminal configuration errors.
//! The existing controller resumes eligible work when the prerequisites arrive.
//! [`Graph::start`] exclusively borrows the graph and returns a
//! caller-polled [`GraphRun`]; constructing it alone runs nothing. Subscribers are
//! considered before producers, and no component waits for another one to run.
//! Every eligible component is attempted.
//! Each top-level node runs in an independently scheduled, graph-owned Tokio
//! task. Mutable operations on one instance remain serialized. A multi-thread
//! runtime can run CPU work in parallel; a current-thread runtime provides
//! concurrency only. Cancellation is cooperative, not native fault isolation.
//! Dropping the controller retains task joins and cleanup ownership on the graph.
//!
//! `Ready -> Starting -> Running -> Stopping -> Completed` is the clean path.
//! Only `Completed` can restart with retained component ownership and retained
//! sequence high-watermarks. A component's start hook may
//! reset its finite input cursor, but must not regress its output stream sequence.
//! Startup reports retain per-component successes and failures. Failed activation
//! does not erase desired nodes, or stop independent components.
//! [`Graph::run`] separates deployment from activation and accepts live
//! revision-checked lifecycle/policy commands through [`GraphControl`].
//! Component generations and operation epochs reject a stale result.
//! [`ComponentSpecification`] is a desired definition, and the component type that it
//! names builds the instances. Configuration, reference, role, implementation and
//! resource-cardinality checks run before construction. [`ResourceSpecification`]
//! describes scoped ownership; [`ResourceHandle`] holds an actual instance outside
//! desired snapshots. [`Graph::dispose`] awaits owned-resource cleanup.
//! [`GraphControl::preview`] and [`GraphControl::reconcile`] apply revision-bound
//! desired mutations without restarting unaffected upstream components. Mutable
//! processing is parked at safe boundaries; retained input ownership survives
//! reaction replacement. Cleanup failures preserve desired
//! specifications and keep invalidated bindings quiesced. [`RemovalPolicy`]
//! makes rejection, dependent cascade, permissible orphaning and handled drain
//! explicit; accepted-only external effects are never promoted to handled drain.
//! Cancellation is not rollback. Cleanup errors preserve their causes and leave
//! `CleanupRequired`.
//!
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
//! Connect data ports once: starting data needs no second connection. A component
//! starts empty, with the current state that each of its senders gives as a stream
//! (the default), or from the bootstrap provider that its entry names. The graph runs
//! the stream and hands it to the component before the changes that follow it.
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
//! are local, not registered process-wide. Exact duplicate edges and cycles are
//! errors. A producer output may not route through multiple input ports of the
//! same component.
//!
//! Acceptance is not handling, acknowledgement or durability. Operational errors
//! remain visible on their component; independent components remain activated.
//! Contract violations and forwarding errors terminate the run with their causes.
//! A forwarding error reports prior branch acceptances;
//! cancellation can also leave partial fanout or external effects. Neither is
//! retried or rolled back. Generic cross-component transactions and exactly-once
//! external effects are not promised. The query plugin's component owns query
//! evaluation/publication and scheduled work.
//! [`GraphProducerProgress`] separates logical replay identity
//! from fresh transport emissions and preserved raw source provenance.

// Modules by topic. Their names are re-exported below; the modules stay private
// to the crate.
mod component;
mod component_stores;
pub(crate) mod component_type;
mod engine;
mod inspection;
pub(crate) mod instance;
pub(crate) mod runtime;

pub use instance::creation::ComponentIds;

pub(crate) use component::lifecycle::{
    bounded_panic_message, OperationDeadline, ResourceUnwind, StartupSupersededError,
};
pub use component::lifecycle::{
    BindingState, ComponentFailure, ComponentGeneration, ComponentHealth, ComponentLifecycle,
    CreationOutcome, DataAvailability, DependencyWait, DeploymentReport, FailureDisposition,
    FailurePhase, GraphRevision, GraphSelection, LifecycleHook, LifecyclePolicy,
    LifecycleReportError, LifecycleState, LifecycleTimeoutError, ObservedComponent, ObservedGraph,
    ObservedRelationship, ObservedResource, OperationEpoch, OperationSummary, RealizationState,
    RelationshipPolicy, RemovalPolicy, ResourceRealization, StartOutcome, StartReport, StopOutcome,
    StopReport, DEFAULT_RETRY_LIMIT,
};
pub(crate) use component::lifecycle::{
    ComponentInterrupted, ComponentPanic, ComponentUnwind, DEFAULT_ACTIVATION_TIMEOUT,
    DEFAULT_CLEANUP_TIMEOUT, DEFAULT_CONSTRUCTION_TIMEOUT, DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
    DEFAULT_RETRY_RESET_AFTER, DEFAULT_SHUTDOWN_TIMEOUT, DEFAULT_STARTUP_TIMEOUT,
};

pub(crate) use component::state::{ComponentState, StateMutation};
pub use component_stores::QueryStateStoreResource;
pub(crate) use component_stores::StoreInMemory;
pub use drasi_contracts::component::lifecycle::StopMode;
pub(crate) use drasi_contracts::component::lifecycle::{
    DisposeReason, LifecycleError, StateIntent,
};
pub(crate) use drasi_contracts::data::validate_identifier;
pub use drasi_contracts::data::{
    ChangeOperation, ChangeSet, ChangeSetId, ChangeSetRef, ComponentId, ComponentName, EnvelopeId,
    PortId, Record, RecordId, RecordImage, RecordReference, RecordValidationError, RecordValidator,
    ResourceId, Schema, SchemaDescriptor, SchemaId, SchemaVersion, StreamId, UpdateSemantics,
};
pub use drasi_contracts::error::ContractError;
pub use drasi_contracts::graph::ports::{
    validate_connection, ComponentDescriptor, PipeCapability, PipeRequirements, PortDescriptor,
    PortDirection,
};
pub(crate) use drasi_contracts::graph::ports::{OutputProgress, PortKind};
pub use drasi_contracts::resources::ResourceEntry;
pub use drasi_contracts::telemetry::ExecutionContext;
pub use drasi_contracts::wire::binary_codec::BinaryEnvelopeCodec;
pub use drasi_contracts::wire::codec::{EnvelopeCodec, EnvelopeCodecError};
pub use drasi_contracts::wire::envelope::{
    ChangeEnvelope, ChangeEvent, ContextEntry, ContextValue, ProcessingContext, SystemMetadata,
};
pub use drasi_contracts::wire::graph_codec::{GraphChangeCodec, ResultNodeProjector};
pub use drasi_contracts::wire::query_codec::{
    QueryChangeCodec, QueryCodecError, QueryOutputMetadata,
};
pub use drasi_contracts::KindCapabilities;
pub use drasi_contracts::{InputEnvelope, ReactionCompletion};

pub use drasi_contracts::{GraphProducerIdentity, GraphProducerProgress};

pub(crate) use engine::CreationCheck;
pub(crate) use engine::GraphResult;
pub(crate) use engine::ShutdownDeadline;
pub use engine::{
    emission_id, AwaitedPart, BindingToken, ComponentConflict, ComponentConstruction,
    ComponentCreationError, ComponentHandle, ComponentRole, ComponentSpecification,
    ComponentTypeRegistry, ConfigurationField, ConfigurationResolver,
    ConfigurationResolverResource, ConfigurationSchema, ConfigurationType, ConfigurationValue,
    DesiredComponent, DesiredMutation, DesiredRelationship, DesiredTopology, EdgeDefinition,
    Endpoint, Graph, GraphBuilder, GraphControl, GraphError, GraphRun, GraphSnapshot, GraphState,
    ImplementationIdentity, NodeSnapshot, PluginIdentity, ReconciliationPreview,
    ReconciliationReport, ResourceCleanup, ResourceConstructor, ResourceHandle, ResourceOwnership,
    ResourcePurpose, ResourceSpecification, TopologyBindings, DESIRED_TOPOLOGY_VERSION,
};
pub(crate) use engine::{
    follows_its_provider, lost_inputs, plan_by_loss, refused_at_placeholder, same_inputs,
    ComesLater, ComponentUpdateExecution, GraphOfChange, GraphRegistrySnapshot, LogOfGraph,
    OpenChangePhase, ResourceRequirement,
};
pub use inspection::entities::{
    ComponentEntity, ComponentEntityConstruction, GraphEntity, GraphEntityId, GraphEntityKind,
    GraphEntityLink, GraphEntityLinkKind, GraphTopology, PluginEntity, PluginFamilyEntity,
    ResourceEntity,
};
pub(crate) use inspection::items::items as topology_items;
pub use inspection::{GraphInspection, GraphInspector};
