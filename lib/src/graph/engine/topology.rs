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
use crate::application::supplied::is_supplied;
use crate::graph::component_type::ContractType;
use drasi_contracts::{FlowSettings, StartsFrom};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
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
pub enum ComponentConstruction {
    Factory(ComponentSpecification),
    External { binding: BindingToken },
}

impl ComponentConstruction {
    /// Whether the program built the object itself, so that the graph can never build
    /// another one.
    pub(crate) fn is_supplied(&self) -> bool {
        match self {
            Self::Factory(specification) => is_supplied(&specification.implementation),
            Self::External { .. } => true,
        }
    }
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
    pub construction: ComponentConstruction,
}

impl DesiredComponent {
    /// The declaration of a component that the component type of its type builds. The graph waits
    /// for a component type that it does not have.
    pub fn declaration(name: ComponentName, specification: ComponentSpecification) -> Self {
        Self {
            name,
            descriptor: specification.descriptor.clone(),
            role: specification.role,
            completion: specification.completion,
            streams: BTreeMap::new(),
            lifecycle: LifecyclePolicy::default(),
            construction: ComponentConstruction::Factory(specification),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredRelationship {
    pub definition: EdgeDefinition,
    pub policy: RelationshipPolicy,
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
    /// Dependent resource -> required resource and its expected role.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>>,
    /// Unbound links are explicit. Required links wait for endpoint declarations;
    /// optional orphan links remain disconnected until explicitly rebound.
    pub boundary_relationships: Vec<DesiredRelationship>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub component_resources: BTreeMap<ComponentId, BTreeSet<ResourceId>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub component_plugins: BTreeMap<ComponentId, PluginIdentity>,
    /// What each component's entry names that the graph does not have yet
    /// (`lib/spec/graph_topology.qnt`, T2): the component is built and does
    /// not start until a request resolves it. Configuration management
    /// derives it from its record when it gives the topology to the graph;
    /// it is never stored here.
    #[serde(skip)]
    pub awaiting: BTreeMap<ComponentId, BTreeSet<AwaitedPart>>,
    /// The beginning of the data of each component, when its record has one. A store on disk
    /// has it beside the data, and data with another beginning is not read (G6, P10).
    /// Configuration management derives it from its record; it is never stored here.
    #[serde(skip)]
    pub(crate) beginnings: BTreeMap<ComponentId, crate::graph::made_with::Beginning>,
    /// The log of a logged graph; none for a memory graph (M1). Configuration management
    /// derives it from the `graph` of its definition; it is never stored here.
    #[serde(skip)]
    pub(crate) log: Option<LogOfGraph>,
}

/// Where a logged graph has its log, and with it the data of every component (M1, L1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogOfGraph {
    /// The state store. No component names it, and every component uses it.
    pub(crate) store: ResourceId,
    /// L2: how many steps the store may be behind the graph.
    pub(crate) steps_behind: usize,
}

impl LogOfGraph {
    /// The name by which the definition declares the store.
    pub(crate) fn store_name(&self) -> &str {
        crate::graph::component_type::declared_name(&self.store)
    }
}

/// A part a component's entry names that the graph does not have: a
/// producer or bootstrap provider by its name as written, or the OUT port of a
/// producer that has no such port.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AwaitedPart {
    /// A component no component of the graph is named. The component
    /// cannot start.
    Component(ComponentName),
    /// An OUT port of a component that the graph has, which that component does not
    /// have. The component that reads it cannot start.
    Port {
        /// The producer.
        producer: ComponentId,
        /// The port as the input names it; none when the input names no port.
        port: Option<String>,
        /// Why the connection does not fit.
        reason: String,
    },
}

impl AwaitedPart {
    /// The same as the definition names it. `name_of` says the name of a component of the graph.
    pub(crate) fn by_name<'a>(
        &self,
        name_of: impl FnOnce(&ComponentId) -> Option<&'a ComponentName>,
    ) -> Option<Awaited> {
        let (name, port) = match self {
            Self::Component(name) => (name, None),
            Self::Port { producer, port, .. } => (name_of(producer)?, port.clone()),
        };
        let name = name.clone();
        Some(Awaited { name, port })
    }
}

/// What a component waits for, as its definition names it: the graph has no component of this name,
/// or it has one without the OUT port (T2, P7). Each question whether a reader waits for a sender
/// goes through [`Self::is`]: a sender without the port is as absent as one that is not there, and
/// the inputs of the reader are the same when it is back (P5, K2).
#[derive(Debug)]
pub(crate) struct Awaited {
    name: ComponentName,
    /// The port that is missing. None when the component is, and for an input that names no port.
    port: Option<String>,
}

impl Awaited {
    /// Whether it is this OUT port of the component of this name. A bootstrap provider has no port.
    pub(crate) fn is(&self, name: &str, port: Option<&str>) -> bool {
        let missing = self.port.as_deref();
        self.name.as_str() == name && (missing.is_none() || missing == port)
    }
}

fn instance_graph_id() -> String {
    crate::graph::instance::components::INSTANCE_GRAPH_ID.into()
}

/// The component types that a graph can build, by kind.
#[derive(Default, Clone)]
pub struct ComponentTypeRegistry {
    pub(super) component_types: BTreeMap<ImplementationIdentity, Arc<dyn TypeDescription>>,
}

impl ComponentTypeRegistry {
    /// Checks that the component type's kind is written `<publisher>.<role>/<name>`
    /// and names the role the component type declares.
    fn check_kind(component_type: &dyn TypeDescription) -> GraphResult<()> {
        let descriptor = component_type.descriptor();
        descriptor
            .implementation
            .kind_as(descriptor.role)
            .map(|_| ())
            .map_err(|error| topology(format!("invalid component kind: {error}")))
    }

    pub(crate) fn merge(&mut self, other: Self) -> GraphResult<()> {
        for (identity, component_type) in other.component_types {
            if let Some(existing) = self.component_types.get(&identity) {
                if !Arc::ptr_eq(existing, &component_type) {
                    return Err(topology("component type identity has conflicting bindings"));
                }
            } else {
                self.component_types.insert(identity, component_type);
            }
        }
        Ok(())
    }

    pub(crate) fn get(
        &self,
        implementation: &ImplementationIdentity,
    ) -> Option<&Arc<dyn TypeDescription>> {
        self.component_types.get(implementation)
    }

    /// Every registered component type with its implementation identity.
    pub(crate) fn implementations(
        &self,
    ) -> impl Iterator<Item = (&ImplementationIdentity, &Arc<dyn TypeDescription>)> {
        self.component_types.iter()
    }

    /// Resolve a named component type only when the requested identity is unambiguous.
    /// An omitted version never means "choose the first/latest loaded version", and never
    /// the type of an object that the program supplied, which is of one component only.
    pub(crate) fn get_by_name(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> GraphResult<&Arc<dyn TypeDescription>> {
        let mut matches = self.component_types.iter().filter(|(identity, _)| {
            identity.name.as_ref() == name
                && version.map_or_else(
                    || !is_supplied(identity),
                    |version| identity.version.as_ref() == version,
                )
        });
        let (_, component_type) = matches.next().ok_or_else(|| {
            topology(format!(
                "component type '{name}'{} is not registered",
                version
                    .map(|version| format!(" version '{version}'"))
                    .unwrap_or_default()
            ))
        })?;
        if matches.next().is_some() {
            return Err(topology(format!(
                "component type '{name}' has multiple matching implementations; specify a unique version or use a full implementation identity"
            )));
        }
        Ok(component_type)
    }

    /// Adds a component type of the component contract.
    ///
    /// # Errors
    ///
    /// Returns an error for a kind of the wrong form or of another role, for settings with a
    /// wrong description, and for a kind that the registry has.
    pub fn register(
        &mut self,
        component: drasi_contracts::contract::ComponentType,
    ) -> GraphResult<()> {
        let component_type = ContractType::new(component, None)
            .map_err(|error| GraphError::topology_cause("invalid component type", error))?;
        self.insert(Arc::new(component_type))
    }

    pub(crate) fn insert(&mut self, component_type: Arc<dyn TypeDescription>) -> GraphResult<()> {
        Self::check_kind(component_type.as_ref())?;
        let id = component_type.descriptor().implementation.clone();
        if self.component_types.contains_key(&id) {
            return Err(topology("duplicate component implementation"));
        }
        self.component_types.insert(id, component_type);
        Ok(())
    }

    /// Takes the type of an object that the program supplied out again.
    pub(crate) fn remove(&mut self, implementation: &ImplementationIdentity) {
        self.component_types.remove(implementation);
    }
}

/// Components of a configuration that the graph does not have yet, because another component has
/// their name, and every connection of each. What a log has of them stays there (LG2).
#[derive(Default, Clone)]
pub(crate) struct ComesLater {
    pub(crate) nodes: Vec<DesiredComponent>,
    pub(crate) edges: Vec<EdgeDefinition>,
}

#[derive(Default)]
pub struct TopologyBindings {
    pub component_types: ComponentTypeRegistry,
    pub resources: BTreeMap<ResourceId, ResourceHandle>,
    /// Constructed after dependencies are available and old owners are released.
    /// An ID cannot also have an already constructed resource binding.
    pub resource_constructors: BTreeMap<ResourceId, Arc<dyn ResourceConstructor>>,
    pub defer_activation: bool,
    /// Management has durably accepted these declarations. Resolve missing
    /// component types and invalid component configuration as node creation outcomes.
    /// Queue new component creation on the controller after committing the graph,
    /// so initializers cannot block the configuration owner's next acceptance.
    #[doc(hidden)]
    pub deferred_management_validation: bool,
}

impl DesiredTopology {
    pub(crate) fn is_provider(&self, id: &ComponentId) -> bool {
        let mut components = self.components.iter();
        let component = components.find(|node| node.descriptor.id() == id);
        component.is_some_and(|node| node.role == ComponentRole::BootstrapProvider)
    }

    /// The components that `component` reads now. A bootstrap provider is no sender (K2).
    pub(crate) fn senders_of(&self, component: &ComponentId) -> BTreeSet<&ComponentId> {
        let edges = self.relationships.iter().map(|edge| &edge.definition);
        let its = edges.filter(|edge| edge.to.component == *component);
        let senders = its.map(|edge| &edge.from.component);
        senders.filter(|id| !self.is_provider(id)).collect()
    }

    /// The outputs that `component` reads, each with the port that reads it and its stream;
    /// `None` while an output has no declared stream. A bootstrap provider is no producer.
    pub(super) fn inputs_of(
        &self,
        component: &ComponentId,
    ) -> Option<BTreeSet<(&PortId, &Endpoint, &StreamId)>> {
        let edges = self
            .relationships
            .iter()
            .chain(&self.boundary_relationships);
        let mut inputs = BTreeSet::new();
        for edge in edges.map(|edge| &edge.definition) {
            if &edge.to.component != component {
                continue;
            }
            let producer = self
                .components
                .iter()
                .find(|node| node.descriptor.id() == &edge.from.component);
            let provides = producer.is_some_and(|node| {
                node.descriptor
                    .ports()
                    .iter()
                    .any(|port| port.id() == &edge.from.port && port.kind() == PortKind::Bootstrap)
            });
            if !provides {
                let stream = producer?.streams.get(&edge.from.port)?;
                inputs.insert((&edge.to.port, &edge.from, stream));
            }
        }
        Some(inputs)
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
                edge.policy.orphan_permitted
                    || known.contains(&edge.definition.from.component)
                        && known.contains(&edge.definition.to.component)
            });
        self.relationships = bound;
        self.boundary_relationships.extend(pending);
        let mut waiting = Vec::new();
        for edge in std::mem::take(&mut self.boundary_relationships) {
            if !edge.policy.orphan_permitted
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
        let of_the_log = self
            .log
            .as_ref()
            .is_some_and(|log| affected.contains(&log.store));
        self.components
            .iter()
            .filter_map(|node| {
                if of_the_log {
                    return Some(node.descriptor.id().clone());
                }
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

    pub(crate) fn has_component(&self, id: &ComponentId) -> bool {
        self.components.iter().any(|it| it.descriptor.id() == id)
    }

    /// Whether both have the resource, and have it the same.
    pub(crate) fn has_as(&self, other: &Self, id: &ResourceId) -> bool {
        let of = |topology: &Self| {
            let resource = topology.resources.iter().find(|it| it.id == *id)?;
            let configuration = topology.resource_configurations.get(id).cloned();
            let dependencies = topology.resource_dependencies.get(id).cloned();
            Some((resource.clone(), configuration, dependencies))
        };
        let its = of(self);
        its.is_some() && its == of(other)
    }

    /// Takes the components `ids` out, which come later. Each one that reads them waits (T2).
    pub(crate) fn holds_back(&mut self, ids: &BTreeSet<ComponentId>) {
        let (out, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut self.components)
            .into_iter()
            .partition(|node| ids.contains(node.descriptor.id()));
        self.components = stay;
        let names: BTreeMap<_, _> = out
            .iter()
            .map(|node| (node.descriptor.id(), &node.name))
            .collect();
        for id in ids {
            self.component_resources.remove(id);
            self.component_plugins.remove(id);
            self.awaiting.remove(id);
            self.beginnings.remove(id);
        }
        self.starts_without(ids);
        let mut waits_for = |reader: &ComponentId, name: &ComponentName| {
            let waits = self.awaiting.entry(reader.clone()).or_default();
            waits.insert(AwaitedPart::Component(name.clone()));
        };
        let edges = std::mem::take(&mut self.relationships);
        for edge in edges {
            let (from, to) = (
                &edge.definition.from.component,
                &edge.definition.to.component,
            );
            if ids.contains(to) {
                continue;
            }
            match names.get(from) {
                Some(name) => waits_for(to, name),
                None => self.relationships.push(edge),
            }
        }
        let waits = &mut self.boundary_relationships;
        waits.retain(|edge| !ids.contains(&edge.definition.to.component));
    }

    /// The bootstrap providers `gone` are not in the topology. A component that starts from one of
    /// them starts from none until that is there. Its edge has said that it waits.
    fn starts_without(&mut self, gone: &BTreeSet<ComponentId>) {
        for node in &mut self.components {
            let starts_from = &node.descriptor.flow().starts_from;
            if !matches!(starts_from, StartsFrom::Provider(Some(it)) if gone.contains(it)) {
                continue;
            }
            let without = |descriptor: &ComponentDescriptor| {
                let flow = FlowSettings {
                    starts_from: StartsFrom::Provider(None),
                    ..descriptor.flow().clone()
                };
                descriptor.clone().with_flow(flow)
            };
            if let ComponentConstruction::Factory(specification) = &mut node.construction {
                specification.descriptor = without(&specification.descriptor);
            }
            node.descriptor = without(&node.descriptor);
        }
    }

    /// Takes out what waits for the components `kept` of `from`, which are in the topology beside
    /// what `desired` says: each component that wants the name of one of them (T3), or another
    /// form of a resource that one of them has (P6). One that `from` has too stays as it is there,
    /// and holds its name and its resources as they do. Returns them all.
    pub(crate) fn waits_for_what_is_kept(
        &mut self,
        desired: &Self,
        from: &Self,
        kept: &BTreeSet<ComponentId>,
    ) -> BTreeSet<ComponentId> {
        let mut waiting = BTreeSet::new();
        loop {
            let stays = |id: &ComponentId| kept.contains(id) || waiting.contains(id);
            let is_held = |id: &&ResourceId| {
                let has_it = |ids| !from.component_resource_users(id).is_disjoint(ids);
                !self.has_as(desired, id) && has_it(kept)
                    || !from.has_as(desired, id) && has_it(&waiting)
            };
            let held = desired.resources.iter().map(|resource| &resource.id);
            let users = held.filter(is_held);
            let users = users.flat_map(|id| self.component_resource_users(id));
            let taken = from.components.iter();
            let taken = taken.filter(|node| stays(node.descriptor.id()));
            let taken: BTreeSet<_> = taken.map(|node| &node.name).collect();
            let named = self.components.iter();
            let named = named.filter(|node| taken.contains(&node.name));
            let wants = users.chain(named.map(|node| node.descriptor.id().clone()));
            let more: BTreeSet<ComponentId> = wants.filter(|id| !stays(id)).collect();
            if more.is_empty() {
                break;
            }
            waiting.extend(more);
        }
        let (stay, new) = waiting
            .iter()
            .cloned()
            .partition(|id| from.has_component(id));
        self.leaves_as_they_are(from, &stay);
        self.holds_back(&new);
        waiting
    }

    /// The components `ids` as [`ComesLater`] has them.
    pub(crate) fn comes_later(&self, ids: &BTreeSet<ComponentId>) -> ComesLater {
        let nodes = self.components.iter();
        let nodes = nodes.filter(|node| ids.contains(node.descriptor.id()));
        let edges = self.relationships.iter().map(|edge| &edge.definition);
        let edges = edges
            .filter(|edge| ids.contains(&edge.from.component) || ids.contains(&edge.to.component));
        ComesLater {
            nodes: nodes.cloned().collect(),
            edges: edges.cloned().collect(),
        }
    }

    /// This, and beside it the components `ids` of `parts`, which it does not have. Each resource is
    /// as it is here. One that uses nothing here uses what it uses in `parts`.
    pub(crate) fn beside(&self, parts: &Self, ids: &BTreeSet<ComponentId>) -> Self {
        let mut both = self.clone();
        let nodes = parts.components.iter();
        let nodes = nodes.filter(|node| ids.contains(node.descriptor.id()));
        both.components.extend(nodes.cloned());
        for (id, uses) in &parts.resource_dependencies {
            let its = both.resource_dependencies.entry(id.clone());
            its.or_insert_with(|| uses.clone());
        }
        both
    }

    /// Puts the components `kept` of `from` into the topology, with what their objects use
    /// and without a connection.
    pub(crate) fn keeps(&mut self, from: &Self, kept: &BTreeSet<ComponentId>) {
        let mut used = BTreeSet::new();
        for node in &from.components {
            let id = node.descriptor.id();
            if !kept.contains(id) {
                continue;
            }
            self.components.push(node.clone());
            let its = from.resources.iter().map(|resource| &resource.id);
            used.extend(
                its.filter(|it| from.component_resource_users(it).contains(id))
                    .cloned(),
            );
            if let Some(its) = from.component_resources.get(id) {
                self.component_resources.insert(id.clone(), its.clone());
            }
            if let Some(plugin) = from.component_plugins.get(id) {
                self.component_plugins.insert(id.clone(), plugin.clone());
            }
            // The data is of the life that the object has.
            if let Some(beginning) = from.beginnings.get(id) {
                self.beginnings.insert(id.clone(), beginning.clone());
            }
        }
        from.include_resource_dependencies(&mut used);
        for resource in from.resources.iter().filter(|it| used.contains(&it.id)) {
            // The object has the resource as it was.
            let id = &resource.id;
            self.resources.retain(|it| it.id != *id);
            self.resources.push(resource.clone());
            self.resource_configurations.remove(id);
            self.resource_dependencies.remove(id);
            if let Some(its) = from.resource_configurations.get(id) {
                self.resource_configurations.insert(id.clone(), its.clone());
            }
            if let Some(its) = from.resource_dependencies.get(id) {
                self.resource_dependencies.insert(id.clone(), its.clone());
            }
        }
    }

    /// The components `ids` stay as `from` has them. One whose sender is not in the topology
    /// waits for it (P5).
    pub(crate) fn leaves_as_they_are(&mut self, from: &Self, ids: &BTreeSet<ComponentId>) {
        self.components
            .retain(|it| !ids.contains(it.descriptor.id()));
        self.component_resources.retain(|id, _| !ids.contains(id));
        self.component_plugins.retain(|id, _| !ids.contains(id));
        self.awaiting.retain(|id, _| !ids.contains(id));
        self.beginnings.retain(|id, _| !ids.contains(id));
        self.keeps(from, ids);
        let waits = from.awaiting.iter().filter(|(id, _)| ids.contains(*id));
        let waits = waits.map(|(id, parts)| (id.clone(), parts.clone()));
        self.awaiting.extend(waits);
        let is_theirs = |edge: &DesiredRelationship| ids.contains(&edge.definition.to.component);
        self.relationships.retain(|edge| !is_theirs(edge));
        self.boundary_relationships.retain(|edge| !is_theirs(edge));
        for edge in from.relationships.iter().filter(|edge| is_theirs(edge)) {
            let sender = &edge.definition.from.component;
            if self.has_component(sender) {
                self.relationships.push(edge.clone());
                continue;
            }
            let mut senders = from.components.iter();
            if let Some(sender) = senders.find(|it| it.descriptor.id() == sender) {
                let waits = self.awaiting.entry(edge.definition.to.component.clone());
                let part = AwaitedPart::Component(sender.name.clone());
                waits.or_default().insert(part);
            }
        }
        let unbound = from.boundary_relationships.iter();
        let unbound = unbound.filter(|edge| is_theirs(edge)).cloned();
        self.boundary_relationships.extend(unbound);
        let gone = from.components.iter().map(|node| node.descriptor.id());
        let gone = gone.filter(|id| !self.has_component(id)).cloned().collect();
        self.starts_without(&gone);
    }

    /// Takes the component `id` out, with each resource that only it used and `other` does
    /// not have.
    pub(crate) fn remove_with_its_resources(&mut self, id: &ComponentId, other: &Self) {
        let mut used = BTreeSet::new();
        for resource in &self.resources {
            if self.component_resource_users(&resource.id).contains(id) {
                used.insert(resource.id.clone());
            }
        }
        self.include_resource_dependencies(&mut used);
        self.components.retain(|it| it.descriptor.id() != id);
        self.component_resources.remove(id);
        self.component_plugins.remove(id);
        self.awaiting.remove(id);
        self.beginnings.remove(id);
        let mut still_used = BTreeSet::new();
        for resource in &self.resources {
            let is_used = !used.contains(&resource.id)
                || other.resources.iter().any(|it| it.id == resource.id)
                || !self.component_resource_users(&resource.id).is_empty();
            if is_used {
                still_used.insert(resource.id.clone());
            }
        }
        self.include_resource_dependencies(&mut still_used);
        self.resources.retain(|it| still_used.contains(&it.id));
        self.resource_configurations
            .retain(|id, _| still_used.contains(id));
        self.resource_dependencies
            .retain(|id, _| still_used.contains(id));
    }

    pub(crate) fn include_resource_dependencies(&self, selected: &mut BTreeSet<ResourceId>) {
        resources::include_dependencies(&self.resource_dependencies, selected);
    }

    /// Validate graph structure without constructing components or requiring
    /// component types/resources to be available. Component-specific creation failures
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
        let mut builder = Graph::builder(self.graph_id.as_str());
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
                    let component_type = bindings
                        .component_types
                        .component_types
                        .get(&spec.implementation)
                        .cloned();
                    if let Some(component_type) = component_type {
                        builder =
                            builder.component(component.name.clone(), spec.clone(), component_type);
                    } else {
                        builder.components.push((
                            component.name.clone(),
                            NodeObject::Unresolved(Arc::new(component.clone())),
                        ));
                    }
                }
                ComponentConstruction::External { binding } => {
                    return Err(topology(format!(
                        "external component binding {binding} was not supplied"
                    )));
                }
            }
            builder = builder.lifecycle_policy(
                component.descriptor.id().clone(),
                component.lifecycle.clone(),
            );
            for (port, stream) in &component.streams {
                builder = builder.bind_stream(
                    Endpoint::new(component.descriptor.id().clone(), port.clone()),
                    stream.clone(),
                );
            }
        }
        for relationship in &self.relationships {
            builder = builder
                .connect(relationship.definition.clone())
                .relationship_policy(relationship.definition.clone(), relationship.policy.clone());
        }
        if !bindings.resources.is_empty() {
            return Err(topology("unused external resource binding"));
        }
        let mut graph = builder.build()?;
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
        graph.snapshot.component_resources = self.component_resources.clone();
        graph.snapshot.component_plugins = self.component_plugins.clone();
        graph.snapshot.log = self.log.clone();
        graph.snapshot.beginnings = self.beginnings.clone();
        graph.snapshot.awaiting = self
            .awaiting
            .iter()
            .filter(|(id, parts)| graph.ids.contains_key(*id) && !parts.is_empty())
            .map(|(id, parts)| (id.clone(), parts.clone()))
            .collect();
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
        for (producer, subscriber) in snapshot.data_connections() {
            let (from, to) = if direction < 0 {
                (subscriber, producer)
            } else {
                (producer, subscriber)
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
                    construction,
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
        for edge in self.edges.iter() {
            let from = selected.contains(&edge.definition.from.component);
            let to = selected.contains(&edge.definition.to.component);
            if from || to {
                if from && to {
                    relationships.push(edge.clone());
                } else {
                    boundary_relationships.push(edge.clone());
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
        resources.extend(self.log.iter().map(|log| log.store.clone()));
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
            resource_dependencies: self
                .resource_dependencies
                .iter()
                .filter(|(id, _)| resources.contains(*id))
                .map(|(id, dependencies)| (id.clone(), dependencies.clone()))
                .collect(),
            boundary_relationships,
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
            awaiting: self
                .awaiting
                .iter()
                .filter(|(id, _)| selected.contains(*id))
                .map(|(id, parts)| (id.clone(), parts.clone()))
                .collect(),
            beginnings: self
                .beginnings
                .iter()
                .filter(|(id, _)| selected.contains(*id))
                .map(|(id, beginning)| (id.clone(), beginning.clone()))
                .collect(),
            log: self.log.clone(),
        })
    }
}
