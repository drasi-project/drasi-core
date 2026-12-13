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

use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    sync::Arc,
};

/// A data binding owns its initial-state session; only seed providers have a
/// separate bootstrap relationship.
pub const DESIRED_TOPOLOGY_VERSION: u32 = 4;

/// Opaque reference to a process-local object, never a component ID or name.
/// Serializing a token does not make its object reconstructible or grant access.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BindingToken(uuid::Uuid);

impl BindingToken {
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

impl std::fmt::Display for BindingToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DesiredPipe {
    Bounded {
        capacity: usize,
    },
    ByteBounded(crate::graph::ByteBoundedPipeConfig),
    Broadcast {
        capacity: usize,
        lag_policy: crate::graph::BroadcastLagPolicy,
    },
    Retained(crate::graph::RetainedPipeConfig),
    Qos(crate::graph::QosPipeConfig),
    Ranked(crate::graph::RankedInputPipeConfig),
    External {
        binding: BindingToken,
        capabilities: Vec<PipeCapability>,
        capacity: Option<usize>,
        #[serde(default)]
        resources: BTreeMap<ResourceId, ResourceRole>,
        #[serde(default)]
        exclusive_resources: Vec<ResourceId>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ComponentConstruction {
    Factory(ComponentSpecification),
    External { binding: BindingToken },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredComponent {
    /// Graph-owned metadata; never part of a plugin's immutable descriptor.
    pub name: ComponentName,
    pub descriptor: ComponentDescriptor,
    pub role: ComponentRole,
    pub completion: Option<ReactionCompletion>,
    pub streams: BTreeMap<PortId, StreamId>,
    pub lifecycle: LifecyclePolicy,
    pub input_merge: InputMergePolicy,
    pub construction: ComponentConstruction,
    /// The author's free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "ComponentBindings::is_empty")]
    pub bindings: ComponentBindings,
    /// Set only on a component DrasiLib generated for another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<GeneratedFor>,
}

/// The stores, identity and settings an author named for a component,
/// exactly as written; `None` is a field the author did not write. Effective
/// values follow from these and the instance's defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentBindings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<IdentityBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<drasi_contracts::definition::Delivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshots: Option<drasi_contracts::definition::SnapshotsEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<drasi_contracts::definition::Admission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<drasi_contracts::definition::Publication>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<drasi_contracts::definition::ResultsEntry>,
}

impl ComponentBindings {
    /// Whether the author wrote none of the fields.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A component's `identity` as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityBinding {
    /// The named identity provider.
    Provider(String),
    /// `none`: no identity, even when the instance's defaults name one.
    None,
}

/// The component, and its field, a generated component was generated for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedFor {
    pub component: ComponentId,
    pub field: String,
}

/// What a generated resource entry was generated for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ResourceOrigin {
    /// A declared store, secret store or identity provider.
    Provider {
        section: drasi_contracts::definition::ProviderSection,
        name: String,
    },
    /// A component's dependency slot.
    Slot {
        component: ComponentId,
        slot: String,
    },
    /// The channel that keeps one producer port's output in a store: the
    /// `qos` pipes reading that port through that store share it.
    Channel {
        component: ComponentId,
        port: PortId,
        storage: String,
    },
    /// The history of the `retained` pipe of one connection.
    Pipe { edge: EdgeDefinition },
    /// The graph as a whole, for a graph-wide entry such as `configuration`.
    Graph,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredRelationship {
    pub definition: EdgeDefinition,
    pub policy: RelationshipPolicy,
    pub pipe: DesiredPipe,
}

/// Versioned desired configuration only. Operational state, generations, secrets,
/// queued data and constructed handles have no fields in this representation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredTopology {
    pub version: u32,
    #[serde(default = "instance_graph_id")]
    pub graph_id: String,
    pub revision: GraphRevision,
    pub components: Vec<DesiredComponent>,
    pub relationships: Vec<DesiredRelationship>,
    pub resources: Vec<ResourceSpecification>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_configurations: BTreeMap<ResourceId, crate::graph::ResourceEntry>,
    /// What each generated resource entry was generated for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_origins: BTreeMap<ResourceId, ResourceOrigin>,
    /// Dependent resource -> required resource and its expected role.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourceRole>>,
    pub requirements: PipeRequirements,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_requirements: Vec<crate::graph::RecoveryRequirement>,
    /// Unbound links are explicit. Required links wait for endpoint declarations;
    /// optional orphan links remain disconnected until explicitly rebound.
    pub boundary_relationships: Vec<DesiredRelationship>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub control_connections: Vec<(ComponentId, ComponentId)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscriptions: Vec<(ComponentId, ComponentId)>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub readiness_required: BTreeSet<ComponentId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub component_resources: BTreeMap<ComponentId, BTreeSet<ResourceId>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub component_plugins: BTreeMap<ComponentId, PluginIdentity>,
}

fn instance_graph_id() -> String {
    crate::graph::instance::components::INSTANCE_GRAPH_ID.into()
}

#[derive(Default, Clone)]
pub struct FactoryRegistry {
    pub(super) factories: BTreeMap<ImplementationIdentity, Arc<dyn ComponentFactory>>,
}

impl FactoryRegistry {
    pub(crate) fn select_query_factory(
        &mut self,
        factory: Arc<dyn ComponentFactory>,
    ) -> GraphResult<()> {
        let identity = factory.descriptor().implementation.clone();
        if let Some(existing) = self.factories.get(&identity) {
            if Arc::ptr_eq(existing, &factory) {
                return Ok(());
            }
            if !Self::standard()
                .get(&identity)
                .is_some_and(|standard| Arc::ptr_eq(existing, standard))
            {
                return Err(topology(
                    "configured and managed query factories disagree on an implementation identity",
                ));
            }
        }
        self.factories.insert(identity, factory);
        Ok(())
    }

    pub(crate) fn merge(&mut self, other: Self) -> GraphResult<()> {
        for (identity, factory) in other.factories {
            if let Some(existing) = self.factories.get(&identity) {
                if !Arc::ptr_eq(existing, &factory) {
                    return Err(topology(
                        "component factory identity has conflicting bindings",
                    ));
                }
            } else {
                self.factories.insert(identity, factory);
            }
        }
        Ok(())
    }

    pub fn get(
        &self,
        implementation: &ImplementationIdentity,
    ) -> Option<&Arc<dyn ComponentFactory>> {
        self.factories.get(implementation)
    }

    /// Every registered factory with its implementation identity.
    pub(crate) fn implementations(
        &self,
    ) -> impl Iterator<Item = (&ImplementationIdentity, &Arc<dyn ComponentFactory>)> {
        self.factories.iter()
    }

    /// Resolve a named factory only when the requested identity is unambiguous.
    /// An omitted version never means "choose the first/latest loaded version".
    pub fn get_by_name(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> GraphResult<&Arc<dyn ComponentFactory>> {
        let mut matches = self.factories.iter().filter(|(identity, _)| {
            identity.name.as_ref() == name
                && version.is_none_or(|version| identity.version.as_ref() == version)
        });
        let (_, factory) = matches.next().ok_or_else(|| {
            topology(format!(
                "component factory '{name}'{} is not registered",
                version
                    .map(|version| format!(" version '{version}'"))
                    .unwrap_or_default()
            ))
        })?;
        if matches.next().is_some() {
            return Err(topology(format!(
                "component factory '{name}' has multiple matching implementations; specify a unique version or use a full implementation identity"
            )));
        }
        Ok(factory)
    }

    pub fn envelope_codec(
        &self,
        max_bytes: NonZeroUsize,
    ) -> GraphResult<crate::graph::EnvelopeCodec> {
        use crate::graph::{EnvelopeCodec, GraphChangeCodec, Schema, SchemaId};
        let mut schemas: BTreeMap<(SchemaId, u32), Arc<Schema>> = BTreeMap::new();
        for schema in [GraphChangeCodec::schema()].into_iter().chain(
            self.factories
                .values()
                .flat_map(|factory| factory.record_schemas()),
        ) {
            let descriptor = schema.descriptor();
            let key = (descriptor.id().clone(), descriptor.version().value());
            if let Some(existing) = schemas.get(&key) {
                if existing.descriptor() != descriptor {
                    return Err(topology("registered factories disagree on a record schema"));
                }
            } else {
                schemas.insert(key, schema);
            }
        }
        let mut codec = EnvelopeCodec::new(max_bytes);
        for schema in schemas.into_values() {
            codec
                .register_schema(schema)
                .map_err(|error| GraphError::topology_cause("conflicting record schema", error))?;
        }
        Ok(codec)
    }

    pub fn register(&mut self, factory: Arc<dyn ComponentFactory>) -> GraphResult<()> {
        let id = factory.descriptor().implementation.clone();
        if self.factories.contains_key(&id) {
            return Err(topology("duplicate component implementation"));
        }
        self.factories.insert(id, factory);
        Ok(())
    }
}

#[derive(Default)]
pub struct TopologyBindings {
    pub factories: FactoryRegistry,
    pub components: BTreeMap<BindingToken, ConstructedComponent>,
    pub pipes: BTreeMap<BindingToken, Box<dyn PipeProvider>>,
    pub resources: BTreeMap<ResourceId, ResourceHandle>,
    /// Constructed after dependencies are available and old owners are released.
    /// An ID cannot also have an already constructed resource binding.
    pub resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub readiness_required: BTreeSet<ComponentId>,
    pub defer_activation: bool,
    /// Host-managed input connections committed with the consumer declaration.
    pub subscriptions: Vec<(ComponentId, ComponentId)>,
    /// Semantic admission diagnostics belong to the added node, not its caller.
    pub validation_error: Option<Arc<GraphError>>,
    /// Management has durably accepted these declarations. Resolve missing
    /// factories and invalid component configuration as node creation outcomes.
    /// Queue new component creation on the controller after committing the graph,
    /// so initializers cannot block the configuration owner's next acceptance.
    #[doc(hidden)]
    pub deferred_management_validation: bool,
}

impl TopologyBindings {
    pub(crate) fn validate_merge(&self, other: &Self) -> GraphResult<()> {
        let mut factories = self.factories.clone();
        factories.merge(other.factories.clone())?;
        if self
            .components
            .keys()
            .any(|id| other.components.contains_key(id))
        {
            return Err(topology("duplicate external component binding"));
        }
        if self.pipes.keys().any(|id| other.pipes.contains_key(id)) {
            return Err(topology("duplicate external pipe binding"));
        }
        for (id, resource) in &other.resources {
            if self
                .resources
                .get(id)
                .is_some_and(|existing| !existing.same_shared_instance(resource))
            {
                return Err(topology(format!("resource {id} has conflicting bindings")));
            }
        }
        if self
            .resource_constructors
            .keys()
            .any(|id| other.resource_constructors.contains_key(id))
        {
            return Err(topology("duplicate resource constructor"));
        }
        if self
            .resources
            .keys()
            .chain(other.resources.keys())
            .any(|id| {
                self.resource_constructors.contains_key(id)
                    || other.resource_constructors.contains_key(id)
            })
        {
            return Err(topology(
                "a resource cannot have both an object and a constructor",
            ));
        }
        if self.validation_error.is_some() && other.validation_error.is_some() {
            return Err(topology(
                "cannot combine multiple invalid component batches",
            ));
        }
        Ok(())
    }

    pub(crate) fn merge(&mut self, other: Self) -> GraphResult<()> {
        self.validate_merge(&other)?;
        self.factories.merge(other.factories)?;
        for (id, component) in other.components {
            if self.components.insert(id, component).is_some() {
                return Err(topology("duplicate external component binding"));
            }
        }
        for (id, pipe) in other.pipes {
            if self.pipes.insert(id, pipe).is_some() {
                return Err(topology("duplicate external pipe binding"));
            }
        }
        for (id, resource) in other.resources {
            if let Some(existing) = self.resources.get(&id) {
                if !existing.same_shared_instance(&resource) {
                    return Err(topology(format!("resource {id} has conflicting bindings")));
                }
            } else {
                self.resources.insert(id, resource);
            }
        }
        for (id, constructor) in other.resource_constructors {
            if self.resource_constructors.insert(id, constructor).is_some() {
                return Err(topology("duplicate resource constructor"));
            }
        }
        self.readiness_required.extend(other.readiness_required);
        self.defer_activation |= other.defer_activation;
        self.subscriptions.extend(other.subscriptions);
        self.subscriptions.sort();
        self.subscriptions.dedup();
        if self.validation_error.is_some() && other.validation_error.is_some() {
            return Err(topology(
                "cannot combine multiple invalid component batches",
            ));
        }
        self.validation_error = self.validation_error.take().or(other.validation_error);
        self.deferred_management_validation |= other.deferred_management_validation;
        Ok(())
    }
}

impl DesiredPipe {
    fn kind(&self) -> &'static str {
        match self {
            Self::Bounded { .. } => "bounded",
            Self::ByteBounded(_) => "byte-bounded",
            Self::Broadcast { .. } => "broadcast",
            Self::Retained(_) => "retained",
            Self::Qos(_) => "QoS",
            Self::Ranked(_) => "ranked",
            Self::External { .. } => "external",
        }
    }

    pub(super) fn capabilities(&self) -> GraphResult<PipeCapabilities> {
        match self {
            Self::External {
                capabilities,
                capacity,
                ..
            } => {
                let capacity = capacity
                    .map(|capacity| {
                        NonZeroUsize::new(capacity)
                            .ok_or_else(|| topology("invalid external pipe capacity"))
                    })
                    .transpose()?;
                Ok(PipeCapabilities::try_new(
                    capabilities.iter().copied(),
                    capacity,
                )?)
            }
            _ => self
                .resolve(&mut TopologyBindings::default())?
                .capabilities()
                .map_err(|source| {
                    GraphError::pipe_definition(
                        format!("{} pipe", self.kind()),
                        "capability check",
                        source,
                    )
                }),
        }
    }

    pub(crate) fn resource_dependencies(&self) -> BTreeMap<ResourceId, ResourceRole> {
        match self {
            Self::Retained(config) => config.resource_dependencies(),
            Self::Qos(config) => config.resource_dependencies(),
            Self::Ranked(config) => config.resource_dependencies(),
            Self::External { resources, .. } => resources.clone(),
            Self::Bounded { .. } | Self::ByteBounded(_) | Self::Broadcast { .. } => BTreeMap::new(),
        }
    }

    pub(super) fn resolve(
        &self,
        bindings: &mut TopologyBindings,
    ) -> GraphResult<Box<dyn PipeProvider>> {
        Ok(match self {
            Self::Bounded { capacity } => Box::new(crate::graph::BoundedPipeConfig {
                capacity: *capacity,
            }),
            Self::ByteBounded(config) => Box::new(*config),
            Self::Broadcast {
                capacity,
                lag_policy,
            } => Box::new(crate::graph::BroadcastPipeConfig {
                capacity: *capacity,
                lag_policy: *lag_policy,
            }),
            Self::Retained(config) => Box::new(config.clone()),
            Self::Qos(config) => Box::new(config.clone()),
            Self::Ranked(config) => Box::new(config.clone()),
            Self::External {
                binding,
                capabilities,
                capacity,
                resources,
                exclusive_resources,
            } => {
                let provider = bindings.pipes.remove(binding).ok_or_else(|| {
                    topology(format!("external pipe binding {binding} was not supplied"))
                })?;
                let capacity = capacity
                    .map(|capacity| {
                        NonZeroUsize::new(capacity)
                            .ok_or_else(|| topology("invalid external pipe capacity"))
                    })
                    .transpose()?;
                let expected = PipeCapabilities::try_new(capabilities.iter().copied(), capacity)?;
                if provider.capabilities().map_err(|source| {
                    GraphError::pipe_definition(
                        format!("external pipe binding {binding}"),
                        "capability check",
                        source,
                    )
                })? != expected
                {
                    return Err(topology(format!(
                        "external pipe binding {binding} changed its capabilities"
                    )));
                }
                if provider.resource_dependencies() != *resources
                    || provider
                        .exclusive_resources()
                        .into_iter()
                        .collect::<BTreeSet<_>>()
                        != exclusive_resources.iter().cloned().collect::<BTreeSet<_>>()
                {
                    return Err(topology(format!(
                        "external pipe binding {binding} changed its resource dependencies"
                    )));
                }
                provider
            }
        })
    }
}

impl DesiredTopology {
    /// Reconstructing a component discards the history its output published.
    /// Every downstream transformer maintains or projects state derived from
    /// that history, so none may follow the reconstructed output.
    pub(crate) fn validate_state_reset_consumers(
        &self,
        component: &ComponentId,
    ) -> anyhow::Result<()> {
        let mut downstream = BTreeSet::from([component.clone()]);
        loop {
            let before = downstream.len();
            for edge in self
                .relationships
                .iter()
                .chain(&self.boundary_relationships)
            {
                if downstream.contains(&edge.definition.from.component) {
                    downstream.insert(edge.definition.to.component.clone());
                }
            }
            for (from, to) in &self.subscriptions {
                if downstream.contains(from) {
                    downstream.insert(to.clone());
                }
            }
            if downstream.len() == before {
                break;
            }
        }
        anyhow::ensure!(
            !self
                .components
                .iter()
                .any(|node| node.descriptor.id() != component
                    && downstream.contains(node.descriptor.id())
                    && node.role == ComponentRole::Transformer),
            "state reconstruction does not support resetting downstream transformer state"
        );
        Ok(())
    }
    pub(crate) fn resolve_required_relationships(&mut self) {
        let known: BTreeSet<_> = self
            .components
            .iter()
            .map(|component| component.descriptor.id().clone())
            .collect();
        let (bound, pending): (Vec<_>, Vec<_>) = std::mem::take(&mut self.relationships)
            .into_iter()
            .partition(|edge| {
                !edge.policy.required_for_binding
                    || edge.policy.orphan_permitted
                    || known.contains(&edge.definition.from.component)
                        && known.contains(&edge.definition.to.component)
            });
        self.relationships = bound;
        self.boundary_relationships.extend(pending);
        let mut waiting = Vec::new();
        for edge in std::mem::take(&mut self.boundary_relationships) {
            if edge.policy.required_for_binding
                && !edge.policy.orphan_permitted
                && known.contains(&edge.definition.from.component)
                && known.contains(&edge.definition.to.component)
            {
                self.relationships.push(edge);
            } else {
                waiting.push(edge);
            }
        }
        self.boundary_relationships = waiting;
    }

    pub(crate) fn component_resource_users(&self, resource: &ResourceId) -> BTreeSet<ComponentId> {
        let mut affected = BTreeSet::from([resource.clone()]);
        self.include_resource_dependents(&mut affected);
        self.components
            .iter()
            .filter_map(|node| {
                let ComponentConstruction::Factory(spec) = &node.construction else {
                    return None;
                };
                (spec
                    .dependencies
                    .values()
                    .flatten()
                    .any(|id| affected.contains(id))
                    || spec
                        .configuration
                        .values()
                        .flat_map(ConfigurationValue::resources)
                        .any(|id| affected.contains(id)))
                .then(|| node.descriptor.id().clone())
            })
            .chain(
                self.component_resources
                    .iter()
                    .filter(|(_, resources)| !resources.is_disjoint(&affected))
                    .map(|(id, _)| id.clone()),
            )
            .collect()
    }

    pub(crate) fn include_resource_dependents(&self, selected: &mut BTreeSet<ResourceId>) {
        resources::include_dependents(&self.resource_dependencies, selected);
    }

    pub(crate) fn include_resource_dependencies(&self, selected: &mut BTreeSet<ResourceId>) {
        resources::include_dependencies(&self.resource_dependencies, selected);
    }

    /// Validate dependency declarations and return providers before their users.
    pub fn resource_construction_order(&self) -> GraphResult<Vec<ResourceId>> {
        resources::construction_order(self.resources.iter(), &self.resource_dependencies)
    }

    pub fn build_components(
        &self,
        bindings: TopologyBindings,
    ) -> GraphResult<crate::graph::ComponentBatch> {
        self.build(bindings)?.into_component_batch()
    }

    /// Validate graph structure without constructing components or requiring
    /// factories/resources to be available. Component-specific creation failures
    /// remain runtime outcomes.
    pub fn validate_structure(&self) -> GraphResult<()> {
        let mut definition = self.clone();
        definition.resolve_required_relationships();
        super::controller::reconcile::validate_definition(&definition)
    }

    pub fn to_json(&self) -> GraphResult<String> {
        serde_json::to_string_pretty(self)
            .map_err(|error| GraphError::internal_cause("cannot export desired topology", error))
    }
    pub fn from_json(value: &str) -> GraphResult<Self> {
        let topology: Self = serde_json::from_str(value)
            .map_err(|error| GraphError::topology_cause("invalid desired topology", error))?;
        topology.validate_structure()?;
        Ok(topology)
    }
    pub fn build(&self, bindings: TopologyBindings) -> GraphResult<Graph> {
        let mut definition = self.clone();
        definition.resolve_required_relationships();
        definition.build_resolved(bindings)
    }

    fn build_resolved(&self, mut bindings: TopologyBindings) -> GraphResult<Graph> {
        super::controller::reconcile::validate_definition(self)?;
        if self
            .resource_configurations
            .keys()
            .any(|id| !self.resources.iter().any(|resource| &resource.id == id))
        {
            return Err(topology(
                "resource configuration names an undeclared resource",
            ));
        }
        let mut builder =
            Graph::builder(self.graph_id.as_str()).requirements(self.requirements.clone());
        builder.recovery_requirements = self.recovery_requirements.clone();
        builder.resource_dependencies = self.resource_dependencies.clone();
        builder.resource_constructors = std::mem::take(&mut bindings.resource_constructors);
        builder.unbound_relationships = self.boundary_relationships.clone();
        for resource in &self.resources {
            builder = builder.declare_resource(resource.clone())?;
            if let Some(configuration) = self.resource_configurations.get(&resource.id) {
                builder =
                    builder.resource_configuration(resource.id.clone(), configuration.clone())?;
            }
            if let Some(handle) = bindings.resources.remove(&resource.id) {
                builder = builder.provide_resource(resource.id.clone(), handle)?;
            }
        }
        for component in &self.components {
            match &component.construction {
                ComponentConstruction::Factory(spec) => {
                    if spec.descriptor != component.descriptor
                        || spec.role != component.role
                        || spec.completion != component.completion
                    {
                        return Err(topology(
                            "component specification and desired interface disagree",
                        ));
                    }
                    let factory = bindings
                        .factories
                        .factories
                        .get(&spec.implementation)
                        .cloned();
                    if let Some(factory) = factory {
                        builder = builder.component(component.name.clone(), spec.clone(), factory);
                    } else {
                        builder.components.push((
                            component.name.clone(),
                            NodeObject::Unresolved(Arc::new(component.clone())),
                        ));
                    }
                }
                ComponentConstruction::External { binding } => {
                    let instance = bindings.components.remove(binding).ok_or_else(|| {
                        topology(format!(
                            "external component binding {binding} was not supplied"
                        ))
                    })?;
                    if instance.0.descriptor() != &component.descriptor
                        || instance.0.role() != component.role
                        || instance.0.completion() != component.completion
                    {
                        return Err(topology(format!(
                            "external component {binding} does not match its desired interface"
                        )));
                    }
                    builder
                        .components
                        .push((component.name.clone(), instance.0));
                }
            }
            builder = builder
                .lifecycle_policy(
                    component.descriptor.id().clone(),
                    component.lifecycle.clone(),
                )
                .input_merge(component.descriptor.id().clone(), component.input_merge);
            for (port, stream) in &component.streams {
                builder = builder.bind_stream(
                    Endpoint::new(component.descriptor.id().clone(), port.clone()),
                    stream.clone(),
                );
            }
        }
        for relationship in &self.relationships {
            let pipe = relationship.pipe.resolve(&mut bindings)?;
            builder = builder
                .connect(relationship.definition.clone(), pipe)
                .relationship_policy(relationship.definition.clone(), relationship.policy.clone());
        }
        if !bindings.components.is_empty()
            || !bindings.pipes.is_empty()
            || !bindings.resources.is_empty()
        {
            return Err(topology(
                "unused external component, pipe or resource binding",
            ));
        }
        let mut graph = builder.build()?;
        graph.order =
            super::dependency_order(&graph.ids, &graph.snapshot.edges, &self.subscriptions)?;
        if self.control_connections.iter().any(|(from, to)| {
            from == to || !graph.ids.contains_key(from) || !graph.ids.contains_key(to)
        }) || self
            .subscriptions
            .iter()
            .any(|(from, to)| from == to || !graph.ids.contains_key(to))
            || self
                .readiness_required
                .iter()
                .any(|id| !graph.ids.contains_key(id))
        {
            return Err(topology("control policy refers to an unknown component"));
        }
        if self
            .component_resources
            .iter()
            .any(|(component, resources)| {
                !graph.ids.contains_key(component)
                    || resources
                        .iter()
                        .any(|resource| !graph.snapshot.resources.contains_key(resource))
            })
            || self
                .component_plugins
                .keys()
                .any(|id| !graph.ids.contains_key(id))
        {
            return Err(topology(
                "component provenance or provider binding refers to an unknown node",
            ));
        }
        for plugin in self.component_plugins.values() {
            validate_identifier("plugin", &plugin.id)?;
            validate_identifier("plugin version", &plugin.version)?;
        }
        graph.snapshot.control_connections = self.control_connections.clone().into();
        graph.snapshot.subscriptions = self.subscriptions.clone().into();
        graph.snapshot.recovery_requirements = self.recovery_requirements.clone();
        graph.snapshot.readiness_required = self.readiness_required.clone();
        graph.snapshot.component_resources = self.component_resources.clone();
        graph.snapshot.component_plugins = self.component_plugins.clone();
        graph.snapshot.resource_origins = self.resource_origins.clone();
        for component in &self.components {
            graph.snapshot.record_authored(component);
        }
        graph.snapshot.external_bindings = self
            .components
            .iter()
            .filter_map(|component| {
                if let ComponentConstruction::External { binding } = &component.construction {
                    Some((component.descriptor.id().clone(), binding.clone()))
                } else {
                    None
                }
            })
            .collect();
        graph.validate_recovery(true)?;
        for node in graph
            .snapshot
            .nodes
            .iter()
            .filter(|node| node.role == ComponentRole::Source)
        {
            if let Some(admission) = graph.components[graph.ids[node.descriptor.id()]]
                .recovery_contract()?
                .source_admission
            {
                super::validate_admission(
                    &admission,
                    node,
                    &graph.snapshot,
                    &graph.resource_handles,
                    None,
                )?;
            }
        }
        graph.publish_desired();
        super::registry::publish(&graph);
        graph
            .inspector
            .publish(graph.desired.borrow().clone(), graph.observed());
        Ok(graph)
    }
}

pub(super) fn selected(
    snapshot: &GraphSnapshot,
    selection: &crate::graph::GraphSelection,
) -> GraphResult<BTreeSet<ComponentId>> {
    use crate::graph::GraphSelection;
    let all: BTreeSet<_> = snapshot
        .nodes
        .iter()
        .map(|node| node.descriptor.id().clone())
        .collect();
    let (ids, direction) = match selection {
        GraphSelection::All => return Ok(all),
        GraphSelection::Exact(ids) => (ids, 0),
        GraphSelection::Dependencies(ids) => (ids, -1),
        GraphSelection::Dependents(ids) => (ids, 1),
    };
    let mut selected = BTreeSet::new();
    for id in ids {
        if !all.contains(id) {
            return Err(topology(format!("unknown component {id}")));
        }
        selected.insert(id.clone());
    }
    loop {
        if direction == 0 {
            break;
        }
        let before = selected.len();
        for (producer, consumer) in snapshot.data_connections() {
            let (from, to) = if direction < 0 {
                (consumer, producer)
            } else {
                (producer, consumer)
            };
            if selected.contains(from) && all.contains(to) {
                selected.insert(to.clone());
            }
        }
        if selected.len() == before {
            break;
        }
    }
    Ok(selected)
}

impl GraphSnapshot {
    pub fn select(&self, selection: crate::graph::GraphSelection) -> GraphResult<DesiredTopology> {
        let selected = selected(self, &selection)?;
        let mut resources = BTreeSet::new();
        let components = self
            .nodes
            .iter()
            .filter(|node| selected.contains(node.descriptor.id()))
            .map(|node| {
                let construction = match self.specifications.get(node.descriptor.id()) {
                    Some(spec) => {
                        resources.extend(spec.dependencies.values().flatten().cloned());
                        resources.extend(
                            spec.configuration
                                .values()
                                .flat_map(ConfigurationValue::resources)
                                .cloned(),
                        );
                        ComponentConstruction::Factory(spec.clone())
                    }
                    None => ComponentConstruction::External {
                        binding: self.external_bindings[node.descriptor.id()].clone(),
                    },
                };
                DesiredComponent {
                    name: node.name.clone(),
                    descriptor: node.descriptor.clone(),
                    role: node.role,
                    completion: node.completion,
                    streams: node.output_streams.clone(),
                    lifecycle: self.lifecycle_policies[node.descriptor.id()].clone(),
                    input_merge: node.input_merge,
                    construction,
                    description: self
                        .component_descriptions
                        .get(node.descriptor.id())
                        .cloned(),
                    bindings: self
                        .component_bindings
                        .get(node.descriptor.id())
                        .cloned()
                        .unwrap_or_default(),
                    origin: self.component_origins.get(node.descriptor.id()).cloned(),
                }
            })
            .collect();
        let mut relationships = Vec::new();
        let mut boundary_relationships: Vec<_> = self
            .unbound_relationships
            .iter()
            .filter(|edge| {
                selected.contains(&edge.definition.from.component)
                    || selected.contains(&edge.definition.to.component)
            })
            .cloned()
            .collect();
        for edge in &boundary_relationships {
            resources.extend(edge.pipe.resource_dependencies().into_keys());
        }
        for edge in self.edges.iter() {
            let from = selected.contains(&edge.definition.from.component);
            let to = selected.contains(&edge.definition.to.component);
            if from || to {
                resources.extend(edge.resources.keys().cloned());
                let relationship = DesiredRelationship {
                    definition: edge.definition.clone(),
                    policy: edge.policy.clone(),
                    pipe: edge.pipe.clone(),
                };
                if from && to {
                    relationships.push(relationship);
                } else {
                    boundary_relationships.push(relationship);
                }
            }
        }
        if matches!(selection, crate::graph::GraphSelection::All) {
            resources.extend(self.resources.keys().cloned());
        }
        for id in &selected {
            if let Some(attached) = self.component_resources.get(id) {
                resources.extend(attached.iter().cloned());
            }
        }
        resources::include_dependencies(&self.resource_dependencies, &mut resources);
        Ok(DesiredTopology {
            version: DESIRED_TOPOLOGY_VERSION,
            graph_id: self.id.to_string(),
            revision: self.revision,
            components,
            relationships,
            resources: self
                .resources
                .iter()
                .filter(|(id, _)| resources.contains(*id))
                .map(|(_, spec)| spec.clone())
                .collect(),
            resource_configurations: self
                .resource_configurations
                .iter()
                .filter(|(id, _)| resources.contains(*id))
                .map(|(id, configuration)| (id.clone(), configuration.clone()))
                .collect(),
            resource_origins: self
                .resource_origins
                .iter()
                .filter(|(id, _)| resources.contains(*id))
                .map(|(id, origin)| (id.clone(), origin.clone()))
                .collect(),
            resource_dependencies: self
                .resource_dependencies
                .iter()
                .filter(|(id, _)| resources.contains(*id))
                .map(|(id, dependencies)| (id.clone(), dependencies.clone()))
                .collect(),
            requirements: self.requirements.clone(),
            recovery_requirements: self
                .recovery_requirements
                .iter()
                .filter(|requirement| selected.contains(&requirement.consumer))
                .cloned()
                .collect(),
            boundary_relationships,
            control_connections: self
                .control_connections
                .iter()
                .filter(|(from, to)| selected.contains(from) && selected.contains(to))
                .cloned()
                .collect(),
            subscriptions: self
                .subscriptions
                .iter()
                .filter(|(_, to)| selected.contains(to))
                .cloned()
                .collect(),
            readiness_required: self
                .readiness_required
                .intersection(&selected)
                .cloned()
                .collect(),
            component_resources: self
                .component_resources
                .iter()
                .filter(|(id, _)| selected.contains(*id))
                .map(|(id, resources)| (id.clone(), resources.clone()))
                .collect(),
            component_plugins: self
                .component_plugins
                .iter()
                .filter(|(id, _)| selected.contains(*id))
                .map(|(id, plugin)| (id.clone(), plugin.clone()))
                .collect(),
        })
    }
}
