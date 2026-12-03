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

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};

use futures::{future::BoxFuture, stream::FuturesUnordered, FutureExt, StreamExt};
use tokio::sync::{mpsc, watch};

mod addition;
mod configuration;
mod controller;
mod edge_delivery;
mod execution;
mod identity;
pub(crate) use addition::RejectedResources;
pub use addition::{ComponentAddition, ComponentHandle, RejectedAddition};
pub use configuration::{CapturedComponentConfiguration, GraphConfigurationSnapshot};
pub use identity::ComponentConflict;
mod input_progress;
mod port_progress;
mod position_binding;
mod recovery;
mod registry;
mod resource_tasks;
mod resources;
mod retirement;
pub(crate) use registry::GraphRegistrySnapshot;
pub(crate) use retirement::RecoveryFreeze;
#[cfg(test)]
mod qos_subscription_tests;
mod reaction_batching;
mod reaction_delivery;
mod specification;
mod topology;
pub use controller::reconcile::{DesiredMutation, ReconciliationPreview, ReconciliationReport};
pub use specification::{
    ComponentCreationError, ComponentFactory, ComponentSpecification, ComponentUpdateContext,
    ConfigurationField, ConfigurationResolver, ConfigurationResolverResource, ConfigurationSchema,
    ConfigurationType, ConfigurationValue, ConstructedComponent, ConstructionContext,
    FactoryDescriptor, ImplementationIdentity, InputBinding, PluginIdentity, PortFormatAlternative,
    PortFormatCatalogue, PortPrimaries, ResourceCleanup, ResourceConstructor, ResourceHandle,
    ResourceOwnership, ResourceRequirement, ResourceRole, ResourceSpecification, PORT_FORMATS_KEY,
};
pub(crate) use specification::{ComponentUpdateExecution, ConstructionBindings};
pub use topology::{
    BindingToken, ComponentConstruction, DesiredComponent, DesiredPipe, DesiredRelationship,
    DesiredTopology, FactoryRegistry, TopologyBindings, DESIRED_TOPOLOGY_VERSION,
};

use super::{
    validate_connection, validate_identifier, validate_reaction_completion, validate_schema,
    ComponentDescriptor, ComponentGeneration, ComponentId, ComponentName, ContractError, Delivery,
    EnvelopeMessage, EnvelopeReaction, EnvelopeReceiver, EnvelopeSender, EnvelopeSource,
    ExecutionContext, GraphRevision, InputEnvelope, InputMergePolicy, LifecyclePolicy,
    ObservedGraph, OutputEnvelope, OutputProgress, PipeCapabilities, PipeCapability, PipeControl,
    PipeError, PipeProvider, PipeRequirements, PortDescriptor, PortDirection, PortId, PortKind,
    ReactionCompletion, RelationshipPolicy, ResourceId, SendFailure, StreamId, Transformer,
};

pub type GraphResult<T> = std::result::Result<T, GraphError>;

/// A pipe failed while its definition was checked, before it was bound to an
/// installed edge.
#[derive(Debug, thiserror::Error)]
#[error("{pipe} failed during {operation}: {source}")]
pub struct PipeDefinitionError {
    /// The pipe: the edge it is planned for, or its external binding.
    pub pipe: String,
    pub operation: &'static str,
    #[source]
    pub source: PipeError,
}

impl GraphError {
    pub(crate) fn pipe_definition(
        pipe: String,
        operation: &'static str,
        source: PipeError,
    ) -> Self {
        Self::PipeDefinition(Box::new(PipeDefinitionError {
            pipe,
            operation,
            source,
        }))
    }
}

/// Errors retain the original component/provider cause. A send failure may follow
/// successful delivery to other branches; no rollback or retry is implied.
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    #[error(transparent)]
    LifecycleTimeout(#[from] super::LifecycleTimeoutError),
    #[error(transparent)]
    Poisoned(#[from] drasi_contracts::sync::Poisoned),
    #[error(transparent)]
    Contract(#[from] ContractError),
    #[error(transparent)]
    Control(#[from] super::ControlError),
    #[error(transparent)]
    Recovery(#[from] super::RecoveryValidationError),
    /// Two declarations cannot be connected (an edge or a resource binding),
    /// or a constructed instance differs from its factory's declaration. The
    /// node stays in the graph with this failure until either side changes.
    #[error("component {component} is incompatible: {context}: {source}")]
    Incompatible {
        component: ComponentId,
        phase: super::FailurePhase,
        context: String,
        #[source]
        source: drasi_contracts::Incompatibility,
    },
    #[error("component {component} validation failed: {source}")]
    Validation {
        component: ComponentId,
        #[source]
        source: anyhow::Error,
    },
    #[error("component addition rejected: {cause}")]
    AdditionRejected {
        #[source]
        cause: Box<GraphError>,
        addition: Arc<addition::RejectedAddition>,
    },
    #[error("component UUID already belongs to {existing}")]
    DuplicateComponentId { existing: Box<ComponentConflict> },
    #[error("component name already belongs to {existing}")]
    DuplicateComponentName { existing: Box<ComponentConflict> },
    #[error("externally assigned component UUID {component} is not permitted; create the component through DrasiLib or enable allowExternalComponentIds when constructing the instance")]
    ExternalComponentId { component: ComponentId },
    #[error("resolving graph-owned component references failed: {source}")]
    ReferenceResolution { source: anyhow::Error },
    #[error("invalid graph topology: {reason}")]
    Topology { reason: String },
    #[error("cannot start graph in state {state:?}")]
    InvalidState { state: GraphState },
    #[error("graph revision changed: expected {expected:?}, actual {actual:?}")]
    StaleRevision {
        expected: GraphRevision,
        actual: GraphRevision,
    },
    #[error("reconciliation impact changed at revision {revision:?}; obtain a new preview")]
    StalePreview { revision: GraphRevision },
    #[error("observation or command targets an obsolete component generation or operation")]
    StaleGeneration,
    #[error("the graph controller is closed")]
    ControllerClosed,
    #[error("graph {graph} run {run_epoch} driver failed: {source}")]
    Driver {
        graph: Arc<str>,
        run_epoch: u64,
        #[source]
        source: anyhow::Error,
    },
    #[error("the graph observation queue is full")]
    ObservationQueueFull,
    #[error("a conflicting component lifecycle operation is still in progress")]
    OperationInProgress,
    #[error("reconciliation did not reach its processing or cleanup boundary before the deadline")]
    ReconciliationTimeout,
    #[error("no selected component could be activated; inspect the per-component startup report")]
    StartupIncomplete,
    #[error("component {component} lost its explicit lifecycle dependency {dependency}")]
    DependencyUnavailable {
        component: ComponentId,
        dependency: ComponentId,
    },
    #[error("component {component} construction failed: {source}")]
    Creation {
        component: ComponentId,
        disposition: super::FailureDisposition,
        #[source]
        source: anyhow::Error,
    },
    #[error("component {component} was stopped before its construction completed; start it to retry construction")]
    CreationStopped { component: ComponentId },
    #[error("start of component {component} was superseded by a later stop before it began")]
    StartSuperseded { component: ComponentId },
    #[error("resource {resource} cleanup failed: {source}")]
    ResourceCleanup {
        resource: ResourceId,
        #[source]
        source: anyhow::Error,
    },
    #[error("resource {resource} construction failed: {source}")]
    ResourceCreation {
        resource: ResourceId,
        #[source]
        source: anyhow::Error,
    },
    #[error("{cause}")]
    Reported {
        #[source]
        cause: Arc<GraphError>,
    },
    /// A pipe of an installed edge failed; `edge` is its index in the graph.
    #[error("pipe for edge {edge} failed: {source}")]
    Pipe {
        edge: usize,
        #[source]
        source: PipeError,
    },
    #[error(transparent)]
    PipeDefinition(Box<PipeDefinitionError>),
    #[error("component {component} failed during {operation}: {source}")]
    Component {
        component: ComponentId,
        operation: &'static str,
        #[source]
        source: anyhow::Error,
    },
    #[error("component {component} violated its emission/descriptor contract: {reason}")]
    Emission {
        component: ComponentId,
        reason: String,
    },
    #[error("edge {edge} could not confirm acceptance after {accepted_branches} accepted branches: {source}")]
    Forward {
        edge: usize,
        accepted_branches: usize,
        #[source]
        source: Box<SendFailure>,
    },
    #[error("graph cancelled; accepted/delivered events and effects are not rolled back")]
    Cancelled,
    #[error("component {component} stop exceeded the cleanup deadline")]
    StopTimeout { component: ComponentId },
    #[error("graph cleanup failed (original failure: {primary:?}): {errors:?}")]
    Cleanup {
        #[source]
        primary: Option<Box<GraphError>>,
        errors: Vec<GraphError>,
    },
}

impl From<drasi_core_types::ComponentIdentityError> for GraphError {
    fn from(error: drasi_core_types::ComponentIdentityError) -> Self {
        Self::Contract(error.into())
    }
}

fn validate_role(
    descriptor: &ComponentDescriptor,
    role: ComponentRole,
    completion: Option<ReactionCompletion>,
) -> GraphResult<()> {
    let count = |direction, kind| {
        descriptor
            .ports()
            .iter()
            .filter(|port| port.direction() == direction && port.kind() == kind)
            .count()
    };
    let inputs = count(PortDirection::Input, PortKind::Data);
    let outputs = count(PortDirection::Output, PortKind::Data);
    let bootstrap_inputs = count(PortDirection::Input, PortKind::Bootstrap);
    let bootstrap_outputs = count(PortDirection::Output, PortKind::Bootstrap);
    // Several state inputs are valid when each belongs to a distinct data
    // input. A lone bootstrap input may instead be a component-wide seed.
    let distinct_input_lanes = || {
        descriptor
            .ports()
            .iter()
            .filter(|p| p.direction() == PortDirection::Input && p.kind() == PortKind::Data)
            .filter_map(|p| descriptor.state_port_for(p.id()))
            .count()
    };
    let valid = (bootstrap_inputs <= 1 || distinct_input_lanes() == bootstrap_inputs)
        && match role {
            ComponentRole::Source => inputs == 0 && outputs > 0,
            ComponentRole::Transformer => inputs > 0 && outputs > 0,
            ComponentRole::Reaction => inputs > 0 && outputs == 0 && bootstrap_outputs == 0,
            ComponentRole::Service => descriptor.ports().is_empty(),
            ComponentRole::BootstrapProvider => {
                inputs == 0 && outputs == 0 && bootstrap_inputs == 0 && bootstrap_outputs > 0
            }
        };
    if !valid || (role == ComponentRole::Reaction) != completion.is_some() {
        return Err(topology(format!(
            "invalid role/ports/completion for {}",
            descriptor.id()
        )));
    }
    if let Some(progress) = descriptor.output_progress() {
        if outputs == 0 || (role == ComponentRole::Source && progress == OutputProgress::Relay) {
            return Err(topology(format!(
                "invalid output progress for {}",
                descriptor.id()
            )));
        }
    }
    Ok(())
}

fn validate_edge_contract(
    output: &PortDescriptor,
    input: &PortDescriptor,
    completion: Option<ReactionCompletion>,
    capabilities: &PipeCapabilities,
    requirements: &PipeRequirements,
) -> GraphResult<()> {
    if let Some(completion) = completion {
        for requirements in [requirements, output.requirements(), input.requirements()] {
            validate_reaction_completion(completion, requirements)?;
        }
        if capabilities
            .supported()
            .contains(&PipeCapability::ExplicitAcknowledgement)
        {
            validate_reaction_completion(
                completion,
                &PipeRequirements::new([PipeCapability::ExplicitAcknowledgement]),
            )?;
        }
    }
    validate_connection(output, input, capabilities)?;
    capabilities.validate(requirements)?;
    for capability in capabilities.supported() {
        if !matches!(
            capability,
            PipeCapability::FifoPerStream
                | PipeCapability::RankedEventOrder
                | PipeCapability::Backpressure
                | PipeCapability::DurableAcceptance
                | PipeCapability::ExplicitAcknowledgement
                | PipeCapability::Replay
                | PipeCapability::RetainedHistory
        ) {
            return Err(ContractError::UnsupportedCapability {
                capability: *capability,
            }
            .into());
        }
    }
    if capabilities.capacity().is_none() {
        return Err(topology(
            "every edge must declare a finite nonzero capacity",
        ));
    }
    Ok(())
}

// INVARIANT: declared producer; declared consumer; declared successor
#[allow(clippy::expect_used)]
fn dependency_order(
    ids: &BTreeMap<ComponentId, usize>,
    edges: &[EdgeSnapshot],
    subscriptions: &[(ComponentId, ComponentId)],
) -> GraphResult<Vec<usize>> {
    let mut successors: BTreeMap<_, BTreeSet<_>> = ids
        .values()
        .map(|index| (*index, BTreeSet::new()))
        .collect();
    let mut indegree: BTreeMap<_, usize> = ids.values().map(|index| (*index, 0)).collect();
    let links = edges
        .iter()
        .map(|edge| {
            (
                &edge.definition.from.component,
                &edge.definition.to.component,
            )
        })
        .chain(subscriptions.iter().map(|(from, to)| (from, to)));
    for (from, to) in links {
        let to = *ids.get(to).ok_or_else(|| topology("unknown consumer"))?;
        // A declared subscription may wait for a producer that has not been added.
        let Some(&from) = ids.get(from) else {
            continue;
        };
        if successors
            .get_mut(&from)
            .expect("declared producer")
            .insert(to)
        {
            *indegree.get_mut(&to).expect("declared consumer") += 1;
        }
    }
    let mut ready: VecDeque<_> = indegree
        .iter()
        .filter_map(|(index, degree)| (*degree == 0).then_some(*index))
        .collect();
    let mut order = Vec::new();
    while let Some(index) = ready.pop_front() {
        order.push(index);
        for successor in &successors[&index] {
            let degree = indegree.get_mut(successor).expect("declared successor");
            *degree -= 1;
            if *degree == 0 {
                ready.push_back(*successor);
            }
        }
    }
    if order.len() != ids.len() {
        return Err(topology("cycles (including self-loops) are not supported"));
    }
    Ok(order)
}

impl GraphError {
    pub fn underlying(&self) -> &GraphError {
        match self {
            Self::Reported { cause } => cause.underlying(),
            error => error,
        }
    }
}

/// Controller scope state, not a synthetic running graph-root component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphState {
    Ready,
    Starting,
    Running,
    Stopping,
    Completed,
    Cancelled,
    Failed,
    /// Run dropped or stop failed: call `Graph::shutdown` to await hooks.
    CleanupRequired,
}

pub use drasi_contracts::ComponentRole;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Endpoint {
    pub component: ComponentId,
    pub port: PortId,
}

impl Endpoint {
    pub fn new(component: ComponentId, port: PortId) -> Self {
        Self { component, port }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct EdgeDefinition {
    pub from: Endpoint,
    pub to: Endpoint,
}

impl EdgeDefinition {
    pub fn new(from: Endpoint, to: Endpoint) -> Self {
        Self { from, to }
    }

    /// `component:port -> component:port`, for errors.
    pub(crate) fn label(&self) -> String {
        format!(
            "{}:{} -> {}:{}",
            self.from.component, self.from.port, self.to.component, self.to.port
        )
    }
}

/// Descriptive data only: no providers, resolved secrets, or live endpoints.
#[derive(Debug, Clone)]
pub struct NodeSnapshot {
    /// Mutable graph metadata, independent of the plugin's execution descriptor.
    pub name: ComponentName,
    pub descriptor: ComponentDescriptor,
    pub role: ComponentRole,
    pub completion: Option<ReactionCompletion>,
    pub output_streams: BTreeMap<PortId, StreamId>,
    pub input_merge: InputMergePolicy,
}

#[derive(Debug, Clone)]
pub struct EdgeSnapshot {
    pub definition: EdgeDefinition,
    pub capabilities: PipeCapabilities,
    pub policy: RelationshipPolicy,
    pub resources: BTreeMap<ResourceId, ResourceRole>,
    pub pipe: DesiredPipe,
}

mod state_lane;

#[derive(Debug, Clone)]
pub struct GraphSnapshot {
    pub id: Arc<str>,
    pub revision: GraphRevision,
    pub nodes: Arc<[NodeSnapshot]>,
    pub edges: Arc<[EdgeSnapshot]>,
    pub requirements: PipeRequirements,
    pub recovery_requirements: Vec<super::RecoveryRequirement>,
    pub lifecycle_policies: BTreeMap<ComponentId, LifecyclePolicy>,
    pub specifications: BTreeMap<ComponentId, ComponentSpecification>,
    pub external_bindings: BTreeMap<ComponentId, BindingToken>,
    pub resources: BTreeMap<ResourceId, ResourceSpecification>,
    /// Host-supplied construction recipes. These are privileged configuration,
    /// not properties inferred from arbitrary provider objects.
    pub resource_configurations: BTreeMap<ResourceId, serde_json::Value>,
    pub resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourceRole>>,
    pub unbound_relationships: Arc<[DesiredRelationship]>,
    /// Host-declared control-only adjacency.
    pub control_connections: Arc<[(ComponentId, ComponentId)]>,
    /// Data subscriptions implemented by ordinary source/query/reaction hosts.
    pub subscriptions: Arc<[(ComponentId, ComponentId)]>,
    pub readiness_required: BTreeSet<ComponentId>,
    pub component_resources: BTreeMap<ComponentId, BTreeSet<ResourceId>>,
    pub component_plugins: BTreeMap<ComponentId, PluginIdentity>,
}

impl GraphSnapshot {
    pub(super) fn has_input_definition(&self, component: &ComponentId) -> bool {
        self.edges
            .iter()
            .any(|e| &e.definition.to.component == component)
            || self
                .unbound_relationships
                .iter()
                .any(|e| &e.definition.to.component == component)
            || self.subscriptions.iter().any(|(_, to)| to == component)
    }

    /// Whether a relationship connects bootstrap ports rather than data ports.
    pub fn is_bootstrap_relationship(&self, edge: &EdgeDefinition) -> bool {
        self.nodes
            .iter()
            .find(|node| node.descriptor.id() == &edge.from.component)
            .and_then(|node| {
                node.descriptor
                    .ports()
                    .iter()
                    .find(|port| port.id() == &edge.from.port)
            })
            .is_some_and(|port| port.kind() == PortKind::Bootstrap)
    }

    pub(crate) fn data_connections(&self) -> impl Iterator<Item = (&ComponentId, &ComponentId)> {
        self.edges
            .iter()
            .map(|edge| &edge.definition)
            .chain(
                self.unbound_relationships
                    .iter()
                    .map(|edge| &edge.definition),
            )
            .filter(|edge| !self.is_bootstrap_relationship(edge))
            .map(|edge| (&edge.from.component, &edge.to.component))
            .chain(self.subscriptions.iter().map(|(from, to)| (from, to)))
    }

    /// Immediate upstream components, including host-managed subscriptions.
    /// Unresolved producer identities remain visible until supplied or removed.
    pub fn data_dependencies(&self, component: &ComponentId) -> BTreeSet<ComponentId> {
        self.data_connections()
            .filter(|(_, to)| to == &component)
            .map(|(from, _)| from.clone())
            .collect()
    }

    pub fn data_dependents(&self, component: &ComponentId) -> BTreeSet<ComponentId> {
        self.data_connections()
            .filter(|(from, _)| from == &component)
            .map(|(_, to)| to.clone())
            .collect()
    }
}

enum NodeObject {
    Source(Box<dyn EnvelopeSource>),
    Transformer(Box<dyn Transformer>),
    Reaction(Box<dyn EnvelopeReaction>),
    Service(Box<dyn super::Service>),
    BootstrapProvider(Box<dyn super::BootstrapProvider>),
    Deferred {
        specification: Arc<ComponentSpecification>,
        factory: Arc<dyn ComponentFactory>,
    },
    Unresolved(Arc<DesiredComponent>),
}

impl NodeObject {
    /// A constructed component's own declared description; `None` for a
    /// component that is not constructed yet.
    pub(super) fn description(&self) -> Option<drasi_contracts::ComponentDescription> {
        match self {
            Self::Source(component) => Some(component.description()),
            Self::Transformer(component) => Some(component.description()),
            Self::Reaction(component) => Some(component.description()),
            Self::Service(component) => Some(component.description()),
            Self::BootstrapProvider(component) => Some(component.description()),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    fn is_constructed(&self) -> bool {
        !matches!(self, Self::Deferred { .. } | Self::Unresolved(_))
    }

    fn constructed(&mut self) -> anyhow::Result<&mut dyn super::Component> {
        match self {
            Self::Source(component) => Ok(component.as_mut()),
            Self::Transformer(component) => Ok(component.as_mut()),
            Self::Reaction(component) => Ok(component.as_mut()),
            Self::Service(component) => Ok(component.as_mut()),
            Self::BootstrapProvider(component) => Ok(component.as_mut()),
            Self::Deferred { .. } | Self::Unresolved(_) => {
                anyhow::bail!("component has not been constructed")
            }
        }
    }

    async fn initialize(&mut self, context: &super::InitializeContext) -> anyhow::Result<()> {
        self.constructed()?.initialize(context).await
    }

    async fn dispose(&mut self, context: &super::DisposeContext) -> anyhow::Result<()> {
        if !self.is_constructed() {
            return Ok(());
        }
        self.constructed()?.dispose(context).await
    }

    async fn pause(&mut self, context: &super::PauseContext) -> anyhow::Result<()> {
        self.constructed()?.pause(context).await
    }

    async fn resume(&mut self, context: &super::ResumeContext) -> anyhow::Result<()> {
        self.constructed()?.resume(context).await
    }

    fn recovery_contract(&self) -> super::ComponentRecovery {
        match self {
            Self::Source(component) => {
                let mut contract = if let Some(admission) = component.admission() {
                    let mut contract =
                        super::ComponentRecovery::admitted(admission.channel().durability())
                            .replay_to_durable_delivery();
                    contract.source_admission = Some(admission);
                    contract
                } else {
                    component.recovery_contract()
                };
                if let Some(progress) = component.recovery_progress() {
                    contract.replay_progress = Some(progress);
                }
                contract
            }
            Self::Transformer(component) => {
                let mut contract = component.recovery_contract();
                if matches!(
                    contract.processing,
                    super::recovery::ProcessingRecovery::Stateless
                ) && component.wakeup_source().is_some()
                {
                    contract.processing = super::recovery::ProcessingRecovery::StatelessWithWakeup;
                }
                contract
            }
            Self::Reaction(component) => component.recovery_contract(),
            Self::Service(component) => component.recovery_contract(),
            Self::BootstrapProvider(component) => component.recovery_contract(),
            Self::Deferred { .. } | Self::Unresolved(_) => super::ComponentRecovery::default(),
        }
    }

    fn query_api(&self) -> Option<Arc<super::QueryApi>> {
        match self {
            Self::Source(component) => component.query_api(),
            Self::Transformer(component) => component.query_api(),
            Self::Reaction(component) => component.query_api(),
            Self::Service(component) => component.query_api(),
            Self::BootstrapProvider(component) => component.query_api(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    fn source_schema_reader(&self) -> Option<Arc<dyn super::SourceSchemaReader>> {
        match self {
            Self::Source(component) => component.source_schema_reader(),
            Self::Transformer(component) => component.source_schema_reader(),
            Self::Reaction(component) => component.source_schema_reader(),
            Self::Service(component) => component.source_schema_reader(),
            Self::BootstrapProvider(component) => component.source_schema_reader(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    fn output_readers(&self) -> super::OutputReaders {
        match self {
            Self::Source(component) => component.output_readers(),
            Self::Transformer(component) => component.output_readers(),
            Self::Reaction(component) => component.output_readers(),
            Self::Service(component) => component.output_readers(),
            Self::BootstrapProvider(component) => component.output_readers(),
            Self::Deferred { .. } | Self::Unresolved(_) => super::OutputReaders::default(),
        }
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        match self {
            Self::Source(component) => component.descriptor(),
            Self::Transformer(component) => component.descriptor(),
            Self::Reaction(component) => component.descriptor(),
            Self::Service(component) => component.descriptor(),
            Self::BootstrapProvider(component) => component.descriptor(),
            Self::Deferred { specification, .. } => &specification.descriptor,
            Self::Unresolved(definition) => &definition.descriptor,
        }
    }

    fn role(&self) -> ComponentRole {
        match self {
            Self::Source(_) => ComponentRole::Source,
            Self::Transformer(_) => ComponentRole::Transformer,
            Self::Reaction(_) => ComponentRole::Reaction,
            Self::Service(_) => ComponentRole::Service,
            Self::BootstrapProvider(_) => ComponentRole::BootstrapProvider,
            Self::Deferred { specification, .. } => specification.role,
            Self::Unresolved(definition) => definition.role,
        }
    }

    fn completion(&self) -> Option<ReactionCompletion> {
        match self {
            Self::Reaction(component) => Some(component.completion()),
            Self::Deferred { specification, .. } => specification.completion,
            Self::Unresolved(definition) => definition.completion,
            _ => None,
        }
    }

    async fn start(&mut self, context: &super::StartContext) -> anyhow::Result<()> {
        self.constructed()?.start(context).await
    }

    fn binds_inputs(&self) -> bool {
        match self {
            Self::Source(_) | Self::Deferred { .. } | Self::Unresolved(_) => false,
            Self::Transformer(component) => component.binds_inputs(),
            Self::Reaction(component) => component.binds_inputs(),
            Self::Service(component) => component.binds_inputs(),
            Self::BootstrapProvider(component) => component.binds_inputs(),
        }
    }

    async fn bind_inputs(&mut self, bindings: &[super::InputBinding]) -> anyhow::Result<()> {
        match self {
            Self::Source(_) | Self::Deferred { .. } | Self::Unresolved(_) => Ok(()),
            Self::Transformer(component) => component.bind_inputs(bindings).await,
            Self::Reaction(component) => component.bind_inputs(bindings).await,
            Self::Service(component) => component.bind_inputs(bindings).await,
            Self::BootstrapProvider(component) => component.bind_inputs(bindings).await,
        }
    }

    async fn stop(&mut self, context: &super::StopContext) -> anyhow::Result<()> {
        self.constructed()?.stop(context).await
    }

    /// Assess a proposed change against this live object, if it manages updates.
    fn assess_update(
        &self,
        current: &super::ComponentSpecification,
        proposed: &super::ComponentSpecification,
    ) -> anyhow::Result<Option<super::Assessment>> {
        let component: &dyn super::Component = match self {
            Self::Source(component) => component.as_ref(),
            Self::Transformer(component) => component.as_ref(),
            Self::Reaction(component) => component.as_ref(),
            Self::Service(component) => component.as_ref(),
            Self::BootstrapProvider(component) => component.as_ref(),
            Self::Deferred { .. } | Self::Unresolved(_) => return Ok(None),
        };
        match component.management() {
            Some(management) => management.assess(current, proposed),
            None => Ok(None),
        }
    }

    async fn apply_update(
        &mut self,
        context: &super::ApplyContext,
        update: ComponentUpdateContext,
    ) -> Result<(), super::ApplyError> {
        let management = self
            .constructed()
            .map_err(super::ApplyError::Failed)?
            .management_mut()
            .ok_or_else(|| super::ApplyError::Refused {
                now_requires: Some(super::UpdateBoundary::Replace),
                reason: "component does not provide instance management".into(),
            })?;
        management.apply(context, update).await
    }

    fn bind_control(&mut self, control: super::ComponentControl) {
        match self {
            Self::Source(component) => component.bind_control(control),
            Self::Transformer(component) => component.bind_control(control),
            Self::Reaction(component) => component.bind_control(control),
            Self::Service(component) => component.bind_control(control),
            Self::BootstrapProvider(component) => component.bind_control(control),
            Self::Deferred { .. } | Self::Unresolved(_) => {}
        }
    }

    fn bind_bootstrap(&mut self, ports: super::BootstrapPorts) {
        match self {
            Self::Source(component) => component.bind_bootstrap(ports),
            Self::Transformer(component) => component.bind_bootstrap(ports),
            Self::Reaction(component) => component.bind_bootstrap(ports),
            Self::Service(component) => component.bind_bootstrap(ports),
            Self::BootstrapProvider(component) => component.bind_bootstrap(ports),
            Self::Deferred { .. } | Self::Unresolved(_) => {}
        }
    }

    #[cfg(feature = "test-support")]
    fn bind_query_test_support(
        &mut self,
        inspector: &super::GraphInspector,
        generation: super::ComponentGeneration,
    ) {
        if let Self::Transformer(component) = self {
            component.bind_query_test_support(inspector, generation);
        }
    }

    fn control_handler(&self) -> Option<Arc<dyn super::ControlHandler>> {
        match self {
            Self::Source(component) => component.control_handler(),
            Self::Transformer(component) => component.control_handler(),
            Self::Reaction(component) => component.control_handler(),
            Self::Service(component) => component.control_handler(),
            Self::BootstrapProvider(component) => component.control_handler(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    fn worker_failures(&self) -> Option<Arc<dyn super::WorkerFailures>> {
        match self {
            Self::Source(component) => component.worker_failures(),
            Self::Transformer(component) => component.worker_failures(),
            Self::Reaction(component) => component.worker_failures(),
            Self::Service(component) => component.worker_failures(),
            Self::BootstrapProvider(component) => component.worker_failures(),
            Self::Deferred { .. } | Self::Unresolved(_) => None,
        }
    }

    fn requires_readiness_confirmation(&self) -> bool {
        match self {
            Self::Source(component) => component.requires_readiness_confirmation(),
            Self::Transformer(component) => component.requires_readiness_confirmation(),
            Self::Reaction(component) => component.requires_readiness_confirmation(),
            Self::Service(component) => component.requires_readiness_confirmation(),
            Self::BootstrapProvider(component) => component.requires_readiness_confirmation(),
            Self::Deferred { .. } | Self::Unresolved(_) => false,
        }
    }

    fn observer_delivery(&self) -> Option<Arc<dyn super::ObserverDelivery>> {
        match self {
            Self::Reaction(component) => component.observer_delivery(),
            _ => None,
        }
    }
}

/// Entire topology is validated by `build` before any provider creation or start.
///
/// Policy: DAG; unique component IDs and names within this graph, port IDs within each
/// component, edges and output stream IDs within the graph. Unused ports do
/// not prevent startup. Required connections to undeclared components wait for
/// their bindings. Outputs require a stream before connection. Sources have
/// only outputs, reactions only inputs, transformers both. Graph IDs
/// are local descriptive IDs (there is no process-wide graph registry).
/// One producer output cannot route to multiple input ports of the same component:
/// independent queues would not preserve component-wide FIFO for that stream.
pub struct GraphBuilder {
    feedback_shutdown: bool,
    id: Arc<str>,
    telemetry: crate::observability::TelemetryOptions,
    resolved_telemetry: Option<crate::observability::GraphTelemetry>,
    logging: Option<crate::observability::ComponentLogRuntime>,
    components: Vec<(ComponentName, NodeObject)>,
    edges: Vec<(EdgeDefinition, Box<dyn PipeProvider>)>,
    streams: Vec<(Endpoint, StreamId)>,
    requirements: PipeRequirements,
    recovery_requirements: Vec<super::RecoveryRequirement>,
    cleanup_timeout: Duration,
    activation_timeout: Duration,
    construction_timeout: Duration,
    resource_construction_timeout: Duration,
    startup_timeout: Duration,
    shutdown_timeout: Duration,
    lifecycle_policies: BTreeMap<ComponentId, LifecyclePolicy>,
    relationship_policies: BTreeMap<EdgeDefinition, RelationshipPolicy>,
    resources: BTreeMap<ResourceId, ResourceSpecification>,
    resource_configurations: BTreeMap<ResourceId, serde_json::Value>,
    resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourceRole>>,
    resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    input_merge: BTreeMap<ComponentId, InputMergePolicy>,
    unbound_relationships: Vec<DesiredRelationship>,
    readiness_required: BTreeSet<ComponentId>,
}

impl GraphBuilder {
    /// Coordinate finite same-graph feedback before whole-graph stop.
    /// External admission is fenced first; future wakeups are not admitted.
    /// Unknown pipe-idle observations and feedback cycles that cannot progress
    /// fail rather than claiming completed handling.
    pub fn feedback_shutdown(mut self, enabled: bool) -> Self {
        self.feedback_shutdown = enabled;
        self
    }

    pub fn with_telemetry(
        mut self,
        settings: impl Into<crate::observability::TelemetryOptions>,
    ) -> Self {
        self.telemetry = settings.into();
        self.resolved_telemetry = None;
        self
    }

    /// Binds capture for factory contexts; never installs a subscriber or logger.
    pub fn with_component_logging(
        mut self,
        logging: crate::observability::ComponentLogRuntime,
    ) -> Self {
        self.logging = Some(logging);
        self
    }

    pub(crate) fn with_observability(
        mut self,
        observability: crate::observability::RuntimeObservability,
    ) -> Self {
        self.resolved_telemetry = Some(observability.telemetry);
        self.logging = observability.logging;
        self
    }

    pub fn require_recovery(mut self, requirement: super::RecoveryRequirement) -> Self {
        self.recovery_requirements.push(requirement);
        self
    }

    /// Build component declarations and bindings without starting their execution.
    pub fn build_components(self) -> GraphResult<super::ComponentBatch> {
        self.build()?.into_component_batch()
    }

    pub fn require_downstream_ready(mut self, component: ComponentId) -> Self {
        self.readiness_required.insert(component);
        self
    }
    pub fn input_merge(mut self, component: ComponentId, policy: InputMergePolicy) -> Self {
        self.input_merge.insert(component, policy);
        self
    }

    pub fn component(
        mut self,
        name: ComponentName,
        specification: ComponentSpecification,
        factory: Arc<dyn ComponentFactory>,
    ) -> Self {
        self.components.push((
            name,
            NodeObject::Deferred {
                specification: Arc::new(specification),
                factory,
            },
        ));
        self
    }

    pub fn declare_resource(mut self, specification: ResourceSpecification) -> GraphResult<Self> {
        validate_identifier("resource binding", &specification.binding)?;
        if self
            .resources
            .insert(specification.id.clone(), specification)
            .is_some()
        {
            return Err(topology("duplicate resource specification"));
        }
        Ok(self)
    }

    pub fn resource_configuration(
        mut self,
        resource: ResourceId,
        configuration: serde_json::Value,
    ) -> GraphResult<Self> {
        if !configuration.is_object() {
            return Err(topology("resource configuration must be an object"));
        }
        if self
            .resource_configurations
            .insert(resource, configuration)
            .is_some()
        {
            return Err(topology("duplicate resource configuration"));
        }
        Ok(self)
    }

    pub fn provide_resource(
        mut self,
        id: ResourceId,
        resource: ResourceHandle,
    ) -> GraphResult<Self> {
        if self.resource_handles.insert(id, resource).is_some() {
            return Err(topology("duplicate constructed resource binding"));
        }
        Ok(self)
    }

    /// Retain the dependency until the dependent resource has finished cleanup.
    pub fn resource_dependency(
        mut self,
        resource: ResourceId,
        dependency: ResourceId,
        role: ResourceRole,
    ) -> GraphResult<Self> {
        if self
            .resource_dependencies
            .entry(resource)
            .or_default()
            .insert(dependency, role)
            .is_some()
        {
            return Err(topology("duplicate resource dependency"));
        }
        Ok(self)
    }

    pub fn source(mut self, name: ComponentName, source: Box<dyn EnvelopeSource>) -> Self {
        self.components.push((name, NodeObject::Source(source)));
        self
    }

    pub fn transformer(mut self, name: ComponentName, transformer: Box<dyn Transformer>) -> Self {
        self.components
            .push((name, NodeObject::Transformer(transformer)));
        self
    }

    pub fn reaction(mut self, name: ComponentName, reaction: Box<dyn EnvelopeReaction>) -> Self {
        self.components.push((name, NodeObject::Reaction(reaction)));
        self
    }

    pub fn service(mut self, name: ComponentName, service: Box<dyn super::Service>) -> Self {
        self.components.push((name, NodeObject::Service(service)));
        self
    }

    pub fn bootstrap_provider(
        mut self,
        name: ComponentName,
        provider: Box<dyn super::BootstrapProvider>,
    ) -> Self {
        self.components
            .push((name, NodeObject::BootstrapProvider(provider)));
        self
    }
    pub fn connect(mut self, edge: EdgeDefinition, provider: Box<dyn PipeProvider>) -> Self {
        self.edges.push((edge, provider));
        self
    }

    pub fn bind_stream(mut self, output: Endpoint, stream: StreamId) -> Self {
        self.streams.push((output, stream));
        self
    }

    pub fn lifecycle_policy(mut self, component: ComponentId, policy: LifecyclePolicy) -> Self {
        self.lifecycle_policies.insert(component, policy);
        self
    }

    pub fn relationship_policy(mut self, edge: EdgeDefinition, policy: RelationshipPolicy) -> Self {
        self.relationship_policies.insert(edge, policy);
        self
    }

    pub fn requirements(mut self, requirements: PipeRequirements) -> Self {
        self.requirements = requirements;
        self
    }

    /// Timeout reused by cleanup passes, not one overall shutdown deadline.
    /// Every attempted component's stop
    /// is polled, even if an earlier hook exhausts the deadline. Timeouts/errors
    /// leave CleanupRequired; caller drop cannot await asynchronous cleanup.
    pub fn cleanup_timeout(mut self, timeout: Duration) -> Self {
        self.cleanup_timeout = timeout;
        self
    }

    /// Bounds each component's input binding, start hook and output binding.
    /// Defaults to 300 seconds. A timeout quarantines interrupted work until cleanup.
    pub fn activation_timeout(mut self, timeout: Duration) -> Self {
        self.activation_timeout = timeout;
        self
    }

    /// Bound component construction and configuration callbacks. Defaults to five seconds.
    pub fn construction_timeout(mut self, timeout: Duration) -> Self {
        self.construction_timeout = timeout;
        self
    }

    /// Bound each resource constructor. Defaults to thirty seconds.
    pub fn resource_construction_timeout(mut self, timeout: Duration) -> Self {
        self.resource_construction_timeout = timeout;
        self
    }

    /// Bound waiting for deployment and startup outcomes. Accepted work remains owned.
    pub fn startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Bound waiting for stop/shutdown outcomes without abandoning unfinished cleanup.
    pub fn shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    pub fn build(mut self) -> GraphResult<Graph> {
        validate_identifier("graph", &self.id)?;
        let telemetry = match self.resolved_telemetry.take() {
            Some(telemetry) => telemetry,
            None => self
                .telemetry
                .resolve(&self.id, None)
                .map_err(|error| topology(error.to_string()))?,
        };
        if self
            .logging
            .as_ref()
            .is_some_and(|logging| logging.is_closed())
        {
            return Err(topology("component logging is closed"));
        }
        let observability = crate::observability::RuntimeObservability {
            logging: self.logging.take(),
            telemetry,
        };
        for (name, timeout) in [
            ("construction", self.construction_timeout),
            ("resource construction", self.resource_construction_timeout),
            ("startup", self.startup_timeout),
            ("shutdown", self.shutdown_timeout),
        ] {
            super::OperationDeadline::new(self.id.clone(), name, timeout)?;
        }
        if self
            .resource_constructors
            .keys()
            .any(|id| !self.resources.contains_key(id) || self.resource_handles.contains_key(id))
        {
            return Err(topology(
                "a resource constructor needs an unbound resource declaration",
            ));
        }
        resources::construction_order(self.resources.values(), &self.resource_dependencies)?;
        resources::validate_constructed_dependencies(
            &self.resource_dependencies,
            &self.resource_handles,
        )?;
        if self
            .resource_configurations
            .keys()
            .any(|id| !self.resources.contains_key(id))
        {
            return Err(topology(
                "resource configuration names an undeclared resource",
            ));
        }
        if self.cleanup_timeout.is_zero()
            || std::time::Instant::now()
                .checked_add(self.cleanup_timeout)
                .is_none()
        {
            return Err(topology(
                "cleanup timeout must be nonzero and representable",
            ));
        }
        if self.activation_timeout.is_zero()
            || std::time::Instant::now()
                .checked_add(self.activation_timeout)
                .is_none()
        {
            return Err(topology(
                "activation timeout must be nonzero and representable",
            ));
        }
        let mut ids = BTreeMap::new();
        let mut names = BTreeMap::new();
        let mut nodes = Vec::new();
        for (id, handle) in &self.resource_handles {
            let declaration = self
                .resources
                .get(id)
                .ok_or_else(|| topology(format!("resource {id} was not declared")))?;
            if declaration.role != handle.role() {
                return Err(topology(format!("resource {id} has an incompatible role")));
            }
        }
        for (index, (name, component)) in self.components.iter().enumerate() {
            let descriptor = component.descriptor();
            let conflict = |prior: usize| {
                let (name, component) = &self.components[prior];
                ComponentConflict::new(
                    component.descriptor(),
                    name,
                    component.role(),
                    match component {
                        NodeObject::Deferred { specification, .. } => Some(specification),
                        NodeObject::Unresolved(definition) => match &definition.construction {
                            ComponentConstruction::Factory(specification) => Some(specification),
                            ComponentConstruction::External { .. } => None,
                        },
                        _ => None,
                    },
                )
            };
            if let Some(prior) = ids.insert(descriptor.id().clone(), index) {
                return Err(GraphError::DuplicateComponentId {
                    existing: Box::new(conflict(prior)),
                });
            }
            if let Some(prior) = names.insert(name.clone(), index) {
                return Err(GraphError::DuplicateComponentName {
                    existing: Box::new(conflict(prior)),
                });
            }
            validate_source_progress(component, &self.id)?;
            if let NodeObject::Deferred {
                specification,
                factory,
            } = component
            {
                specification::validate_specification(
                    &self.id,
                    specification,
                    factory.as_ref(),
                    &self.resources,
                    &self.resource_handles,
                )?;
            }
            validate_role(descriptor, component.role(), component.completion())?;
            component
                .output_readers()
                .validate(descriptor)
                .map_err(|error| topology(error.to_string()))?;
            nodes.push(NodeSnapshot {
                name: name.clone(),
                descriptor: descriptor.clone(),
                role: component.role(),
                completion: component.completion(),
                output_streams: BTreeMap::new(),
                input_merge: self
                    .input_merge
                    .get(descriptor.id())
                    .copied()
                    .unwrap_or_default(),
            });
        }
        let mut bound = Vec::new();
        for (edge, provider) in std::mem::take(&mut self.edges) {
            if ids.contains_key(&edge.from.component) && ids.contains_key(&edge.to.component) {
                bound.push((edge, provider));
                continue;
            }
            let policy = self.relationship_policies.remove(&edge).unwrap_or_default();
            if !policy.required_for_binding || policy.orphan_permitted {
                return Err(topology(
                    "a connection to an undeclared endpoint must require binding",
                ));
            }
            let pipe = provider
                .specification()
                .ok_or_else(|| topology("declare endpoints before binding an external pipe"))?;
            if pipe.resource_dependencies() != provider.resource_dependencies() {
                return Err(topology(
                    "pipe recipe omits its declared resource dependencies",
                ));
            }
            self.unbound_relationships.push(DesiredRelationship {
                definition: edge,
                policy,
                pipe,
            });
        }
        self.edges = bound;
        let mut unbound = Vec::new();
        for relationship in std::mem::take(&mut self.unbound_relationships) {
            if relationship.policy.required_for_binding
                && !relationship.policy.orphan_permitted
                && ids.contains_key(&relationship.definition.from.component)
                && ids.contains_key(&relationship.definition.to.component)
            {
                let provider = relationship
                    .pipe
                    .resolve(&mut TopologyBindings::default())?;
                self.relationship_policies
                    .insert(relationship.definition.clone(), relationship.policy);
                self.edges.push((relationship.definition, provider));
            } else {
                unbound.push(relationship);
            }
        }
        self.unbound_relationships = unbound;
        let mut streams = BTreeSet::new();
        for (endpoint, stream) in self.streams {
            let (index, port) = resolve(&ids, &nodes, &endpoint)?;
            if port.direction() != PortDirection::Output {
                return Err(topology("stream binding must name an output port"));
            }
            if !streams.insert(stream.clone())
                || nodes[index]
                    .output_streams
                    .insert(endpoint.port, stream)
                    .is_some()
            {
                return Err(topology("duplicate stream identity or output binding"));
            }
        }
        let mut pending_edges = BTreeSet::new();
        let mut stream_destinations = BTreeSet::new();
        for relationship in &self.unbound_relationships {
            if !pending_edges.insert(relationship.definition.clone()) {
                return Err(topology("duplicate unbound relationship"));
            }
            if relationship.policy.required_for_binding
                && !stream_destinations.insert((
                    relationship.definition.from.clone(),
                    relationship.definition.to.component.clone(),
                ))
            {
                return Err(topology(
                    "one producer output cannot feed multiple input ports on the same component",
                ));
            }
            validate_unbound_relationship(relationship, &ids, &nodes)?;
            for (id, role) in relationship.pipe.resource_dependencies() {
                if self.resources.get(&id).map(|resource| resource.role) != Some(role) {
                    return Err(topology(
                        "unbound relationship requires an undeclared or incompatible resource",
                    ));
                }
            }
        }
        let mut unique_edges = BTreeSet::new();
        let mut edges = Vec::new();
        let mut used_resources = BTreeMap::new();
        let mut multicast_outputs = BTreeMap::new();
        let mut multicast_subscribers = BTreeSet::new();
        for (edge_index, (edge, provider)) in self.edges.iter().enumerate() {
            if let Some((resource, subscriber)) = provider.multicast_subscription() {
                if multicast_outputs
                    .get(&resource)
                    .is_some_and(|from| from != &edge.from)
                    || !multicast_subscribers.insert((resource.clone(), subscriber))
                {
                    return Err(topology(
                        "multicast requires one producer output and distinct subscriber identities",
                    ));
                }
                multicast_outputs.insert(resource, edge.from.clone());
            }
            let resources = provider.resource_dependencies();
            let exclusive = provider.exclusive_resources();
            for (id, role) in &resources {
                let declaration = self
                    .resources
                    .get(id)
                    .ok_or_else(|| topology(format!("pipe requires undeclared resource {id}")))?;
                if declaration.role != *role {
                    return Err(topology(format!(
                        "pipe resource {id} has an incompatible role"
                    )));
                }
                let exclusive = exclusive.contains(id);
                if used_resources
                    .get(id)
                    .is_some_and(|prior| *prior || exclusive)
                {
                    return Err(topology(format!(
                        "pipe resource {id} requires exclusive binding ownership"
                    )));
                }
                used_resources.insert(id.clone(), exclusive);
            }
            provider
                .validate_resources(&self.resource_handles)
                .map_err(|source| GraphError::Pipe {
                    edge: edge_index,
                    source,
                })?;
            if !unique_edges.insert(edge.clone()) || pending_edges.contains(edge) {
                return Err(topology("duplicate edge"));
            }
            let (from, output) = resolve(&ids, &nodes, &edge.from)?;
            if output.kind() == PortKind::Data
                && !nodes[from].output_streams.contains_key(&edge.from.port)
            {
                return Err(topology(
                    "connect an output only after binding its producer stream",
                ));
            }
            if let Some(DesiredPipe::Qos(config)) = provider.specification() {
                if nodes[from].output_streams.get(&edge.from.port)
                    != Some(&config.definition.stream)
                {
                    return Err(topology(
                        "QoS channel stream differs from its producer output",
                    ));
                }
            }
            let (to, input) = resolve(&ids, &nodes, &edge.to)?;
            if !stream_destinations.insert((edge.from.clone(), edge.to.component.clone())) {
                return Err(topology(
                    "one producer output cannot feed multiple input ports on the same component",
                ));
            }
            let capabilities = provider.capabilities().map_err(|source| GraphError::Pipe {
                edge: edge_index,
                source,
            })?;
            validate_edge_contract(
                output,
                input,
                nodes[to].completion,
                &capabilities,
                &self.requirements,
            )?;
            let pipe = provider
                .specification()
                .unwrap_or_else(|| DesiredPipe::External {
                    binding: BindingToken::generate(),
                    capabilities: capabilities.supported().iter().copied().collect(),
                    capacity: capabilities.capacity().map(std::num::NonZeroUsize::get),
                    resources: resources.clone(),
                    exclusive_resources: provider.exclusive_resources(),
                });
            if pipe.resource_dependencies() != resources {
                return Err(topology(
                    "pipe recipe omits its declared resource dependencies",
                ));
            }
            edges.push(EdgeSnapshot {
                definition: edge.clone(),
                pipe,
                capabilities,
                policy: self
                    .relationship_policies
                    .get(edge)
                    .cloned()
                    .unwrap_or_default(),
                resources,
            });
        }
        controller::reconcile::validate_bootstrap_relationships(&ids, &nodes, &edges)?;
        let order = dependency_order(&ids, &edges, &[])?;
        if self
            .lifecycle_policies
            .keys()
            .any(|id| !ids.contains_key(id))
            || self
                .relationship_policies
                .keys()
                .any(|edge| !unique_edges.contains(edge))
            || self.input_merge.keys().any(|id| !ids.contains_key(id))
            || self
                .readiness_required
                .iter()
                .any(|id| !ids.contains_key(id))
        {
            return Err(topology(
                "lifecycle policy names an undeclared component or relationship",
            ));
        }
        let lifecycle_policies = nodes
            .iter()
            .map(|node| {
                let id = node.descriptor.id().clone();
                let policy = self
                    .lifecycle_policies
                    .get(&id)
                    .cloned()
                    .unwrap_or_default();
                (id, policy)
            })
            .collect();
        let snapshot = GraphSnapshot {
            id: self.id,
            revision: GraphRevision(1),
            nodes: nodes.clone().into(),
            edges: edges.into(),
            requirements: self.requirements,
            recovery_requirements: self.recovery_requirements,
            lifecycle_policies,
            specifications: self
                .components
                .iter()
                .filter_map(|(_, component)| match component {
                    NodeObject::Deferred { specification, .. } => Some((
                        specification.descriptor.id().clone(),
                        specification.as_ref().clone(),
                    )),
                    NodeObject::Unresolved(definition) => match &definition.construction {
                        ComponentConstruction::Factory(specification) => {
                            Some((specification.descriptor.id().clone(), specification.clone()))
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
            external_bindings: self
                .components
                .iter()
                .filter_map(|(_, component)| {
                    if matches!(component, NodeObject::Deferred { .. })
                        || matches!(component, NodeObject::Unresolved(definition)
                            if matches!(definition.construction, ComponentConstruction::Factory(_)))
                    {
                        None
                    } else {
                        Some((
                            component.descriptor().id().clone(),
                            BindingToken::generate(),
                        ))
                    }
                })
                .collect(),
            resources: self.resources,
            resource_configurations: self.resource_configurations,
            resource_dependencies: self.resource_dependencies,
            unbound_relationships: self.unbound_relationships.into(),
            control_connections: Arc::from([]),
            subscriptions: Arc::from([]),
            readiness_required: self.readiness_required,
            component_resources: BTreeMap::new(),
            component_plugins: BTreeMap::new(),
        };
        for ((_, component), node) in self.components.iter().zip(&nodes) {
            if let Some(admission) = component.recovery_contract().source_admission {
                validate_admission(&admission, node, &snapshot, &self.resource_handles, None)?;
            }
        }
        let observed = controller::initial_observations(&snapshot);
        let factories = self
            .components
            .iter()
            .filter_map(|(_, component)| {
                if let NodeObject::Deferred {
                    specification,
                    factory,
                } = component
                {
                    Some((specification.implementation.clone(), factory.clone()))
                } else {
                    None
                }
            })
            .collect();
        let metadata_changes = registry::MetadataChanges::default();
        let components: Vec<_> = self
            .components
            .into_iter()
            .enumerate()
            .map(|(index, (_, component))| {
                controller::InstanceSlot::new(
                    component,
                    ComponentGeneration(index as u64 + 1),
                    metadata_changes.clone(),
                )
            })
            .collect();
        let configurations = ids
            .iter()
            .map(|(id, index)| (id.clone(), components[*index].configuration()))
            .collect();
        let desired = Arc::new(snapshot.clone());
        let registry = watch::channel(Arc::new(GraphRegistrySnapshot::new(
            desired.clone(),
            Arc::new(observed.clone()),
            &self.resource_handles,
            configurations,
            ids.iter()
                .filter_map(|(id, index)| {
                    components[*index].query_api().map(|api| (id.clone(), api))
                })
                .collect(),
            ids.iter()
                .filter_map(|(id, index)| {
                    components[*index]
                        .source_schema_reader()
                        .map(|reader| (id.clone(), reader))
                })
                .collect(),
            ids.iter()
                .filter_map(|(id, index)| {
                    components[*index]
                        .output_readers()
                        .map(|readers| (id.clone(), readers))
                })
                .collect(),
            &factories,
            im::OrdSet::new(),
        )))
        .0;
        metadata_changes.lock_recover().clear();
        let graph = Graph {
            feedback: self
                .feedback_shutdown
                .then(|| Arc::new(crate::graph::pipe::feedback::Activity::default())),
            execution_scope: snapshot.id.clone(),
            observability,
            inspector: super::GraphInspector::new(desired.clone(), Arc::new(observed.clone())),
            next_edge: snapshot.edges.len(),
            next_binding_generation: 1,
            next_resource_generation: 2,
            edges: snapshot.edges.iter().cloned().enumerate().collect(),
            next_generation: nodes.len() as u64 + 1,
            nodes,
            factories,
            desired: watch::channel(desired).0,
            snapshot,
            observed: watch::channel(Arc::new(observed)).0,
            components,
            metadata_changes,
            providers: self
                .edges
                .into_iter()
                .map(|(_, provider)| Arc::from(provider))
                .enumerate()
                .collect(),
            order,
            ids,
            state: watch::channel(GraphState::Ready).0,
            cleanup_timeout: self.cleanup_timeout,
            activation_timeout: self.activation_timeout,
            construction_timeout: self.construction_timeout,
            resource_construction_timeout: self.resource_construction_timeout,
            startup_timeout: self.startup_timeout,
            shutdown_timeout: self.shutdown_timeout,
            resource_handles: self.resource_handles,
            resource_constructors: self.resource_constructors,
            pending_resource_cleanup: BTreeMap::new(),
            registry,
            peers: super::ControlPlane::new(64)?,
            rejected_additions: Arc::new(std::sync::Mutex::new(Vec::new())),
            rejected_resources: Vec::new(),
            pending_metadata: BTreeMap::new(),
            pending_exclusive_commands: std::collections::VecDeque::new(),
            protected_components: BTreeSet::new(),
            protected_resources: BTreeSet::new(),
            deferred_activation: im::OrdSet::new(),
            reported_resources: BTreeMap::new(),
            observation_resources: BTreeSet::new(),
            management_protected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            allow_external_component_ids: true,
            retirement: None,
            tasks: Arc::default(),
            edge_switches: Default::default(),
            port_views: Default::default(),
        };
        graph.validate_recovery(true)?;
        Ok(graph)
    }
}

fn topology(reason: impl Into<String>) -> GraphError {
    GraphError::Topology {
        reason: reason.into(),
    }
}

fn validate_unbound_relationship(
    relationship: &DesiredRelationship,
    ids: &BTreeMap<ComponentId, usize>,
    nodes: &[NodeSnapshot],
) -> GraphResult<()> {
    relationship.pipe.capabilities()?;
    if relationship.policy.required_for_binding
        && matches!(relationship.pipe, super::DesiredPipe::External { .. })
    {
        return Err(topology(
            "deferred connections require a reconstructible pipe; declare endpoints before binding an external pipe",
        ));
    }
    let waiting = relationship.policy.required_for_binding && !relationship.policy.orphan_permitted;
    if !waiting
        && (!relationship.policy.orphan_permitted
            || relationship.policy.required_for_binding
            || relationship.policy.required_for_creation
            || relationship.policy.activation != super::ActivationCoupling::Independent
            || relationship.policy.propagate_failure
            || relationship.policy.fence_producer_on_failure)
    {
        return Err(topology(
            "unbound relationship must explicitly wait for binding or permit orphaning",
        ));
    }
    let mut present = false;
    for (endpoint, direction) in [
        (&relationship.definition.from, PortDirection::Output),
        (&relationship.definition.to, PortDirection::Input),
    ] {
        if ids.contains_key(&endpoint.component) {
            if resolve(ids, nodes, endpoint)?.1.direction() != direction {
                return Err(topology(
                    "unbound relationship has an incompatible endpoint role",
                ));
            }
            present = true;
        }
    }
    if !present {
        return Err(topology("unbound relationship has no desired endpoint"));
    }
    Ok(())
}

fn resolve<'a>(
    ids: &BTreeMap<ComponentId, usize>,
    nodes: &'a [NodeSnapshot],
    endpoint: &Endpoint,
) -> GraphResult<(usize, &'a PortDescriptor)> {
    let index = *ids
        .get(&endpoint.component)
        .ok_or_else(|| topology(format!("unknown component {}", endpoint.component)))?;
    let port = nodes[index]
        .descriptor
        .ports()
        .iter()
        .find(|port| port.id() == &endpoint.port)
        .ok_or_else(|| topology(format!("unknown port {endpoint:?}")))?;
    Ok((index, port))
}

/// Cloneable, generation-specific stop/status handle. It never owns data senders.
/// Cancellation is idempotent. Await the run to actually finish cleanup.
#[derive(Clone)]
pub struct GraphControl {
    telemetry: crate::observability::GraphTelemetry,
    startup_timeout: Duration,
    shutdown_timeout: Duration,
    cancel: watch::Sender<bool>,
    state: watch::Receiver<GraphState>,
    commands: controller::CommandSender,
    observed: watch::Receiver<Arc<ObservedGraph>>,
    desired: watch::Receiver<Arc<GraphSnapshot>>,
    inspector: super::GraphInspector,
    peers: Arc<super::ControlPlane>,
    registry: watch::Receiver<Arc<GraphRegistrySnapshot>>,
    rejected_additions: Arc<std::sync::Mutex<Vec<Arc<addition::RejectedAddition>>>>,
    management_protected: Arc<std::sync::atomic::AtomicBool>,
    management_access: bool,
    allow_external_component_ids: bool,
    dependency_refresh:
        Option<Arc<dyn Fn() -> futures::future::BoxFuture<'static, GraphResult<()>> + Send + Sync>>,
    name_editor: Option<
        Arc<
            dyn Fn(
                    ComponentId,
                    ComponentGeneration,
                    ComponentName,
                ) -> futures::future::BoxFuture<'static, GraphResult<()>>
                + Send
                + Sync,
        >,
    >,
}

impl GraphControl {
    pub(super) fn observe_control(
        &self,
        operation: &str,
    ) -> GraphResult<crate::observability::OperationObservation> {
        let owner = crate::observability::ComponentObservations::new(self.telemetry.clone(), 0)
            .map_err(|error| topology(format!("cannot bind control telemetry: {error}")))?;
        let observation = owner
            .begin(
                crate::observability::ObservedOperation::Control,
                &ExecutionContext::current(),
                Default::default(),
            )
            .map_err(|error| topology(format!("cannot observe control operation: {error}")))?;
        observation.record("operation", operation);
        Ok(observation)
    }

    pub(crate) fn with_name_editor(
        mut self,
        edit: impl Fn(
                ComponentId,
                ComponentGeneration,
                ComponentName,
            ) -> futures::future::BoxFuture<'static, GraphResult<()>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.name_editor = Some(Arc::new(edit));
        self
    }

    pub(crate) fn with_dependency_refresh(
        mut self,
        refresh: impl Fn() -> futures::future::BoxFuture<'static, GraphResult<()>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.dependency_refresh = Some(Arc::new(refresh));
        self
    }

    pub(super) async fn refresh_dependencies(&self) -> GraphResult<()> {
        if let Some(refresh) = &self.dependency_refresh {
            refresh().await?;
        }
        Ok(())
    }

    /// The immutable identity-admission policy selected by the graph's owner.
    pub fn allows_external_component_ids(&self) -> bool {
        self.allow_external_component_ids
    }

    pub(crate) fn output_catalogue(&self) -> super::OutputCatalogue {
        super::OutputCatalogue::from_publications(self.registry.clone(), self.state.clone())
    }

    pub(crate) fn protect_configuration(&self) {
        self.management_protected
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn management_control(&self) -> Self {
        let mut control = self.clone();
        control.management_access = true;
        control
    }

    pub(crate) fn require_configuration_write(&self) -> GraphResult<()> {
        if !self.management_access
            && self
                .management_protected
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(topology(
                "managed configuration must be changed through DrasiLib::apply_desired_state",
            ));
        }
        Ok(())
    }

    pub fn inspector(&self) -> super::GraphInspector {
        self.inspector.clone()
    }
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
        if let Err(error) = self.peers.close() {
            log::error!("Could not close component control channels during cancellation: {error}");
        }
    }

    pub fn state(&self) -> GraphState {
        *self.state.borrow()
    }

    pub fn subscribe(&self) -> watch::Receiver<GraphState> {
        self.state.clone()
    }
}

/// Authoritative DAG runtime, usable standalone or owned by [`crate::DrasiLib`].
///
/// `start` deploys and requests automatic startup in a caller-polled run; `run`
/// deploys without automatic activation and keeps its command controller open.
/// No graph worker is spawned. Drive the scope with `.await`, `join!`, or
/// `select!`; merely constructing it does not run components.
/// A failed start does not stop independently activated components or turn its
/// bound outgoing pipes into EOF. The control handle exposes per-item outcomes.
/// Instance leases serialize mutable calls without holding a mutex across await.
///
/// Only natural drain followed by successful stop permits a new run. Boxes and
/// stream high-watermarks are retained; a fresh generation creates fresh pipes.
/// Failed component activation can be explicitly stopped and retried through the
/// controller; no automatic retry or rollback is implied. Dropping a run closes
/// its pipes and requests cancellation. The graph retains actual tasks, instance
/// leases and join handles until `shutdown().await` completes cleanup. A panic
/// quarantines the construction generation even after a successful stop.
/// Components owning external workers must retain and join them in their hooks.
pub struct Graph {
    feedback: Option<Arc<crate::graph::pipe::feedback::Activity>>,
    snapshot: GraphSnapshot,
    // Stable runtime indices survive compact desired snapshots and removals.
    nodes: Vec<NodeSnapshot>,
    edges: BTreeMap<usize, EdgeSnapshot>,
    components: Vec<Arc<controller::InstanceSlot>>,
    providers: BTreeMap<usize, Arc<dyn PipeProvider>>,
    factories: BTreeMap<ImplementationIdentity, Arc<dyn ComponentFactory>>,
    next_generation: u64,
    next_edge: usize,
    next_binding_generation: u64,
    next_resource_generation: u64,
    order: Vec<usize>,
    ids: BTreeMap<ComponentId, usize>,
    observed: watch::Sender<Arc<ObservedGraph>>,
    desired: watch::Sender<Arc<GraphSnapshot>>,
    state: watch::Sender<GraphState>,
    cleanup_timeout: Duration,
    activation_timeout: Duration,
    construction_timeout: Duration,
    resource_construction_timeout: Duration,
    startup_timeout: Duration,
    shutdown_timeout: Duration,
    resource_handles: BTreeMap<ResourceId, ResourceHandle>,
    resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pending_resource_cleanup: BTreeMap<ResourceId, ResourceHandle>,
    registry: watch::Sender<Arc<GraphRegistrySnapshot>>,
    inspector: super::GraphInspector,
    execution_scope: Arc<str>,
    observability: crate::observability::RuntimeObservability,
    peers: Arc<super::ControlPlane>,
    rejected_additions: Arc<std::sync::Mutex<Vec<Arc<addition::RejectedAddition>>>>,
    rejected_resources: Vec<Arc<addition::RejectedResources>>,
    pending_metadata: BTreeMap<(ComponentId, bool), controller::Command>,
    pending_exclusive_commands: std::collections::VecDeque<controller::Command>,
    deferred_activation: im::OrdSet<ComponentId>,
    metadata_changes: registry::MetadataChanges,
    protected_components: BTreeSet<ComponentId>,
    protected_resources: BTreeSet<ResourceId>,
    reported_resources: BTreeMap<ComponentId, BTreeSet<ResourceId>>,
    // Declaration origin is independent of the provider's cleanup ownership or name.
    observation_resources: BTreeSet<ResourceId>,
    management_protected: Arc<std::sync::atomic::AtomicBool>,
    allow_external_component_ids: bool,
    retirement: Option<Arc<retirement::RetirementState>>,
    tasks: Arc<controller::ExecutionTasks>,
    edge_switches: std::sync::Mutex<edge_delivery::Switches>,
    port_views: std::sync::Mutex<BTreeMap<ComponentId, Arc<port_progress::PortView>>>,
}

impl Graph {
    pub(crate) fn set_component_identity_policy(&mut self, allow_external: bool) {
        self.allow_external_component_ids = allow_external;
    }

    pub(crate) fn into_component_batch(self) -> GraphResult<super::ComponentBatch> {
        assert_eq!(
            self.state(),
            GraphState::Ready,
            "component assembly must not be running"
        );
        let definition = self.snapshot.select(super::GraphSelection::All)?;
        let mut bindings = TopologyBindings {
            resources: self.resource_handles,
            resource_constructors: self.resource_constructors,
            factories: FactoryRegistry {
                factories: self.factories,
            },
            ..Default::default()
        };
        for slot in self.components {
            let component = slot.take_unstarted();
            if !matches!(
                component,
                NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
            ) {
                bindings.components.insert(
                    self.snapshot.external_bindings[component.descriptor().id()].clone(),
                    ConstructedComponent(component),
                );
            }
        }
        for (index, provider) in self.providers {
            if let DesiredPipe::External { binding, .. } = &self.edges[&index].pipe {
                bindings.pipes.insert(binding.clone(), Box::new(provider));
            }
        }
        Ok(super::ComponentBatch {
            definition,
            bindings,
        })
    }
}

impl Graph {
    pub(crate) fn set_execution_scope(&mut self, scope: Arc<str>) {
        self.execution_scope = scope;
    }
    pub fn inspector(&self) -> super::GraphInspector {
        self.inspector.clone()
    }

    pub fn telemetry(&self) -> &crate::observability::GraphTelemetry {
        &self.observability.telemetry
    }

    pub fn builder(id: impl Into<Arc<str>>) -> GraphBuilder {
        GraphBuilder {
            feedback_shutdown: false,
            id: id.into(),
            telemetry: crate::observability::TelemetryOptions::default(),
            resolved_telemetry: None,
            logging: None,
            components: Vec::new(),
            edges: Vec::new(),
            streams: Vec::new(),
            requirements: PipeRequirements::default(),
            recovery_requirements: Vec::new(),
            cleanup_timeout: super::DEFAULT_CLEANUP_TIMEOUT,
            activation_timeout: super::DEFAULT_ACTIVATION_TIMEOUT,
            construction_timeout: super::DEFAULT_CONSTRUCTION_TIMEOUT,
            resource_construction_timeout: super::DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT,
            startup_timeout: super::DEFAULT_STARTUP_TIMEOUT,
            shutdown_timeout: super::DEFAULT_SHUTDOWN_TIMEOUT,
            lifecycle_policies: BTreeMap::new(),
            relationship_policies: BTreeMap::new(),
            resources: BTreeMap::new(),
            resource_configurations: BTreeMap::new(),
            resource_dependencies: BTreeMap::new(),
            resource_handles: BTreeMap::new(),
            resource_constructors: BTreeMap::new(),
            input_merge: BTreeMap::new(),
            unbound_relationships: Vec::new(),
            readiness_required: BTreeSet::new(),
        }
    }

    /// Create an empty graph whose controller can accept individual additions.
    /// Use `run()` to keep it open while adding nodes and connecting their ports.
    pub fn empty(id: impl Into<Arc<str>>) -> GraphResult<Self> {
        Self::builder(id).build()
    }

    pub fn snapshot(&self) -> &GraphSnapshot {
        &self.snapshot
    }

    /// Assess the actual constructed participants, including ordinary data
    /// subscriptions. This does not enable recovery or change processing.
    pub fn recovery_report(
        &self,
        requirement: &super::RecoveryRequirement,
    ) -> GraphResult<super::RecoveryPathReport> {
        self.recovery_report_in(&self.snapshot, requirement)
    }

    fn recovery_report_in(
        &self,
        snapshot: &GraphSnapshot,
        requirement: &super::RecoveryRequirement,
    ) -> GraphResult<super::RecoveryPathReport> {
        let participants =
            recovery::participants(&requirement.consumer, snapshot.data_connections());
        let contracts = participants
            .iter()
            .filter_map(|id| self.ids.get(id).map(|index| (id, index)))
            .map(|(id, index)| {
                self.components[*index]
                    .recovery_contract()
                    .map(|contract| (id.clone(), contract))
            })
            .collect::<GraphResult<BTreeMap<_, _>>>()?;
        Ok(recovery::assess(
            snapshot,
            &self.resource_handles,
            &contracts,
            requirement,
        ))
    }

    fn validate_recovery(&self, allow_unconstructed: bool) -> GraphResult<()> {
        for component in self.ids.keys() {
            self.validate_input_progress(component)?;
        }
        for requirement in &self.snapshot.recovery_requirements {
            if requirement.guarantees.is_empty() || !self.ids.contains_key(&requirement.consumer) {
                return Err(topology(
                    "recovery assertion requires a known consumer and at least one guarantee",
                ));
            }
            let report = self.recovery_report(requirement)?;
            let mut pending = false;
            if allow_unconstructed {
                for id in &report.participants {
                    if let Some(index) = self.ids.get(id) {
                        pending |= !self.components[*index].is_constructed()?;
                    }
                }
            }
            if pending {
                continue;
            }
            report.validate()?;
        }
        Ok(())
    }

    fn validate_recovery_activation(
        &self,
        component: &ComponentId,
    ) -> GraphResult<Option<super::RecoveryRequirement>> {
        self.validate_input_progress(component)?;
        let mut selected = None;
        for requirement in &self.snapshot.recovery_requirements {
            if !recovery::participants(&requirement.consumer, self.snapshot.data_connections())
                .contains(component)
            {
                continue;
            }
            self.recovery_report(requirement)?.validate()?;
            selected = Some(requirement.clone());
        }
        Ok(selected)
    }

    fn validate_input_progress(&self, component: &ComponentId) -> GraphResult<()> {
        let index = self.ids[component];
        let slot = &self.components[index];
        if slot.has_volatile_input_progress() {
            input_progress::validate(
                &slot.recovery_contract()?,
                &self.nodes[index],
                &self.snapshot.id,
            )
            .map_err(|source| {
                component_error(&self.nodes[index], "validate input progress", source)
            })?;
        }
        Ok(())
    }

    pub fn configuration_snapshot(&self) -> GraphResult<GraphConfigurationSnapshot> {
        self.registry.borrow().configuration_snapshot()
    }

    pub fn state(&self) -> GraphState {
        *self.state.borrow()
    }

    pub fn observed(&self) -> Arc<ObservedGraph> {
        self.observed.borrow().clone()
    }

    /// Exclusive borrowing prevents duplicate concurrent starts at compile time.
    /// Terminal states also reject starts at runtime without altering resources.
    /// Finite, successful work completes naturally. Component failures remain in
    /// observations with live inspection/control, even if no runnable work remains;
    /// use the control handle to repair, stop, or explicitly cancel the scope.
    /// Successful completion stops components but retains their initialized
    /// objects for another run with fresh pipes. Call `dispose()` after the last run.
    ///
    /// ```compile_fail
    /// # use drasi_lib::graph::Graph;
    /// fn duplicate(graph: &mut Graph) {
    ///     let first = graph.start().unwrap();
    ///     let second = graph.start(); // cannot borrow graph twice
    ///     drop(first);
    /// }
    /// ```
    pub fn start(&mut self) -> GraphResult<GraphRun<'_>> {
        self.open_run(true)
    }

    /// Drive deployment and live commands without automatically starting components.
    /// The controller remains available until explicitly cancelled.
    pub fn run(&mut self) -> GraphResult<GraphRun<'_>> {
        self.open_run(false)
    }

    /// Publishes the current desired snapshot and keeps the component-name
    /// telemetry in step with it (every add, removal and rename publishes).
    pub(super) fn publish_desired(&mut self) {
        self.desired.send_replace(Arc::new(self.snapshot.clone()));
        self.sync_component_names();
    }

    fn sync_component_names(&self) {
        self.observability
            .telemetry
            .sync_component_names(self.snapshot.nodes.iter().map(|node| {
                (
                    node.descriptor.id().clone(),
                    node.role,
                    drasi_contracts::ComponentSemanticKind::for_component(
                        node.role,
                        &node.descriptor,
                    ),
                    node.name.to_string(),
                )
            }));
    }

    fn open_run(&mut self, auto_start: bool) -> GraphResult<GraphRun<'_>> {
        let state = self.state();
        if !matches!(state, GraphState::Ready | GraphState::Completed) {
            return Err(GraphError::InvalidState { state });
        }
        self.state = watch::channel(GraphState::Starting).0;
        let mut observed = (*self.observed()).clone();
        observed.run_epoch = observed
            .run_epoch
            .checked_add(1)
            .ok_or_else(|| topology("graph run epoch exhausted"))?;
        observed.startup = None;
        observed.deployment = None;
        self.observed = watch::channel(Arc::new(observed)).0;
        self.inspector
            .publish(self.desired.borrow().clone(), self.observed());
        self.desired = watch::channel(Arc::new(self.snapshot.clone())).0;
        self.sync_component_names();
        registry::publish(self);
        self.peers = if self.observability.telemetry.policy().metrics_enabled() {
            let telemetry = self.observability.telemetry.clone();
            let observed = self.observed.subscribe();
            super::ControlPlane::with_readiness_observer(
                64,
                Some(Arc::new(move |plane| {
                    telemetry.publish_components(&observed.borrow(), Some(plane));
                })),
            )?
        } else {
            super::ControlPlane::new(64)?
        };
        let (cancel, cancellation) = watch::channel(false);
        let (commands, receiver) = controller::command_channel();
        let control = GraphControl {
            telemetry: self.observability.telemetry.clone(),
            startup_timeout: self.startup_timeout,
            shutdown_timeout: self.shutdown_timeout,
            cancel,
            state: self.state.subscribe(),
            commands,
            observed: self.observed.subscribe(),
            desired: self.desired.subscribe(),
            inspector: self.inspector.clone(),
            peers: self.peers.clone(),
            registry: self.registry.subscribe(),
            rejected_additions: self.rejected_additions.clone(),
            management_protected: self.management_protected.clone(),
            management_access: false,
            allow_external_component_ids: self.allow_external_component_ids,
            dependency_refresh: None,
            name_editor: None,
        };
        let state = self.state.clone();
        let observed = self.observed.clone();
        let inspector = self.inspector.clone();
        let registry = self.registry.clone();
        let tasks = self.tasks.clone();
        Ok(GraphRun {
            future: Some(self.execute(cancellation, receiver, auto_start).boxed()),
            control,
            state,
            finished: false,
            observed,
            inspector,
            registry,
            tasks,
        })
    }

    /// Await remaining async stop hooks after a dropped run/failed cleanup.
    /// This does not roll back state or make the graph restartable. Repeated
    /// calls after successful cleanup do not call stop twice. Retrying a failed
    /// stop explicitly asks the implementor to finish its incomplete cleanup.
    pub async fn shutdown(&mut self) -> GraphResult<()> {
        let deadline = super::OperationDeadline::new(
            self.snapshot.id.clone(),
            "shutdown",
            self.shutdown_timeout,
        )?;
        self.shutdown_until(&deadline).await
    }

    async fn shutdown_until(&mut self, deadline: &super::OperationDeadline) -> GraphResult<()> {
        if !controller::needs_cleanup(self)? {
            if self.state() == GraphState::CleanupRequired {
                self.state.send_replace(GraphState::Cancelled);
            }

            return Ok(());
        }
        self.state.send_replace(GraphState::CleanupRequired);
        let errors = deadline
            .wait(
                "stopping graph components",
                true,
                controller::cleanup(self, true),
            )
            .await?;
        if errors.is_empty() {
            self.state.send_replace(GraphState::Cancelled);
            Ok(())
        } else {
            Err(GraphError::Cleanup {
                primary: None,
                errors,
            })
        }
    }

    /// Release graph-owned external resources after scoped component cleanup.
    /// Borrowed resources are never shut down. Failed cleanup remains registered.
    pub async fn dispose(&mut self) -> GraphResult<()> {
        let deadline = super::OperationDeadline::new(
            self.snapshot.id.clone(),
            "dispose",
            self.shutdown_timeout,
        )?;
        self.shutdown_until(&deadline).await?;
        // The graph's components no longer exist once it is disposed.
        self.observability
            .telemetry
            .sync_component_names(std::iter::empty());
        self.state.send_replace(GraphState::CleanupRequired);
        let rejected = self
            .rejected_additions
            .lock_checked("rejected addition cleanup registry")?
            .clone();
        let mut errors = Vec::new();
        for addition in rejected {
            let result = deadline
                .wait(
                    "releasing rejected additions",
                    true,
                    addition.dispose(&self.resource_handles, self.cleanup_timeout),
                )
                .await
                .and_then(|result| result);
            if let Err(error) = result {
                let expired = matches!(error, GraphError::LifecycleTimeout(_));
                errors.push(error);
                if expired {
                    return Err(GraphError::Cleanup {
                        primary: None,
                        errors,
                    });
                }
            }
        }
        for resources in &self.rejected_resources {
            let result = deadline
                .wait(
                    "releasing rejected resources",
                    true,
                    resources.dispose(&self.resource_handles, self.cleanup_timeout),
                )
                .await
                .and_then(|result| result);
            if let Err(error) = result {
                let expired = matches!(error, GraphError::LifecycleTimeout(_));
                errors.push(error);
                if expired {
                    return Err(GraphError::Cleanup {
                        primary: None,
                        errors,
                    });
                }
            }
        }
        self.rejected_resources
            .retain(|resources| !resources.complete());
        self.rejected_additions
            .lock_checked("rejected addition cleanup registry")?
            .retain(|addition| !addition.complete());
        if !errors.is_empty() {
            return Err(GraphError::Cleanup {
                primary: None,
                errors,
            });
        }
        deadline
            .wait(
                "releasing graph resources",
                true,
                controller::dispose_resources(self),
            )
            .await??;
        self.state.send_replace(GraphState::Cancelled);
        Ok(())
    }

    async fn execute(
        &mut self,
        mut cancel: watch::Receiver<bool>,
        commands: controller::CommandReceiver,
        auto_start: bool,
    ) -> GraphResult<()> {
        let result = controller::run(self, &mut cancel, commands, auto_start).await;
        self.state.send_replace(GraphState::Stopping);
        let deadline = super::OperationDeadline::new(
            self.snapshot.id.clone(),
            "run cleanup",
            self.shutdown_timeout,
        )?;
        let mut errors = match deadline
            .wait(
                "stopping graph components",
                true,
                controller::cleanup(self, result.is_err()),
            )
            .await
        {
            Ok(errors) => errors,
            Err(error) => vec![error],
        };
        if let Err(error) = self.peers.close() {
            errors.push(GraphError::Control(error));
        }
        if !errors.is_empty() {
            self.state.send_replace(GraphState::CleanupRequired);
            return Err(GraphError::Cleanup {
                primary: result.err().map(Box::new),
                errors,
            });
        }
        self.state.send_replace(match &result {
            Ok(()) => GraphState::Completed,
            Err(GraphError::Cancelled) => GraphState::Cancelled,
            Err(_) => GraphState::Failed,
        });
        result
    }
}

/// Caller-polled controller for graph-owned component tasks. Drop requests
/// cancellation, but does not join tasks or claim that async stop hooks ran.
/// See `Graph::shutdown`.
#[must_use = "a computation run must be polled; await it to drive and clean up the graph"]
pub struct GraphRun<'a> {
    future: Option<BoxFuture<'a, GraphResult<()>>>,
    control: GraphControl,
    state: watch::Sender<GraphState>,
    finished: bool,
    observed: watch::Sender<Arc<ObservedGraph>>,
    inspector: super::GraphInspector,
    registry: watch::Sender<Arc<GraphRegistrySnapshot>>,
    tasks: Arc<controller::ExecutionTasks>,
}

impl GraphRun<'_> {
    pub fn control(&self) -> GraphControl {
        self.control.clone()
    }
}

impl Future for GraphRun<'_> {
    type Output = GraphResult<()>;

    // INVARIANT: active graph run
    #[allow(clippy::expect_used)]
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.future
                .as_mut()
                .expect("active graph run")
                .as_mut()
                .poll(cx)
        }));
        let result = match result {
            Ok(result) => result,
            Err(payload) => {
                self.control.cancel();
                self.tasks.cancel();
                let abandoned = self.future.take();
                let dropped =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(abandoned)));
                self.state.send_replace(GraphState::CleanupRequired);
                controller::mark_cleanup_required(&self.observed);
                self.control
                    .telemetry
                    .publish_components(&self.observed.borrow(), None);
                self.inspector.publish(
                    self.control.desired_snapshot(),
                    self.observed.borrow().clone(),
                );
                registry::publish_observed(&self.registry, self.observed.borrow().clone());
                let error = GraphError::Driver {
                    graph: self.control.desired_snapshot().id.clone(),
                    run_epoch: self.observed.borrow().run_epoch,
                    source: super::ComponentPanic::new(anyhow::anyhow!(
                        "{}",
                        execution::panic_message(payload)
                    ))
                    .into(),
                };
                Poll::Ready(Err(match dropped {
                    Ok(()) => error,
                    Err(payload) => GraphError::Cleanup {
                        primary: Some(Box::new(error)),
                        errors: vec![GraphError::Driver {
                            graph: self.control.desired_snapshot().id.clone(),
                            run_epoch: self.observed.borrow().run_epoch,
                            source: super::ComponentPanic::new(anyhow::anyhow!(
                                "driver future destruction: {}",
                                execution::panic_message(payload)
                            ))
                            .into(),
                        }],
                    },
                }))
            }
        };
        if result.is_ready() {
            self.finished = true;
        }
        result
    }
}

impl Drop for GraphRun<'_> {
    // INVARIANT: observed component
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        if !self.finished {
            self.control.cancel();
            self.tasks.cancel();
            let abandoned = self.future.take();
            if let Err(payload) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(abandoned)))
            {
                let cause = Arc::new(GraphError::Driver {
                    graph: self.control.desired_snapshot().id.clone(),
                    run_epoch: self.observed.borrow().run_epoch,
                    source: super::ComponentPanic::new(anyhow::anyhow!(
                        "driver future destruction: {}",
                        execution::panic_message(payload)
                    ))
                    .into(),
                });
                self.observed.send_modify(|observed| {
                    let observed = Arc::make_mut(observed);
                    for id in observed.components.keys().cloned().collect::<Vec<_>>() {
                        let node = observed
                            .components
                            .get_mut(&id)
                            .expect("observed component");
                        if node.failure.is_none() {
                            node.failure = Some(super::ComponentFailure {
                                phase: super::FailurePhase::Control,
                                disposition: super::FailureDisposition::Terminal,
                                cause: cause.clone(),
                                timestamp: chrono::Utc::now(),
                            });
                        }
                    }
                });
            }
            self.state.send_replace(GraphState::CleanupRequired);
            controller::mark_cleanup_required(&self.observed);
            self.control
                .telemetry
                .publish_components(&self.observed.borrow(), None);
            self.inspector.publish(
                self.control.desired_snapshot(),
                self.observed.borrow().clone(),
            );
            registry::publish_observed(&self.registry, self.observed.borrow().clone());
        }
    }
}

struct PipeGuard(BTreeMap<usize, Arc<dyn PipeControl>>);

impl Drop for PipeGuard {
    fn drop(&mut self) {
        for control in self.0.values() {
            control.cancel();
        }
    }
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|value| *value).await;
}

/// Resolves once a terminal stop releases the sends of this quiescing node.
async fn sends_released(
    quiesce: &mut watch::Receiver<bool>,
    released: &std::sync::atomic::AtomicBool,
) {
    if quiesce
        .wait_for(|value| *value && released.load(Ordering::Acquire))
        .await
        .is_err()
    {
        std::future::pending::<()>().await;
    }
}

struct Incoming {
    edge: usize,
    queue_id: Arc<str>,
    producer: super::ProducerBoundary,
    port: PortId,
    receiver: Box<dyn EnvelopeReceiver>,
    acknowledgement_required: bool,
    pending: Option<PendingInput>,
    exhausted: bool,
    progress: Arc<FlowProgress>,
    delivery: Option<Arc<edge_delivery::EdgeDelivery>>,
}

struct Outgoing {
    edge: usize,
    port: PortId,
    sender: Arc<dyn EnvelopeSender>,
    progress: Arc<FlowProgress>,
    multicast: Option<ResourceId>,
    admission_channel: Option<Arc<super::QosChannel>>,
    destination: Option<Arc<super::OutputDestination>>,
    queue_id: Arc<str>,
    /// Switch and repeat filter of a volatile edge; durable pipes have none.
    delivery: Option<Arc<edge_delivery::EdgeDelivery>>,
    /// A durable edge's member of its producer's port view.
    journal: Option<Arc<port_progress::JournalMember>>,
}

fn output_destination(
    edge: &EdgeDefinition,
    pipe: &DesiredPipe,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> anyhow::Result<Option<Arc<super::OutputDestination>>> {
    let DesiredPipe::Qos(config) = pipe else {
        return Ok(None);
    };
    let channel = resources
        .get(&config.resource)
        .ok_or_else(|| anyhow::anyhow!("output channel resource is missing"))?
        .get::<super::QosChannel>()?;
    let Some(journal) = channel.output_journal_identity() else {
        return Ok(None);
    };
    Ok(Some(Arc::new(super::OutputDestination {
        output: edge.from.port.clone(),
        consumer: edge.to.component.clone(),
        input: edge.to.port.clone(),
        journal,
        subscriber: config.subscriber.clone(),
    })))
}

fn validate_output_bindings(
    state: &crate::graph::output::bindings::OutputBindingState,
    node: &NodeSnapshot,
    edges: &[EdgeSnapshot],
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    if edges.iter().any(|edge| {
        &edge.definition.from.component == node.descriptor.id()
            && matches!(&edge.pipe, DesiredPipe::Qos(config) if !resources.contains_key(&config.resource))
    }) {
        return state.validate_unresolved()
            .map_err(|error| component_error(node, "validate unresolved output destinations", error.into()));
    }
    let bindings = output_bindings(node, edges, resources)?;
    state
        .validate(&bindings)
        .map_err(|error| component_error(node, "validate output destinations", error.into()))
}

fn output_bindings(
    node: &NodeSnapshot,
    edges: &[EdgeSnapshot],
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<super::OutputBindings> {
    let result = (|| {
        let destinations = edges
            .iter()
            .filter(|edge| &edge.definition.from.component == node.descriptor.id())
            .filter_map(|edge| {
                output_destination(&edge.definition, &edge.pipe, resources).transpose()
            })
            .take(crate::graph::output::bindings::MAX_DESTINATIONS + 1)
            .map(|destination| destination.map(|destination| (*destination).clone()))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut bindings = super::OutputBindings::try_new(destinations)?;
        for edge in edges
            .iter()
            .filter(|edge| &edge.definition.from.component == node.descriptor.id())
        {
            if let DesiredPipe::Qos(config) = &edge.pipe {
                let channel = resources
                    .get(&config.resource)
                    .ok_or_else(|| anyhow::anyhow!("output channel resource is missing"))?
                    .get::<super::QosChannel>()?;
                bindings.attach_shared(&edge.definition.from.port, &channel)?;
            }
        }
        Ok(bindings)
    })();
    result.map_err(|error| component_error(node, "validate output destinations", error))
}

/// Supply an opted-in component with the graph's declared incoming bindings.
async fn bind_inputs(
    component: &mut NodeObject,
    node: &NodeSnapshot,
    snapshot: &GraphSnapshot,
) -> GraphResult<()> {
    if !component.binds_inputs() {
        return Ok(());
    }
    let bindings = specification::snapshot_input_bindings(snapshot, node.descriptor.id()).map_err(
        |endpoint| {
            component_error(
                node,
                "bind inputs",
                anyhow::anyhow!(
                    "input '{}:{}' has no declared output stream",
                    endpoint.component,
                    endpoint.port
                ),
            )
        },
    )?;
    component
        .bind_inputs(&bindings)
        .await
        .map_err(|error| component_error(node, "bind inputs", error))
}

async fn bind_output_destinations(
    component: &mut NodeObject,
    node: &NodeSnapshot,
    outputs: &[Outgoing],
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    if component.recovery_contract().output_bindings.is_none() {
        if outputs.iter().any(|output| {
            output
                .admission_channel
                .as_ref()
                .is_some_and(|channel| channel.is_shared())
        }) {
            return Err(topology(
                "shared QoS output requires a producer with transactional destination tracking",
            ));
        }
        return Ok(());
    }
    let bindings = bound_output_destinations(node, outputs, snapshot, resources)?;
    match component {
        NodeObject::Transformer(transformer) => transformer
            .bind_output_destinations(&bindings)
            .await
            .map_err(|error| component_error(node, "bind output destinations", error)),
        _ => Err(topology(
            "output destination tracking requires a transformer",
        )),
    }
}

fn bound_output_destinations(
    node: &NodeSnapshot,
    outputs: &[Outgoing],
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<super::OutputBindings> {
    let mut bindings = super::OutputBindings::try_new(
        outputs
            .iter()
            .filter_map(|output| output.destination.as_deref().cloned()),
    )
    .map_err(|error| component_error(node, "bind output destinations", error.into()))?;
    for output in outputs {
        if let Some(channel) = &output.admission_channel {
            bindings
                .attach_shared(&output.port, channel)
                .map_err(|error| component_error(node, "bind shared output", error.into()))?;
        }
    }
    if bindings != output_bindings(node, &snapshot.edges, resources)? {
        return Err(component_error(
            node,
            "bind output destinations",
            super::OutputBindingError::Invalid("a required output destination is not bound".into())
                .into(),
        ));
    }
    Ok(bindings)
}

fn admission_channel(
    provider: &dyn PipeProvider,
    resources: &BTreeMap<ResourceId, super::ResourceHandle>,
) -> GraphResult<Option<Arc<super::QosChannel>>> {
    let Some(DesiredPipe::Qos(config)) = provider.specification() else {
        return Ok(None);
    };
    let resource = resources
        .get(&config.resource)
        .ok_or_else(|| topology("QoS admission resource is missing"))?;
    resource
        .get::<super::QosChannel>()
        .map(Some)
        .map_err(|source| GraphError::ResourceCreation {
            resource: config.resource,
            source: source.into(),
        })
}

#[derive(Default)]
struct FlowProgress {
    in_flight: AtomicUsize,
    notify: tokio::sync::Notify,
}

impl FlowProgress {
    async fn drained(&self, edge: usize, control: &dyn PipeControl) -> GraphResult<()> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.in_flight.load(Ordering::Acquire) == 0
                && control
                    .is_idle()
                    .await
                    .map_err(|source| GraphError::Pipe { edge, source })?
            {
                return Ok(());
            }
            notified.await;
        }
    }
}

struct DeliveryWork {
    progress: Arc<FlowProgress>,
    _activity: Option<crate::graph::pipe::feedback::Work>,
}

impl DeliveryWork {
    fn new(progress: Arc<FlowProgress>) -> GraphResult<Self> {
        progress
            .in_flight
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| topology("in-flight delivery counter exhausted"))?;
        progress.notify.notify_one();
        Ok(Self {
            progress,
            _activity: None,
        })
    }
}

impl Drop for DeliveryWork {
    fn drop(&mut self) {
        self.progress.in_flight.fetch_sub(1, Ordering::AcqRel);
        self.progress.notify.notify_one();
    }
}

struct PendingInput {
    delivery: Delivery,
    work: DeliveryWork,
}

async fn receive(input: &mut Incoming) -> (&mut Incoming, std::result::Result<(), PipeError>) {
    let activity = crate::graph::pipe::feedback::Activity::current();
    let result = if input.pending.is_some() || input.exhausted {
        Ok(())
    } else {
        let (received, work) = if let Some(activity) = &activity {
            let (received, work) =
                Box::pin(activity.poll_work(false, input.receiver.receive())).await;
            (received, Some(work))
        } else {
            (input.receiver.receive().await, None)
        };
        match received {
            Ok(delivery) => {
                input.exhausted = delivery.is_none();
                let delivery = match (delivery, &input.delivery) {
                    (Some(delivery), Some(edge)) => match edge.receive(delivery) {
                        Ok(delivery) => Some(delivery),
                        Err(error) => return (input, Err(PipeError::Backend(error))),
                    },
                    (delivery, _) => delivery,
                };
                if let Some(delivery) = delivery {
                    match DeliveryWork::new(input.progress.clone()) {
                        Ok(mut delivery_work) => {
                            delivery_work._activity = work;
                            input.pending = Some(PendingInput {
                                delivery,
                                work: delivery_work,
                            });
                        }
                        Err(error) => return (input, Err(PipeError::Backend(error.into()))),
                    }
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    };
    (input, result)
}

fn component_error(
    node: &NodeSnapshot,
    operation: &'static str,
    source: anyhow::Error,
) -> GraphError {
    GraphError::Component {
        component: node.descriptor.id().clone(),
        operation,
        source,
    }
}

fn emission_error(node: &NodeSnapshot, reason: impl Into<String>) -> GraphError {
    GraphError::Emission {
        component: node.descriptor.id().clone(),
        reason: reason.into(),
    }
}

fn check_descriptor(component: &NodeObject, node: &NodeSnapshot) -> GraphResult<()> {
    if component.descriptor() != &node.descriptor || component.completion() != node.completion {
        return Err(emission_error(
            node,
            "descriptor or reaction completion changed",
        ));
    }
    if let Err(error) = component.output_readers().validate(&node.descriptor) {
        return Err(emission_error(node, error.to_string()));
    }
    Ok(())
}

/// A source's `source_progress` binding is its own port view, which the
/// graph keeps from its subscribers; a source with admission keeps its
/// progress in the admission journal instead.
fn validate_source_progress(component: &NodeObject, graph_id: &str) -> GraphResult<()> {
    let NodeObject::Source(source) = component else {
        return Ok(());
    };
    let Some(progress) = source.recovery_progress() else {
        return Ok(());
    };
    if source.admission().is_some() {
        return Err(topology(
            "source admission cannot also own a separate replay boundary",
        ));
    }
    if progress.graph_id() != graph_id
        || !progress.is_port_view()
        || progress.component_id() != source.descriptor().id()
    {
        return Err(topology(
            "source progress must be the source's own port view in this graph",
        ));
    }
    Ok(())
}

/// Erase a source's admission journal when the graph owns its channel
/// resource (it holds the resource's cleanup). Borrowed journals are kept.
async fn erase_owned_admission(
    component: &NodeObject,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<(), super::PipeError> {
    let NodeObject::Source(source) = component else {
        return Ok(());
    };
    let Some(admission) = source.admission() else {
        return Ok(());
    };
    if resources.values().any(|handle| {
        handle.has_cleanup()
            && handle
                .get::<super::QosChannel>()
                .is_ok_and(|channel| Arc::ptr_eq(&channel, admission.channel()))
    }) {
        admission.erase_journal().await?;
    }
    Ok(())
}

fn validate_admission(
    admission: &super::SourceAdmission,
    node: &NodeSnapshot,
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
    scope: Option<&str>,
) -> GraphResult<()> {
    if admission.component_id() != node.descriptor.id()
        || admission.identity().graph_id() != snapshot.id.as_ref()
        || scope.is_some_and(|scope| scope != admission.identity().construction_scope())
        || node.descriptor.ports().iter().any(|port| {
            port.direction() == PortDirection::Output
                && port.kind() == PortKind::Data
                && port.id() != admission.port()
        })
        || snapshot
            .subscriptions
            .iter()
            .any(|(from, _)| from == node.descriptor.id())
        || snapshot
            .unbound_relationships
            .iter()
            .any(|edge| &edge.definition.from.component == node.descriptor.id())
    {
        return Err(emission_error(
            node,
            "source admission identity or publication boundary mismatch",
        ));
    }
    let mut outputs = snapshot
        .edges
        .iter()
        .filter(|edge| {
            &edge.definition.from.component == node.descriptor.id()
                && node
                    .descriptor
                    .ports()
                    .iter()
                    .find(|port| port.id() == &edge.definition.from.port)
                    .is_none_or(|port| port.kind() == PortKind::Data)
        })
        .peekable();
    if outputs.peek().is_none() {
        // Admission still uses its real journal. With no subscriber there is
        // no destination channel to match and no new delivery obligation.
        return if node
            .output_streams
            .get(admission.port())
            .is_none_or(|stream| stream == admission.identity().stream())
        {
            Ok(())
        } else {
            Err(emission_error(
                node,
                "source admission stream differs from its declared output",
            ))
        };
    }
    if node.output_streams.get(admission.port()) != Some(admission.identity().stream())
        || outputs.any(|edge| {
            let DesiredPipe::Qos(config) = &edge.pipe else {
                return true;
            };
            edge.definition.from.port != *admission.port()
                || config.gap_policy != super::ReplayGapPolicy::Strict
                || !admission.channel().matches_definition(config)
                || !resources
                    .get(&config.resource)
                    .and_then(|handle| handle.get::<super::QosChannel>().ok())
                    .is_some_and(|channel| Arc::ptr_eq(&channel, admission.channel()))
        })
    {
        return Err(emission_error(
            node,
            "source admission requires its actual outgoing QoS channel on every branch",
        ));
    }
    Ok(())
}

fn event_time_selection(
    times: impl Iterator<Item = Option<chrono::DateTime<chrono::Utc>>>,
) -> usize {
    times
        .enumerate()
        .take_while(|(_, time)| time.is_some())
        .min_by_key(|(index, time)| (*time, *index))
        .map(|(index, _)| index)
        .unwrap_or(0)
}

struct SourceRouting<'a> {
    graph_id: &'a str,
    /// The producer's ordering rule for its own output positions.
    positions: Option<&'a Arc<super::InputPositionPolicy>>,
    /// The producer's own port view, when it binds one.
    view: Option<&'a port_progress::PortView>,
}

// Bound synchronous work per poll without adding periodic yields to nodes that
// already suspended for I/O. Nodes share their controller's Tokio task budget.
#[derive(Default)]
struct NodeWorkBudget(std::sync::atomic::AtomicU8);

impl NodeWorkBudget {
    fn checkpoint(&self) -> Option<impl Future<Output = ()>> {
        let work = self.0.load(Ordering::Relaxed) + 1;
        if work < 64 {
            self.0.store(work, Ordering::Relaxed);
            return None;
        }
        self.0.store(0, Ordering::Relaxed);
        let mut yielded = false;
        Some(futures::future::poll_fn(move |cx| {
            if yielded {
                Poll::Ready(())
            } else {
                yielded = true;
                // Requeue this node, not the whole controller's Tokio task.
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }))
    }

    async fn run<T>(&self, work: impl Future<Output = T>) -> T {
        futures::pin_mut!(work);
        futures::future::poll_fn(|cx| {
            let result = work.as_mut().poll(cx);
            if result.is_pending() {
                self.0.store(0, Ordering::Relaxed);
            }
            result
        })
        .await
    }
}

async fn run_admitted_source(
    component: &NodeObject,
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    outputs: &[Outgoing],
    quiesce: &mut watch::Receiver<bool>,
    budget: &NodeWorkBudget,
    admission: Arc<super::SourceAdmission>,
) -> GraphResult<()> {
    if admission.component_id() != node.descriptor.id()
        || node
            .output_streams
            .get(admission.port())
            .is_some_and(|stream| stream != &admission.channel().definition().stream)
        || outputs.iter().any(|output| {
            output.port != *admission.port()
                || !output
                    .admission_channel
                    .as_ref()
                    .is_some_and(|channel| Arc::ptr_eq(channel, admission.channel()))
        })
    {
        return Err(emission_error(
            node,
            "source admission requires its actual outgoing QoS channel on every branch",
        ));
    }
    let mut lease = admission
        .bind()
        .map_err(|error| component_error(node, "bind admission", error.into()))?;
    loop {
        if let Some(yield_node) = budget.checkpoint() {
            yield_node.await;
        }
        check_descriptor(component, node)?;
        let mut pending = sequences.clone();
        let accepted = lease
            .process(
                quiesce,
                outputs.first().map(|output| output.queue_id.as_ref()),
                |envelope| {
                    validate_emissions(
                        node,
                        &mut pending,
                        &[OutputEnvelope {
                            execution_context: Default::default(),
                            port: admission.port().clone(),
                            envelope: envelope.clone(),
                        }],
                    )
                    .map_err(Into::into)
                },
            )
            .await
            .map_err(|error| component_error(node, "admit", error.into()))?;
        let Some(accepted) = accepted else {
            return Ok(());
        };
        if accepted {
            *sequences = pending;
        }
    }
}

// INVARIANT: a chosen input holds a pending delivery, only queries and
// transformers receive input, and a source run emits at least one output.
#[allow(clippy::expect_used, clippy::unreachable)]
#[allow(clippy::too_many_arguments)]
async fn run_node(
    component: &mut NodeObject,
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    inputs: &mut [Incoming],
    outputs: &[Outgoing],
    quiesce: &mut watch::Receiver<bool>,
    routing: SourceRouting<'_>,
    budget: &NodeWorkBudget,
    reaction_batch: &mut Option<Box<reaction_batching::ReactionBatchState>>,
    input_progress: &mut Option<Box<input_progress::InputProgress>>,
    delivery: &reaction_delivery::ReactionDeliveryStatus,
    mut startup_work: Option<crate::graph::pipe::feedback::Work>,
    released_sends: &std::sync::atomic::AtomicBool,
) -> GraphResult<()> {
    let execution_scope =
        crate::observability::ExecutionScope::capture().with_context(ExecutionContext::default());
    validate_source_progress(component, routing.graph_id)?;
    if matches!(component, NodeObject::Reaction(_)) {
        // Every reaction retains its unacknowledged inputs on the instance lease,
        // so a failed delivery is retried in place across pause and resume.
        drop(startup_work.take());
        return Box::pin(reaction_batching::run(
            component,
            node,
            inputs,
            quiesce,
            budget,
            reaction_batch,
            input_progress,
            delivery,
        ))
        .await;
    }
    if matches!(component, NodeObject::BootstrapProvider(_)) {
        drop(startup_work.take());
        cancelled(quiesce).await;
        return Ok(());
    }
    if let NodeObject::Service(service) = component {
        tokio::select! {
            biased;
            _ = cancelled(quiesce) => {}
            result = observe(node, crate::observability::ObservedOperation::Run, execution_scope.context(), Default::default())?.run(service.run()) => return result.map_err(|error| component_error(node, "run service", error)),
        }
        return Ok(());
    }
    let wakeup = match &*component {
        NodeObject::Transformer(transformer) => transformer.wakeup_source(),
        _ => None,
    };
    if inputs.is_empty() && !matches!(component, NodeObject::Source(_)) && wakeup.is_none() {
        drop(startup_work.take());
        cancelled(quiesce).await;
        return Ok(());
    }
    let mut receivers: FuturesUnordered<_> = inputs
        .iter_mut()
        .filter(|input| !input.exhausted)
        .map(receive)
        .collect();
    let mut ready: Vec<&mut Incoming> = Vec::new();
    if let NodeObject::Source(source) = component {
        if let Some(admission) = source.admission() {
            drop(startup_work.take());
            // Keep the opt-in journal future out of every fast node's state.
            return Box::pin(run_admitted_source(
                component, node, sequences, outputs, quiesce, budget, admission,
            ))
            .await;
        }
    }
    let activity = crate::graph::pipe::feedback::Activity::current();
    'processing: loop {
        if let Some(yield_node) = budget.checkpoint() {
            yield_node.await;
        }
        if *quiesce.borrow() {
            return Ok(());
        }
        let mut acknowledgement = None;
        let mut consumed = None;
        let mut handled_input = None;
        let mut scheduled_work = startup_work.take();
        let mut processing_scope = execution_scope.clone();
        let mut emissions = match component {
            NodeObject::Source(source) => {
                match tokio::select! {
                    biased;
                    _ = cancelled(quiesce) => return Ok(()),
                    result = observe(node, crate::observability::ObservedOperation::Next, execution_scope.context(), Default::default())?.run(source.next()) => result.map_err(|source| component_error(node, "next", source))?,
                } {
                    Some(output) => vec![output],
                    None => {
                        check_descriptor(component, node)?;
                        return Ok(());
                    }
                }
            }
            _ => 'input_work: {
                if let NodeObject::Transformer(transformer) = component {
                    if transformer.has_pending_emissions() {
                        if scheduled_work.is_none() {
                            scheduled_work =
                                activity.as_ref().and_then(|activity| activity.enter(false));
                            if activity.is_some() && scheduled_work.is_none() {
                                cancelled(quiesce).await;
                                return Ok(());
                            }
                        }
                        break 'input_work process_transformer(
                            transformer.as_mut(),
                            node,
                            &mut processing_scope,
                            TransformerCall::Continue,
                        )
                        .await?;
                    }
                }
                drop(scheduled_work.take());
                if ready.is_empty() {
                    let wait = async {
                        let wakeup = wakeup.as_ref().context("wakeup branch")?;
                        if let Some(activity) = &activity {
                            let (result, work) =
                                Box::pin(activity.poll_work(true, wakeup.wait())).await;
                            result.map(|()| Some(work))
                        } else {
                            wakeup.wait().await.map(|()| None)
                        }
                    };
                    let (scheduled, incoming) = tokio::select! {
                        biased;
                        _ = cancelled(quiesce) => return Ok(()),
                        result = async {
                        if let Some(wakeup) = &wakeup {
                        if receivers.is_empty() {
                            if !wakeup
                                .has_pending()
                                .await
                                .map_err(|source| component_error(node, "scheduled work", source))?
                            {
                                return Ok::<_, GraphError>((false, None));
                            }
                            scheduled_work = wait.await.map_err(|source| {
                                component_error(node, "scheduled wait", source)
                            })?;
                            Ok((true, None))
                        } else {
                            tokio::select! {
                                result = wait => {
                                    scheduled_work = result.map_err(|source| component_error(node, "scheduled wait", source))?;
                                    Ok((true, None))
                                }
                                incoming = receivers.next() => Ok((false, incoming)),
                            }
                        }
                    } else {
                        Ok((false, receivers.next().await))
                    }
                    } => result?,
                    };
                    if scheduled {
                        match component {
                            NodeObject::Transformer(transformer) => {
                                break 'input_work process_transformer(
                                    transformer.as_mut(),
                                    node,
                                    &mut processing_scope,
                                    TransformerCall::Wakeup,
                                )
                                .await?;
                            }
                            _ => return Err(topology("non-transformer received scheduled work")),
                        }
                    }
                    let Some((incoming, delivery)) = incoming else {
                        return Ok(());
                    };
                    delivery.map_err(|source| GraphError::Pipe {
                        edge: incoming.edge,
                        source,
                    })?;
                    if incoming.pending.is_none() {
                        continue 'processing;
                    }
                    ready.push(incoming);
                }
                if node.input_merge == InputMergePolicy::EventTimeAcrossStreams {
                    while let Some(Some((incoming, delivery))) = receivers.next().now_or_never() {
                        delivery.map_err(|source| GraphError::Pipe {
                            edge: incoming.edge,
                            source,
                        })?;
                        if incoming.pending.is_some() {
                            ready.push(incoming);
                        }
                    }
                }
                let chosen = if node.input_merge == InputMergePolicy::EventTimeAcrossStreams {
                    event_time_selection(ready.iter().map(|incoming| {
                        incoming
                            .pending
                            .as_ref()
                            .expect("ready delivery")
                            .delivery
                            .envelope()
                            .system()
                            .timestamp()
                    }))
                } else {
                    0
                };
                let incoming = ready.remove(chosen);
                let PendingInput { delivery, work } =
                    incoming.pending.take().expect("ready delivery");
                let (envelope, execution_context, completion) = delivery.into_parts();
                processing_scope = execution_scope.with_context(execution_context.clone());
                if completion.is_some() != incoming.acknowledgement_required {
                    return Err(topology(
                        "pipe delivery acknowledgement differs from its negotiated capability",
                    ));
                }
                let port = node
                    .descriptor
                    .ports()
                    .iter()
                    .find(|port| port.id() == &incoming.port)
                    .ok_or_else(|| topology("delivery targets an undeclared input port"))?;
                validate_schema(port.schema(), envelope.changes().schema())?;
                if completion.is_some() && node.completion == Some(ReactionCompletion::Accepted) {
                    return Err(topology(
                        "acceptance-only reaction cannot acknowledge completed handling",
                    ));
                }
                acknowledgement = completion.map(|completion| {
                    (
                        incoming.edge,
                        incoming.queue_id.clone(),
                        incoming.port.clone(),
                        completion,
                    )
                });
                consumed = Some(work);
                let input = InputEnvelope {
                    execution_context,
                    port: incoming.port.clone(),
                    envelope,
                };
                let producer = incoming.producer;
                // At most one pending receive per edge, no forwarding tasks or hidden queues.
                receivers.push(receive(incoming));
                if let Some(progress) = input_progress {
                    let prepared =
                        progress
                            .prepare(&input.envelope, producer)
                            .map_err(|source| {
                                component_error(node, "prepare input progress", source)
                            })?;
                    let duplicate = prepared.duplicate;
                    handled_input = Some(prepared);
                    if duplicate {
                        break 'input_work Vec::new();
                    }
                }
                match component {
                    NodeObject::Transformer(transformer) => {
                        if transformer.observes_input(&input) {
                            let observation =
                                crate::observability::ComponentObservations::current_or_disabled()
                                    .begin_untraced(
                                        crate::observability::ObservedOperation::Transform,
                                        &input.execution_context,
                                        crate::observability::OperationFields {
                                            input_port: Some(input.port.as_str()),
                                            input_count: Some(1),
                                            change_count: Some(
                                                input.envelope.changes().operations().len(),
                                            ),
                                            completion: Some("transformed"),
                                            ..Default::default()
                                        },
                                    )
                                    .map_err(|error| {
                                        component_error(node, "observe callback", error.into())
                                    })?;
                            let outputs = observation
                                .run(transformer.transform(input))
                                .await
                                .map_err(|source| component_error(node, "transform", source))?;
                            processing_scope = execution_scope.with_context(
                                transformer.processing_context().ok_or_else(|| {
                                    topology("an observation-owning transformer must supply its processing context")
                                })?,
                            );
                            outputs
                        } else {
                            let observation = observe(
                                node,
                                crate::observability::ObservedOperation::Transform,
                                &input.execution_context,
                                crate::observability::OperationFields {
                                    input_port: Some(input.port.as_str()),
                                    input_count: Some(1),
                                    change_count: Some(input.envelope.changes().operations().len()),
                                    completion: Some("transformed"),
                                    ..Default::default()
                                },
                            )?;
                            processing_scope =
                                execution_scope.with_context(observation.context().clone());
                            observation
                                .run_outputs(transformer.transform(input))
                                .await
                                .map_err(|source| component_error(node, "transform", source))?
                        }
                    }
                    NodeObject::Source(_)
                    | NodeObject::Reaction(_)
                    | NodeObject::Service(_)
                    | NodeObject::BootstrapProvider(_) => unreachable!(),
                    NodeObject::Deferred { .. } | NodeObject::Unresolved(_) => {
                        return Err(topology("cannot process an unconstructed component"))
                    }
                }
            }
        };
        loop {
            if handled_input.as_ref().is_some_and(|input| input.duplicate) {
                break;
            }
            check_descriptor(component, node)?;
            if matches!(component, NodeObject::Source(_)) {
                let emission = emissions.first().expect("source output");
                let parent = crate::observability::ComponentObservations::current_or_disabled()
                    .telemetry()
                    .source_timing(&emission.execution_context, &emission.envelope);
                let publication = observe(
                    node,
                    crate::observability::ObservedOperation::Publish,
                    &parent,
                    crate::observability::OperationFields {
                        output_port: Some(emission.port.as_str()),
                        output_count: Some(1),
                        change_count: Some(emission.envelope.changes().operations().len()),
                        publication_mode: Some("polled"),
                        ..Default::default()
                    },
                )?;
                let context = publication.context().clone();
                // A terminal stop abandons a send that a stopped consumer
                // cannot accept; nothing restarts behind this stop.
                tokio::select! {
                    biased;
                    result = publication.run(forward_emissions(
                        node,
                        sequences,
                        &emissions,
                        outputs,
                        budget,
                        Some(&context),
                        routing.positions,
                        routing.view,
                    )) => result?,
                    _ = sends_released(quiesce, released_sends) => return Ok(()),
                }
                crate::observability::ComponentObservations::current_or_disabled()
                    .dispatched(false);
            } else {
                let fanned = mark_relay_fanout(node, &emissions)?;
                let forwarded = fanned.as_deref().unwrap_or(&emissions);
                tokio::select! {
                    biased;
                    result = forward_emissions(node, sequences, forwarded, outputs, budget, None, routing.positions, routing.view) => result?,
                    _ = sends_released(quiesce, released_sends) => return Ok(()),
                }
            }
            if let NodeObject::Transformer(transformer) = component {
                observe(
                    node,
                    crate::observability::ObservedOperation::Confirm,
                    processing_scope.context(),
                    crate::observability::OperationFields {
                        output_count: Some(emissions.len()),
                        ..Default::default()
                    },
                )?
                .run(transformer.delivery_completed(&emissions))
                .await
                .map_err(|source| component_error(node, "complete delivery", source))?;
            }
            let continuation = match component {
                NodeObject::Transformer(transformer) if transformer.has_pending_emissions() => {
                    if let Some(yield_node) = budget.checkpoint() {
                        yield_node.await;
                    }
                    Some(
                        process_transformer(
                            transformer.as_mut(),
                            node,
                            &mut processing_scope,
                            TransformerCall::Continue,
                        )
                        .await?,
                    )
                }
                _ => None,
            };
            match continuation {
                Some(next) => emissions = next,
                None => break,
            }
        }
        if let (Some(progress), Some(input)) = (input_progress.as_mut(), handled_input) {
            progress.confirm([*input]);
        }
        if let Some((edge, queue_id, input_port, acknowledgement)) = acknowledgement {
            observe(
                node,
                crate::observability::ObservedOperation::Acknowledge,
                processing_scope.context(),
                crate::observability::OperationFields {
                    queue_id: Some(&queue_id),
                    input_port: Some(input_port.as_str()),
                    handling_outcome: Some("handled"),
                    ..Default::default()
                },
            )?
            .run(acknowledgement.complete(super::HandlingOutcome::Handled))
            .await
            .map_err(|source| GraphError::Pipe { edge, source })?;
        }
        drop(consumed);
        drop(scheduled_work);
        processing_scope = processing_scope
            .with_context(processing_scope.context().clone().without_handled_branch());
    }
}

enum TransformerCall {
    Continue,
    Wakeup,
}

// INVARIANT: a `Wakeup` call takes the branch above and never reaches the
// inner match.
#[allow(clippy::unreachable)]
async fn process_transformer(
    transformer: &mut dyn super::Transformer,
    node: &NodeSnapshot,
    scope: &mut crate::observability::ExecutionScope,
    call: TransformerCall,
) -> GraphResult<Vec<OutputEnvelope>> {
    let owns_observation = transformer.processing_context().is_some();
    let observation = if matches!(&call, TransformerCall::Wakeup) {
        None
    } else {
        let (operation, parent, fields) = match &call {
            TransformerCall::Continue => (
                crate::observability::ObservedOperation::Continue,
                scope.context(),
                crate::observability::OperationFields {
                    input_count: Some(0),
                    ..Default::default()
                },
            ),
            TransformerCall::Wakeup => unreachable!(),
        };
        Some(if owns_observation {
            crate::observability::ComponentObservations::current_or_disabled()
                .begin_untraced(operation, parent, fields)
                .map_err(|error| component_error(node, "observe callback", error.into()))?
        } else {
            observe(node, operation, parent, fields)?
        })
    };
    if let Some(observation) = &observation {
        *scope = scope.with_context(observation.context().clone());
    }
    let future = async {
        match call {
            TransformerCall::Continue => transformer.continue_transform().await,
            TransformerCall::Wakeup => transformer.on_wakeup().await,
        }
    };
    let result = match observation {
        Some(observation) if owns_observation => observation.run(future).await,
        Some(observation) => observation.run_outputs(future).await,
        None => scope.scope(future).await,
    };
    if owns_observation {
        if let Some(context) = transformer.processing_context() {
            *scope = scope.with_context(context);
        }
    }
    result.map_err(|source| component_error(node, "processing", source))
}

fn observe(
    node: &NodeSnapshot,
    operation: crate::observability::ObservedOperation,
    parent: &ExecutionContext,
    fields: crate::observability::OperationFields<'_>,
) -> GraphResult<crate::observability::OperationObservation> {
    crate::observability::ComponentObservations::current_or_disabled()
        .begin(operation, parent, fields)
        .map_err(|error| component_error(node, "observe operation", error.into()))
}

#[allow(clippy::too_many_arguments)]
async fn forward_emissions(
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    emissions: &[OutputEnvelope],
    outputs: &[Outgoing],
    budget: &NodeWorkBudget,
    publication_context: Option<&ExecutionContext>,
    positions: Option<&Arc<super::InputPositionPolicy>>,
    view: Option<&port_progress::PortView>,
) -> GraphResult<()> {
    let owner = crate::observability::ComponentObservations::current_or_disabled();
    validate_emissions(node, sequences, emissions).inspect_err(|_| {
        if publication_context.is_none() {
            owner.failed(crate::observability::ObservedOperation::Transform);
        }
    })?;
    // Boxed, so a producer without a port view keeps a small node future.
    if let Some(view) = view {
        Box::pin(view.admit(&node.output_streams, emissions))
            .await
            .map_err(|error| emission_error(node, format!("{error:#}")))?;
    }
    owner.outputs(emissions.len());
    let mut first_branch = true;
    for emission in emissions {
        let context = owner.telemetry().output_timing(
            publication_context.unwrap_or(&emission.execution_context),
            &emission.envelope,
        );
        let mut multicast = BTreeSet::new();
        let mut accepted_branches = 0;
        for output in outputs.iter().filter(|output| output.port == emission.port) {
            if first_branch {
                first_branch = false;
            } else if let Some(yield_node) = budget.checkpoint() {
                yield_node.await;
            }
            if output
                .multicast
                .as_ref()
                .is_some_and(|group| !multicast.insert(group.clone()))
            {
                continue;
            }
            // A switched-off edge and a repeated position are skipped like a
            // gapped window: they are neither accepted nor a failure.
            let (envelope, start) = match &output.delivery {
                None => (None, false),
                Some(delivery) => match delivery.admit(positions, &emission.envelope) {
                    edge_delivery::Admission::Skip => continue,
                    edge_delivery::Admission::Send { marker, start } => (
                        marker
                            .map(|marker| edge_delivery::mark(&emission.envelope, marker))
                            .transpose()
                            .map_err(|error| {
                                emission_error(node, format!("start marker: {error:#}"))
                            })?,
                        start,
                    ),
                },
            };
            let observation = observe(
                node,
                crate::observability::ObservedOperation::Send,
                &context,
                crate::observability::OperationFields {
                    output_port: Some(emission.port.as_str()),
                    queue_id: Some(&output.queue_id),
                    ..Default::default()
                },
            )?;
            let send = observation.run_send(output.sender.send_message(EnvelopeMessage::new(
                envelope.unwrap_or_else(|| emission.envelope.clone()),
                context.clone(),
            )));
            let result = match &output.delivery {
                Some(delivery) => tokio::select! {
                    biased;
                    result = send => result,
                    () = delivery.off() => {
                        delivery.interrupted(positions, &emission.envelope);
                        continue;
                    }
                },
                None => send.await,
            };
            // A volatile new subscriber that lost its suffix has a failed
            // activation, not an acceptance receipt. It must not stop siblings.
            if matches!(&result, Err(failure) if matches!(&failure.error, PipeError::Backend(error)
                if error.is::<crate::graph::bootstrap::window::WindowGap>()))
            {
                continue;
            }
            result
                .inspect_err(|_| {
                    if publication_context.is_none() {
                        owner.failed(crate::observability::ObservedOperation::Acknowledge);
                    }
                })
                .map_err(|source| GraphError::Forward {
                    edge: output.edge,
                    accepted_branches,
                    source: Box::new(source),
                })?;
            if let Some(delivery) = &output.delivery {
                delivery.delivered(positions, &emission.envelope, start);
            }
            if let Some(journal) = &output.journal {
                journal.stored(&emission.envelope);
            }
            accepted_branches += match &output.multicast {
                Some(group) => outputs
                    .iter()
                    .filter(|branch| {
                        branch.port == emission.port && branch.multicast.as_ref() == Some(group)
                    })
                    .count(),
                None => 1,
            };
        }
    }
    Ok(())
}

/// Mark each change a relay derived from one input after the first on the
/// same port ([`crate::graph::recovery::source_progress::RELAY_FANOUT`]). Only the first keeps
/// the input's place on its producer's path; the others are numbered by the
/// relay, so a subscriber does not take them for repeats. `None` when there
/// is nothing to mark.
fn mark_relay_fanout(
    node: &NodeSnapshot,
    emissions: &[OutputEnvelope],
) -> GraphResult<Option<Vec<OutputEnvelope>>> {
    if emissions.len() < 2
        || node.role != ComponentRole::Transformer
        || super::ProducerBoundary::of(node) != super::ProducerBoundary::Relay
    {
        return Ok(None);
    }
    let mut first = std::collections::HashSet::new();
    let mut marked: Option<Vec<OutputEnvelope>> = None;
    for (index, emission) in emissions.iter().enumerate() {
        let Some(parent) = emission.envelope.lineage() else {
            continue;
        };
        if first.insert((&emission.port, parent.envelope_id())) {
            continue;
        }
        let entry = super::ContextEntry::try_new(
            node.descriptor.id().clone(),
            crate::graph::recovery::source_progress::RELAY_FANOUT,
            super::ContextValue::String(emission.envelope.system().stream().as_str().into()),
        )
        .map_err(|error| emission_error(node, error.to_string()))?;
        let output = &mut marked.get_or_insert_with(|| emissions.to_vec())[index];
        output.envelope = output
            .envelope
            .append_context(entry)
            .map_err(|error| emission_error(node, error.to_string()))?;
    }
    Ok(marked)
}

fn validate_emissions(
    node: &NodeSnapshot,
    sequences: &mut BTreeMap<PortId, u64>,
    emissions: &[OutputEnvelope],
) -> GraphResult<()> {
    let mut pending = sequences.clone();
    let mut identities = std::collections::HashSet::new();
    for emission in emissions {
        emission.envelope.validate_lineage()?;
        let port = node
            .descriptor
            .ports()
            .iter()
            .find(|port| port.id() == &emission.port)
            .ok_or_else(|| emission_error(node, "unknown output port"))?;
        if port.direction() != PortDirection::Output {
            return Err(emission_error(node, "emission targets an input port"));
        }
        if port.kind() != PortKind::Data {
            return Err(emission_error(
                node,
                "emission targets a non-data output port",
            ));
        }
        validate_schema(port.schema(), emission.envelope.changes().schema())?;
        if node
            .output_streams
            .get(&emission.port)
            .is_some_and(|stream| stream != emission.envelope.system().stream())
        {
            return Err(emission_error(
                node,
                "stream is not owned by this producer/output port",
            ));
        }
        let sequence = emission.envelope.system().sequence();
        if pending
            .get(&emission.port)
            .is_some_and(|previous| sequence <= *previous)
        {
            return Err(emission_error(
                node,
                "output sequence must strictly increase",
            ));
        }
        if emission
            .envelope
            .system()
            .control()
            .is_some_and(|control| control.kind() == edge_delivery::SUBSCRIPTION_START)
        {
            return Err(emission_error(
                node,
                "the subscription start control is reserved for the graph",
            ));
        }
        if !identities.insert(emission.envelope.id()) {
            return Err(emission_error(
                node,
                "duplicate logical envelope ID in transform result",
            ));
        }
        pending.insert(emission.port.clone(), sequence);
    }
    *sequences = pending;
    Ok(())
}

/// Optional collision-free ID convention for producers: stream namespace plus
/// big-endian sequence bytes. Opaque caller IDs are also accepted; callers retain
/// their uniqueness obligation. The runtime checks authoritative (stream, sequence)
/// with bounded per-port state, not an unbounded global logical-ID deduplication set.
pub use drasi_contracts::emission_id;

#[cfg(test)]
mod work_budget_tests {
    use super::NodeWorkBudget;
    use std::{
        future::Future,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        task::{Context, Wake, Waker},
    };

    #[derive(Default)]
    struct NodeWake(AtomicUsize);

    impl Wake for NodeWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn unexhausted_work_does_not_construct_a_yield_future() {
        let budget = NodeWorkBudget::default();
        for _ in 0..63 {
            assert!(budget.checkpoint().is_none());
        }
        assert!(budget.checkpoint().is_some());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn exhausted_work_requeues_the_node_without_a_runtime_turn() {
        let budget = NodeWorkBudget::default();
        let work = budget.run(async {
            for _ in 0..64 {
                if let Some(yield_node) = budget.checkpoint() {
                    yield_node.await;
                }
            }
        });
        tokio::pin!(work);
        let wake = Arc::new(NodeWake::default());
        let waker = Waker::from(wake.clone());
        let mut context = Context::from_waker(&waker);
        assert!(work.as_mut().poll(&mut context).is_pending());
        assert_eq!(wake.0.load(Ordering::Relaxed), 1);
        assert!(work.as_mut().poll(&mut context).is_ready());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ready_work_still_yields_at_the_per_poll_limit() {
        let budget = NodeWorkBudget::default();
        let work = budget.run(async {
            for _ in 0..128 {
                if let Some(yield_node) = budget.checkpoint() {
                    yield_node.await;
                }
            }
        });
        tokio::pin!(work);
        assert!(futures::poll!(&mut work).is_pending());
        assert!(futures::poll!(&mut work).is_pending());
        assert!(futures::poll!(&mut work).is_ready());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn suspended_work_does_not_accumulate_artificial_yields() {
        let budget = NodeWorkBudget::default();
        let work = budget.run(async {
            for _ in 0..128 {
                tokio::task::yield_now().await;
                if let Some(yield_node) = budget.checkpoint() {
                    yield_node.await;
                }
            }
        });
        tokio::pin!(work);
        for _ in 0..128 {
            assert!(futures::poll!(&mut work).is_pending());
        }
        assert!(futures::poll!(&mut work).is_ready());
    }
}

#[cfg(test)]
mod merge_tests {
    use super::event_time_selection;

    #[test]
    fn untimed_heads_keep_their_arrival_position() {
        let early = chrono::DateTime::from_timestamp(10, 0);
        let late = chrono::DateTime::from_timestamp(50, 0);
        assert_eq!(event_time_selection([late, None, early].into_iter()), 0);
        assert_eq!(event_time_selection([None, early, late].into_iter()), 0);
        assert_eq!(event_time_selection([late, early, None].into_iter()), 1);
    }
}
