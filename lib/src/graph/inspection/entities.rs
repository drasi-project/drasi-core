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

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::graph::{
    ComponentId, ConfigurationValue, GraphRevision, GraphSnapshot, ImplementationIdentity,
    NodeSnapshot, ObservedComponent, ObservedGraph, ObservedResource, PluginIdentity, ResourceId,
    ResourceSpecification,
};

/// The identity of an entity in one graph's inspection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum GraphEntityId {
    /// A graph component.
    Component(ComponentId),
    /// A graph resource.
    Resource(ResourceId),
    /// A particular plugin ID/version pair.
    Plugin(PluginIdentity),
    /// A plugin across all its versions, by plugin ID.
    PluginFamily(Arc<str>),
}

pub(in crate::graph) fn encode_entity_key(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

impl GraphEntityId {
    /// Returns the entity's stable, collision-free graph-as-data key. Each identifier is encoded
    /// separately, so delimiters in user identifiers cannot alias another entity.
    /// Component keys are exactly their UUIDs. Other entity kinds are namespaced.
    pub fn key(&self) -> String {
        match self {
            Self::Component(id) => id.as_str().to_owned(),
            Self::Resource(id) => format!("resource:{}", encode_entity_key(id.as_str())),
            Self::Plugin(identity) => format!(
                "v1:plugin:{}:{}",
                encode_entity_key(&identity.id),
                encode_entity_key(&identity.version),
            ),
            Self::PluginFamily(id) => format!("v1:plugin-family:{}", encode_entity_key(id)),
        }
    }
}

impl std::fmt::Display for GraphEntityId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.key())
    }
}

/// The kind of a [`GraphEntity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(feature = "internals")]
pub enum GraphEntityKind {
    /// A graph component.
    Component,
    /// A graph resource.
    Resource,
    /// A plugin version.
    Plugin,
    /// A plugin across its versions.
    PluginFamily,
}

/// How a component was constructed, without configuration values or component type handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentEntityConstruction {
    /// From a registered component type.
    Factory {
        /// The component type's implementation identity.
        implementation: ImplementationIdentity,
        /// The version of the configuration format.
        configuration_version: u32,
    },
    /// A preconstructed instance still needs an external binding on import.
    /// Declaring plugin provenance does not make it reconstructible.
    External,
}

/// A component in a [`GraphTopology`], with its desired and observed state.
#[derive(Debug, Clone)]
pub struct ComponentEntity {
    /// The desired node, including its complete declared port and schema interfaces.
    pub desired: NodeSnapshot,
    /// The component's kind, `<publisher>.<role>/<name>`; `None` for a
    /// component a program built without a component type. Its role is
    /// `desired.role`.
    pub kind: Option<Arc<str>>,
    /// How the component was constructed.
    pub construction: ComponentEntityConstruction,
    /// Authoritative host-observed origin, separate from the immutable descriptor.
    pub host_plugin_identity: Option<PluginIdentity>,
    /// The observed state, absent before the component is first observed.
    pub observed: Option<ObservedComponent>,
}

impl ComponentEntity {
    /// Returns the plugin the component comes from, if known.
    ///
    /// It prefers authoritative host observations, then explicit component type
    /// provenance, then the wrapped instance's descriptor. No identity is
    /// inferred from types.
    pub fn plugin_identity(&self) -> Option<&PluginIdentity> {
        self.host_plugin_identity
            .as_ref()
            .or_else(|| match &self.construction {
                ComponentEntityConstruction::Factory { implementation, .. } => implementation
                    .plugin
                    .as_ref()
                    .or_else(|| self.desired.descriptor.plugin_identity()),
                ComponentEntityConstruction::External => self.desired.descriptor.plugin_identity(),
            })
    }
}

/// A real graph resource declaration and its observation, never a synthetic
/// provider inferred from a component's Rust type or configuration values.
#[derive(Debug, Clone)]
pub struct ResourceEntity {
    /// The resource's declaration.
    pub desired: ResourceSpecification,
    /// The observed realization, if any.
    pub observed: Option<ObservedResource>,
}

/// A plugin version that components of the graph come from.
///
/// Derived from the current dependent components, not a plugin-loader inventory.
/// Different versions of the same plugin always occupy different nodes.
#[derive(Debug, Clone)]
pub struct PluginEntity {
    /// The plugin ID and version.
    pub identity: PluginIdentity,
    /// The components that come from this plugin version.
    pub dependent_components: BTreeSet<ComponentId>,
}

impl PluginEntity {
    /// Returns the number of components that come from this plugin version.
    pub fn dependent_component_count(&self) -> usize {
        self.dependent_components.len()
    }
}

/// The unversioned plugin identity shared by its currently represented versions.
/// Components are counted once across those versions, within this graph scope.
#[derive(Debug, Clone)]
pub struct PluginFamilyEntity {
    /// The plugin ID.
    pub id: Arc<str>,
    /// The represented versions.
    pub versions: BTreeSet<PluginIdentity>,
    /// The components that come from any represented version.
    pub dependent_components: BTreeSet<ComponentId>,
}

impl PluginFamilyEntity {
    /// Returns the number of represented versions.
    pub fn version_count(&self) -> usize {
        self.versions.len()
    }

    /// Returns the number of components that come from the family.
    pub fn dependent_component_count(&self) -> usize {
        self.dependent_components.len()
    }
}

/// An entity of a [`GraphTopology`].
#[derive(Debug, Clone)]
pub enum GraphEntity {
    /// A graph component.
    Component(ComponentEntity),
    /// A graph resource.
    Resource(ResourceEntity),
    /// A plugin version.
    Plugin(PluginEntity),
    /// A plugin across its versions.
    PluginFamily(PluginFamilyEntity),
}

#[cfg(feature = "internals")]
impl GraphEntity {
    /// Returns the entity's kind.
    pub fn kind(&self) -> GraphEntityKind {
        match self {
            Self::Component(_) => GraphEntityKind::Component,
            Self::Resource(_) => GraphEntityKind::Resource,
            Self::Plugin(_) => GraphEntityKind::Plugin,
            Self::PluginFamily(_) => GraphEntityKind::PluginFamily,
        }
    }
}

/// The kind of a [`GraphEntityLink`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum GraphEntityLinkKind {
    /// A declared resource, component-provider or configuration dependency.
    UsesResource,
    /// Component -> the plugin version it comes from.
    DependsOnPlugin,
    /// Plugin version -> unversioned plugin family, without lifecycle coupling.
    VersionOfPlugin,
    /// Subscriber -> producer, by a connection. Descriptive data dependency only; this
    /// does not imply required creation, activation or failure coupling.
    DependsOnData,
}

/// A directed link between two entities of a [`GraphTopology`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphEntityLink {
    /// The dependent or upstream entity.
    pub from: GraphEntityId,
    /// The dependency or downstream entity.
    pub to: GraphEntityId,
    /// The link's kind.
    pub kind: GraphEntityLinkKind,
}

/// A unified, descriptive view of one desired/observed publication. It contains
/// no live handles, resolved configuration, or inferred construction recipes.
/// Local observations retain their original failure references.
///
/// Declared connection links may reference absent components. Their identities
/// are retained rather than inventing placeholder components.
#[derive(Debug, Clone)]
pub struct GraphTopology {
    /// The graph's ID.
    pub graph_id: Arc<str>,
    /// The desired-topology revision of the publication.
    pub revision: GraphRevision,
    /// The run epoch of the publication.
    pub run_epoch: u64,
    /// Every entity, by identity.
    pub nodes: BTreeMap<GraphEntityId, GraphEntity>,
    /// Every link between entities.
    pub links: BTreeSet<GraphEntityLink>,
}

impl GraphTopology {
    /// Returns the dependency links from `dependent`.
    #[cfg(feature = "internals")]
    pub fn dependencies<'a>(
        &'a self,
        dependent: &'a GraphEntityId,
    ) -> impl Iterator<Item = &'a GraphEntityLink> {
        self.links
            .iter()
            .filter(move |link| &link.from == dependent)
    }

    /// Returns the dependency links to `dependency`.
    #[cfg(feature = "internals")]
    pub fn dependents<'a>(
        &'a self,
        dependency: &'a GraphEntityId,
    ) -> impl Iterator<Item = &'a GraphEntityLink> {
        self.links.iter().filter(move |link| &link.to == dependency)
    }

    pub(crate) fn new(desired: &GraphSnapshot, observed: &ObservedGraph) -> Self {
        let mut topology = Self {
            graph_id: desired.id.clone(),
            revision: desired.revision,
            run_epoch: observed.run_epoch,
            nodes: BTreeMap::new(),
            links: BTreeSet::new(),
        };
        let mut plugins = BTreeMap::<PluginIdentity, BTreeSet<ComponentId>>::new();
        for node in desired.nodes.iter() {
            let id = node.descriptor.id();
            let entity_id = GraphEntityId::Component(id.clone());
            let specification = desired.specifications.get(id);
            let entity = ComponentEntity {
                desired: node.clone(),
                kind: specification.map(|spec| spec.implementation.name.clone()),
                construction: specification.map_or(ComponentEntityConstruction::External, |spec| {
                    ComponentEntityConstruction::Factory {
                        implementation: spec.implementation.clone(),
                        configuration_version: spec.configuration_version,
                    }
                }),
                host_plugin_identity: desired.component_plugins.get(id).cloned(),
                observed: observed.components.get(id).cloned(),
            };
            if let Some(plugin) = entity.plugin_identity() {
                plugins
                    .entry(plugin.clone())
                    .or_default()
                    .insert(id.clone());
                topology.links.insert(GraphEntityLink {
                    from: entity_id.clone(),
                    to: GraphEntityId::Plugin(plugin.clone()),
                    kind: GraphEntityLinkKind::DependsOnPlugin,
                });
            }
            let resources = specification.into_iter().flat_map(|spec| {
                spec.dependencies.values().flatten().chain(
                    spec.configuration
                        .values()
                        .flat_map(ConfigurationValue::resources),
                )
            });
            for resource in
                resources.chain(desired.component_resources.get(id).into_iter().flatten())
            {
                topology.links.insert(GraphEntityLink {
                    from: entity_id.clone(),
                    to: GraphEntityId::Resource(resource.clone()),
                    kind: GraphEntityLinkKind::UsesResource,
                });
            }
            topology
                .nodes
                .insert(entity_id, GraphEntity::Component(entity));
        }
        for (id, resource) in &desired.resources {
            topology.nodes.insert(
                GraphEntityId::Resource(id.clone()),
                GraphEntity::Resource(ResourceEntity {
                    desired: resource.clone(),
                    observed: observed.resources.get(id).cloned(),
                }),
            );
        }
        for (id, dependencies) in &desired.resource_dependencies {
            for dependency in dependencies.keys() {
                topology.links.insert(GraphEntityLink {
                    from: GraphEntityId::Resource(id.clone()),
                    to: GraphEntityId::Resource(dependency.clone()),
                    kind: GraphEntityLinkKind::UsesResource,
                });
            }
        }
        let mut families = BTreeMap::<Arc<str>, PluginFamilyEntity>::new();
        for (identity, dependent_components) in plugins {
            let family =
                families
                    .entry(identity.id.clone())
                    .or_insert_with(|| PluginFamilyEntity {
                        id: identity.id.clone(),
                        versions: BTreeSet::new(),
                        dependent_components: BTreeSet::new(),
                    });
            family.versions.insert(identity.clone());
            family
                .dependent_components
                .extend(dependent_components.iter().cloned());
            topology.links.insert(GraphEntityLink {
                from: GraphEntityId::Plugin(identity.clone()),
                to: GraphEntityId::PluginFamily(identity.id.clone()),
                kind: GraphEntityLinkKind::VersionOfPlugin,
            });
            topology.nodes.insert(
                GraphEntityId::Plugin(identity.clone()),
                GraphEntity::Plugin(PluginEntity {
                    identity,
                    dependent_components,
                }),
            );
        }
        for (id, family) in families {
            topology.nodes.insert(
                GraphEntityId::PluginFamily(id),
                GraphEntity::PluginFamily(family),
            );
        }
        let waiting = desired.unbound_relationships.iter();
        for connection in desired.edges.iter().chain(waiting) {
            let edge = &connection.definition;
            topology.links.insert(GraphEntityLink {
                from: GraphEntityId::Component(edge.to.component.clone()),
                to: GraphEntityId::Component(edge.from.component.clone()),
                kind: GraphEntityLinkKind::DependsOnData,
            });
        }
        topology
    }
}
