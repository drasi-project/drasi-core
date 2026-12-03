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

use crate::graph::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// A registered root graph and the component ownership path to a nested graph.
/// Names in separate graphs never alias, even when graph/component IDs repeat.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphScope {
    /// The root graph's ID.
    pub root_graph: Arc<str>,
    /// The owning components from the root down to the nested graph; empty
    /// for the root graph itself.
    pub owners: Vec<ComponentId>,
}

impl GraphScope {
    /// Returns the scope of a root graph.
    pub fn root(graph: impl Into<Arc<str>>) -> Self {
        Self {
            root_graph: graph.into(),
            owners: Vec::new(),
        }
    }

    /// Returns the scope of the graph that `owner`, a component of this
    /// scope, owns.
    pub fn nested(&self, owner: ComponentId) -> Self {
        let mut scope = self.clone();
        scope.owners.push(owner);
        scope
    }

    /// Returns `entity` qualified by this scope.
    pub fn entity(&self, entity: GraphEntityId) -> ScopedGraphEntityId {
        ScopedGraphEntityId {
            scope: self.clone(),
            entity,
        }
    }
}

/// An entity identity qualified by its graph scope.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopedGraphEntityId {
    /// The graph the entity belongs to.
    pub scope: GraphScope,
    /// The entity within that graph.
    pub entity: GraphEntityId,
}

/// The component that owns a nested graph scope.
#[derive(Debug, Clone)]
pub struct GraphScopeOwner {
    /// The owning component.
    pub component: ScopedGraphEntityId,
    /// The owning component's generation.
    pub generation: ComponentGeneration,
}

/// One graph scope's owner and coherent topology.
#[derive(Debug, Clone)]
pub struct GraphScopeSnapshot {
    /// `None` denotes a graph registered directly with the DrasiLib instance.
    pub owner: Option<GraphScopeOwner>,
    /// The graph's entities and links from one publication.
    pub topology: GraphTopology,
}

/// A link between two scoped entities, possibly across scopes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopedGraphEntityLink {
    /// The dependent or upstream entity.
    pub from: ScopedGraphEntityId,
    /// The dependency or downstream entity.
    pub to: ScopedGraphEntityId,
    /// The link's kind.
    pub kind: GraphEntityLinkKind,
}

/// An instance-wide view of the host-visible graph scopes, including query
/// execution graphs, returned by [`crate::DrasiLib::inspect_inventory`].
/// Membership comes exclusively from graph-owned instances.
/// Each scope is a coherent publication; this is not a transaction across graphs.
/// No runtime handles, resolved credentials or construction recipes are retained.
#[derive(Debug, Clone)]
pub struct GraphInventory {
    /// The instance's ID.
    pub instance_id: Arc<str>,
    /// Each graph scope's coherent snapshot.
    pub scopes: BTreeMap<GraphScope, GraphScopeSnapshot>,
    /// Includes local topology links and exact host-known cross-scope references.
    pub links: BTreeSet<ScopedGraphEntityLink>,
}

impl GraphInventory {
    pub(crate) fn new(instance_id: impl Into<Arc<str>>) -> Self {
        Self {
            instance_id: instance_id.into(),
            scopes: BTreeMap::new(),
            links: BTreeSet::new(),
        }
    }

    /// Returns every entity of every scope, qualified by its scope.
    pub fn entities(&self) -> impl Iterator<Item = (ScopedGraphEntityId, &GraphEntity)> {
        self.scopes.iter().flat_map(|(scope, snapshot)| {
            snapshot
                .topology
                .nodes
                .iter()
                .map(move |(id, entity)| (scope.entity(id.clone()), entity))
        })
    }

    /// Returns the dependency links from `dependent`.
    pub fn dependencies<'a>(
        &'a self,
        dependent: &'a ScopedGraphEntityId,
    ) -> impl Iterator<Item = &'a ScopedGraphEntityLink> {
        self.links
            .iter()
            .filter(move |link| &link.from == dependent && link.kind.is_dependency())
    }

    /// Returns the dependency links to `dependency`.
    pub fn dependents<'a>(
        &'a self,
        dependency: &'a ScopedGraphEntityId,
    ) -> impl Iterator<Item = &'a ScopedGraphEntityLink> {
        self.links
            .iter()
            .filter(move |link| &link.to == dependency && link.kind.is_dependency())
    }

    /// Returns the components, in every scope, that come from this plugin version.
    pub fn plugin_dependents(&self, plugin: &PluginIdentity) -> BTreeSet<ScopedGraphEntityId> {
        self.links
            .iter()
            .filter(|link| {
                link.kind == GraphEntityLinkKind::DependsOnPlugin
                    && link.to.entity == GraphEntityId::Plugin(plugin.clone())
            })
            .map(|link| link.from.clone())
            .collect()
    }

    /// Returns the distinct components, across all represented versions and
    /// scopes, that come from this plugin.
    pub fn plugin_family_dependents(&self, plugin_id: &str) -> BTreeSet<ScopedGraphEntityId> {
        let family = GraphEntityId::PluginFamily(Arc::from(plugin_id));
        let versions: BTreeSet<_> = self
            .links
            .iter()
            .filter(|link| {
                link.kind == GraphEntityLinkKind::VersionOfPlugin && link.to.entity == family
            })
            .map(|link| link.from.clone())
            .collect();
        self.links
            .iter()
            .filter(|link| {
                link.kind == GraphEntityLinkKind::DependsOnPlugin && versions.contains(&link.to)
            })
            .map(|link| link.from.clone())
            .collect()
    }

    pub(crate) fn insert(
        &mut self,
        scope: GraphScope,
        owner: Option<GraphScopeOwner>,
        topology: GraphTopology,
    ) -> GraphResult<()> {
        if self.scopes.contains_key(&scope) {
            return Err(GraphError::Topology {
                reason: "duplicate computation inventory scope".into(),
            });
        }
        self.links
            .extend(topology.links.iter().map(|link| ScopedGraphEntityLink {
                from: scope.entity(link.from.clone()),
                to: scope.entity(link.to.clone()),
                kind: link.kind.clone(),
            }));
        self.scopes
            .insert(scope, GraphScopeSnapshot { owner, topology });
        Ok(())
    }
}
