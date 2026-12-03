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

use std::sync::{Arc, Weak};
use tokio::sync::RwLock;

use crate::{
    component_events::{ComponentEvent, ComponentEventBroadcastReceiver, ComponentStatus},
    graph::{runtime::Runtime, GraphEntityId, GraphInspector},
    ComponentId, ComponentName,
};

use super::{ComponentNode, GraphSnapshot, RelationshipKind};

/// A read-only view of an instance's component graph and event history.
///
/// This handle owns no topology, component instances or lifecycle state, and
/// holds only weak references: once the instance is dropped, its methods
/// return [`crate::DrasiError::InvalidState`]. Component state is derived from
/// one coherent registry publication; the instance root reflects DrasiLib's
/// running flag, not aggregate readiness. Obtain it from
/// [`crate::DrasiLib::component_graph`]; change the graph through DrasiLib
/// operations or [`crate::DrasiLib::graph_control`] instead.
#[derive(Clone)]
pub struct ComponentGraphView {
    runtime: Weak<Runtime>,
    running: Weak<RwLock<bool>>,
}

impl ComponentGraphView {
    pub(crate) fn from_runtime(runtime: &Arc<Runtime>, running: &Arc<RwLock<bool>>) -> Self {
        Self {
            runtime: Arc::downgrade(runtime),
            running: Arc::downgrade(running),
        }
    }

    fn runtime(&self) -> crate::error::Result<Arc<Runtime>> {
        self.runtime
            .upgrade()
            .ok_or_else(|| crate::DrasiError::invalid_state("instance runtime was dropped"))
    }

    /// Returns a snapshot of the component graph: the instance root, every
    /// component and their relationships.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidState`] if the instance was
    /// dropped, or an error if the graph state cannot be read.
    pub async fn snapshot(&self) -> crate::error::Result<GraphSnapshot> {
        let runtime = self.runtime()?;
        let running = self
            .running
            .upgrade()
            .ok_or_else(|| crate::DrasiError::invalid_state("instance lifecycle was dropped"))?;
        let status = if *running.read().await {
            ComponentStatus::Running
        } else {
            ComponentStatus::Stopped
        };
        Ok(runtime.graph_snapshot(status).await?)
    }

    /// Returns the retained events of the component with this UUID, oldest first.
    ///
    /// An unknown UUID yields an empty list.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidState`] if the instance was dropped.
    pub async fn get_events_by_id(
        &self,
        id: &ComponentId,
    ) -> crate::error::Result<Vec<ComponentEvent>> {
        Ok(self.runtime()?.component_events(id).await)
    }

    /// Returns the retained events of every component, sorted by timestamp.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidState`] if the instance was dropped.
    pub async fn all_events(&self) -> crate::error::Result<Vec<ComponentEvent>> {
        Ok(self.runtime()?.events(None).await)
    }

    /// Subscribes to every component event published from now on.
    ///
    /// Same as [`crate::DrasiLib::subscribe_all_component_events`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidState`] if the instance was dropped.
    pub fn subscribe(&self) -> crate::error::Result<ComponentEventBroadcastReceiver> {
        Ok(self.runtime()?.event_sender().subscribe())
    }

    /// Returns an inspector over the instance's graph.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance was dropped or its graph is not available.
    pub fn inspector(&self) -> crate::error::Result<GraphInspector> {
        Ok(self.runtime()?.inspector()?)
    }
}

impl GraphSnapshot {
    /// Returns the node of this entity (a component, the instance root or
    /// another inspection-only entity), if present.
    pub fn get_entity(&self, id: &GraphEntityId) -> Option<&ComponentNode> {
        self.nodes.iter().find(|node| &node.id == id)
    }

    /// Returns the node of the component with this UUID, if present.
    pub fn get_component_by_id(&self, id: &ComponentId) -> Option<&ComponentNode> {
        self.get_entity(&GraphEntityId::Component(id.clone()))
    }

    /// Returns the node of the component with this name, if present.
    pub fn get_component_by_name(&self, name: &ComponentName) -> Option<&ComponentNode> {
        self.nodes
            .iter()
            .find(|node| node.id.component_id().is_some() && node.name.as_ref() == Some(name))
    }

    /// Returns whether a component with this name is present.
    pub fn contains_by_name(&self, name: &ComponentName) -> bool {
        self.get_component_by_name(name).is_some()
    }

    /// Returns the components that the component with this UUID feeds.
    pub fn get_dependents_by_id(&self, id: &ComponentId) -> Vec<&ComponentNode> {
        self.get_neighbors(
            &GraphEntityId::Component(id.clone()),
            &RelationshipKind::Feeds,
        )
    }

    /// Returns the components that the component with this name feeds, or
    /// `None` if no component has this name.
    pub fn get_dependents_by_name(&self, name: &ComponentName) -> Option<Vec<&ComponentNode>> {
        Some(self.get_neighbors(
            &self.get_component_by_name(name)?.id,
            &RelationshipKind::Feeds,
        ))
    }

    /// Returns the components that the component with this UUID subscribes to.
    pub fn get_dependencies_by_id(&self, id: &ComponentId) -> Vec<&ComponentNode> {
        self.get_neighbors(
            &GraphEntityId::Component(id.clone()),
            &RelationshipKind::SubscribesTo,
        )
    }

    /// Returns the components that the component with this name subscribes
    /// to, or `None` if no component has this name.
    pub fn get_dependencies_by_name(&self, name: &ComponentName) -> Option<Vec<&ComponentNode>> {
        Some(self.get_neighbors(
            &self.get_component_by_name(name)?.id,
            &RelationshipKind::SubscribesTo,
        ))
    }

    /// Returns the targets of this entity's outgoing edges of one relationship kind.
    pub fn get_neighbors(
        &self,
        id: &GraphEntityId,
        relationship: &RelationshipKind,
    ) -> Vec<&ComponentNode> {
        self.edges
            .iter()
            .filter(|edge| &edge.from == id && &edge.relationship == relationship)
            .filter_map(|edge| self.get_entity(&edge.to))
            .collect()
    }
}
