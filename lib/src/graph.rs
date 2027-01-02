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

//! What a program and a host meet of the graph under a [`crate::DrasiLib`].
//!
//! - [`LifecycleState`], [`DependencyWait`] and [`ComponentHealth`] say what a component does and
//!   what it waits for ([`crate::DrasiLib::component`]). [`GraphError`] is a cause that a
//!   [`crate::DrasiError`] can carry.
//! - [`DesiredTopology`] is the part of the accepted configuration that the graph builds
//!   ([`crate::DrasiLib::configuration`]): its components, the connections and the resources.
//! - A host gives its component types to a [`crate::PluginSet`] in a [`ComponentTypeRegistry`],
//!   and builds the resources of its configuration as a [`ResourceHandle`]
//!   ([`crate::management::ManagementResourceResolver`]).
//!
//! The module also gives on the types of the contract (`drasi_contracts`) that these show.
//!
//! The graph itself, which builds, runs and stops the components, is no part of this interface:
//! the feature `internals` gives it to DrasiLib's own hosts, tests and benches.

// Modules by topic. Their names are re-exported below; the modules stay private
// to the crate.
mod component;
mod component_stores;
pub(crate) mod component_type;
mod engine;
mod inspection;
pub(crate) mod instance;
pub(crate) mod runtime;

pub(crate) use instance::creation::ComponentIds;

pub(crate) use component::lifecycle::{
    bounded_panic_message, OperationDeadline, ResourceUnwind, StartupSupersededError,
};
pub use component::lifecycle::{
    ComponentHealth, ComponentLifecycle, DependencyWait, FailureDisposition, FailurePhase,
    GraphRevision, LifecycleHook, LifecyclePolicy, LifecycleState, LifecycleTimeoutError,
    RealizationState, RelationshipPolicy,
};
pub(crate) use component::lifecycle::{
    ComponentInterrupted, ComponentPanic, ComponentUnwind, DEFAULT_ACTIVATION_TIMEOUT,
    DEFAULT_CLEANUP_TIMEOUT, DEFAULT_CONSTRUCTION_TIMEOUT, DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
    DEFAULT_RETRY_RESET_AFTER, DEFAULT_SHUTDOWN_TIMEOUT, DEFAULT_STARTUP_TIMEOUT,
};

pub use component_stores::QueryStateStoreResource;
pub(crate) use component_stores::{made_with, StoreInMemory};
pub use drasi_contracts::component::lifecycle::StopMode;
pub(crate) use drasi_contracts::component::lifecycle::{
    DisposeReason, LifecycleError, StateIntent,
};
pub(crate) use drasi_contracts::data::validate_identifier;
pub use drasi_contracts::data::{
    ChangeOperation, ChangeSet, ChangeSetId, ChangeSetRef, ComponentId, ComponentName, EnvelopeId,
    PortId, Record, RecordId, RecordImage, RecordValidationError, RecordValidator, ResourceId,
    Schema, SchemaDescriptor, SchemaId, SchemaVersion, StreamId,
};
pub(crate) use drasi_contracts::error::ContractError;
pub(crate) use drasi_contracts::graph::ports::{validate_connection, OutputProgress, PortKind};
pub use drasi_contracts::graph::ports::{
    ComponentDescriptor, PipeCapability, PipeRequirements, PortDescriptor, PortDirection,
};
pub use drasi_contracts::resources::ResourceEntry;
pub use drasi_contracts::telemetry::ExecutionContext;
pub use drasi_contracts::wire::binary_codec::BinaryEnvelopeCodec;
pub use drasi_contracts::wire::codec::{EnvelopeCodec, EnvelopeCodecError};
pub use drasi_contracts::wire::envelope::{
    ChangeEnvelope, ContextEntry, ContextValue, SystemMetadata,
};
pub use drasi_contracts::wire::graph_codec::{GraphChangeCodec, ResultNodeProjector};
pub use drasi_contracts::wire::query_codec::{QueryChangeCodec, QueryOutputMetadata};
pub use drasi_contracts::KindCapabilities;
pub use drasi_contracts::{InputEnvelope, ReactionCompletion};

pub use drasi_contracts::{GraphProducerIdentity, GraphProducerProgress};

pub(crate) use engine::CreationCheck;
pub(crate) use engine::GraphResult;
pub(crate) use engine::ShutdownDeadline;
pub(crate) use engine::{
    follows_its_provider, lost_inputs, plan_by_loss, refused_at_placeholder, same_inputs,
    ComponentUpdateExecution, GraphOfChange, GraphRegistrySnapshot, LogOfGraph, OpenChangePhase,
    ResourceRequirement,
};
pub use engine::{
    AwaitedPart, BindingToken, ComponentConflict, ComponentConstruction, ComponentCreationError,
    ComponentRole, ComponentSpecification, ComponentTypeRegistry, ConfigurationField,
    ConfigurationResolver, ConfigurationResolverResource, ConfigurationSchema, ConfigurationType,
    ConfigurationValue, DesiredComponent, DesiredRelationship, DesiredTopology, EdgeDefinition,
    Endpoint, GraphError, ImplementationIdentity, PluginIdentity, ResourceCleanup, ResourceHandle,
    ResourceOwnership, ResourcePurpose, ResourceSpecification,
};
pub use inspection::entities::GraphEntityId;
pub(crate) use inspection::items::items as topology_items;

/// The engine, which a program does not meet. `crate::internals` gives these names on; inside the
/// crate their path is `crate::graph`.
pub(crate) mod names_of_the_engine {
    pub use super::component::lifecycle::{
        BindingState, ComponentFailure, ComponentGeneration, CreationOutcome, DataAvailability,
        DeploymentReport, GraphSelection, LifecycleReportError, ObservedComponent, ObservedGraph,
        ObservedRelationship, ObservedResource, OperationEpoch, OperationSummary,
        ResourceRealization, StartOutcome, StartReport, StopOutcome, StopReport,
        DEFAULT_RETRY_LIMIT,
    };
    pub use super::engine::{
        ComponentHandle, DesiredMutation, Graph, GraphControl, GraphRun, GraphSnapshot,
        NodeSnapshot, ReconciliationReport, ResourceConstructor, TopologyBindings,
    };
    pub use super::inspection::entities::{
        ComponentEntityConstruction, GraphEntity, GraphEntityLinkKind, GraphTopology,
    };
    pub use super::inspection::{GraphInspection, GraphInspector};

    // The crate itself needs no path to these.
    #[cfg(feature = "internals")]
    pub use super::{
        engine::{GraphBuilder, GraphState, ReconciliationPreview, DESIRED_TOPOLOGY_VERSION},
        inspection::entities::{
            ComponentEntity, GraphEntityKind, GraphEntityLink, PluginEntity, PluginFamilyEntity,
            ResourceEntity,
        },
    };
}
pub(crate) use names_of_the_engine::*;
