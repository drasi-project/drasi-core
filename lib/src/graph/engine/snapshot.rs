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

//! Endpoints, edges and the graph snapshot.

use super::*;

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

#[derive(Debug, Clone)]
pub struct GraphSnapshot {
    pub id: Arc<str>,
    pub revision: GraphRevision,
    pub nodes: Arc<[NodeSnapshot]>,
    pub edges: Arc<[EdgeSnapshot]>,
    pub requirements: PipeRequirements,
    pub recovery_requirements: Vec<super::super::RecoveryRequirement>,
    pub lifecycle_policies: BTreeMap<ComponentId, LifecyclePolicy>,
    pub specifications: BTreeMap<ComponentId, ComponentSpecification>,
    pub external_bindings: BTreeMap<ComponentId, BindingToken>,
    pub resources: BTreeMap<ResourceId, ResourceSpecification>,
    /// Host-supplied construction recipes. These are privileged configuration,
    /// not properties inferred from arbitrary provider objects.
    pub resource_configurations: BTreeMap<ResourceId, crate::graph::ResourceEntry>,
    pub resource_dependencies: BTreeMap<ResourceId, BTreeMap<ResourceId, ResourceRole>>,
    pub unbound_relationships: Arc<[DesiredRelationship]>,
    /// Host-declared control-only adjacency.
    pub control_connections: Arc<[(ComponentId, ComponentId)]>,
    /// Data subscriptions implemented by ordinary source/query/reaction hosts.
    pub subscriptions: Arc<[(ComponentId, ComponentId)]>,
    pub readiness_required: BTreeSet<ComponentId>,
    pub component_resources: BTreeMap<ComponentId, BTreeSet<ResourceId>>,
    pub component_plugins: BTreeMap<ComponentId, PluginIdentity>,
    /// The authored-only facts of [`DesiredComponent`], for the components
    /// that have them.
    pub component_descriptions: BTreeMap<ComponentId, String>,
    pub component_bindings: BTreeMap<ComponentId, ComponentBindings>,
    pub component_origins: BTreeMap<ComponentId, GeneratedFor>,
    pub resource_origins: BTreeMap<ResourceId, ResourceOrigin>,
}

impl GraphSnapshot {
    /// Replace the authored-only facts recorded for `component`.
    pub(in crate::graph) fn record_authored(&mut self, component: &DesiredComponent) {
        let id = component.descriptor.id();
        self.component_descriptions.remove(id);
        self.component_bindings.remove(id);
        self.component_origins.remove(id);
        if let Some(description) = &component.description {
            self.component_descriptions
                .insert(id.clone(), description.clone());
        }
        if !component.bindings.is_empty() {
            self.component_bindings
                .insert(id.clone(), component.bindings.clone());
        }
        if let Some(origin) = &component.origin {
            self.component_origins.insert(id.clone(), origin.clone());
        }
    }

    pub(in crate::graph) fn has_input_definition(&self, component: &ComponentId) -> bool {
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
