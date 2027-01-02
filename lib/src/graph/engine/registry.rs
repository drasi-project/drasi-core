// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::*;
use crate::graph::{FailurePhase, LifecycleState};

#[derive(Clone, Default)]
pub(super) struct MetadataChanges {
    changes: Arc<std::sync::Mutex<BTreeSet<ComponentId>>>,
    changed: Arc<tokio::sync::Notify>,
}

impl MetadataChanges {
    pub(super) fn lock_recover(&self) -> std::sync::MutexGuard<'_, BTreeSet<ComponentId>> {
        self.changes.lock_recover()
    }

    pub(super) fn notify(&self) {
        self.changed.notify_one();
    }

    pub(super) async fn notified(&self) {
        self.changed.notified().await;
    }
}

/// A component that is not in the graph, or not as it is accepted: others have its name, or
/// another form of a resource that it uses, and cannot leave.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HeldBack {
    /// Its name in the accepted configuration.
    pub(crate) name: String,
    pub(crate) by: BTreeSet<ComponentId>,
}

/// A coherent current publication for in-process hosts. Weak bindings avoid a
/// cycle through components that themselves hold their graph's control handle.
/// Public inspection/history continues to contain no runtime handles.
#[derive(Clone)]
pub(crate) struct GraphRegistrySnapshot {
    pub desired: Arc<GraphSnapshot>,
    pub observed: Arc<ObservedGraph>,
    /// The Running components that the data flow has not followed yet, and those that
    /// failed and that the graph still stops ([`failure_stops_due`]).
    pub(crate) flow_behind: im::OrdSet<ComponentId>,
    /// The switches and the readers of the data flow.
    pub(crate) flow: controller::FlowView,
    /// The components that the graph is about to start by itself (`canAutoStart` in
    /// `spec/component_state.qnt`). One that is not Stopped any more has begun.
    pub(crate) due_starts: im::OrdSet<ComponentId>,
    /// The components whose new object is under way or could not be built, or whose old one
    /// is not disposed (`stageDue`, `stale` and `discardDue` in `spec/unit_change.qnt`).
    pub(crate) new_objects: im::OrdMap<ComponentId, controller::NewObject>,
    /// The updates whose settings an object was given while it works, until it answers.
    pub(crate) to_answer: im::OrdMap<ComponentId, Arc<str>>,
    /// The all-or-nothing change that is open in the graph (rules 53 to 58).
    pub(crate) open_change: Option<Arc<controller::OpenChangeStatus>>,
    /// The components of the accepted configuration that wait for a removal which cannot end.
    pub(crate) held_back: Arc<BTreeMap<ComponentId, HeldBack>>,
    resources: im::OrdMap<ResourceId, specification::WeakResourceHandle>,
    /// The components that have an object.
    constructed: im::OrdSet<ComponentId>,
    component_types: im::OrdMap<ImplementationIdentity, std::sync::Weak<dyn TypeDescription>>,
}

impl GraphRegistrySnapshot {
    pub(super) fn new(
        desired: Arc<GraphSnapshot>,
        observed: Arc<ObservedGraph>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
        component_types: &BTreeMap<ImplementationIdentity, Arc<dyn TypeDescription>>,
    ) -> Self {
        Self {
            desired: desired.clone(),
            observed,
            flow: controller::FlowView::default(),
            flow_behind: im::OrdSet::new(),
            due_starts: im::OrdSet::new(),
            new_objects: im::OrdMap::new(),
            to_answer: im::OrdMap::new(),
            open_change: None,
            held_back: Arc::default(),
            constructed: im::OrdSet::new(),
            component_types: component_types
                .iter()
                .map(|(id, component_type)| (id.clone(), Arc::downgrade(component_type)))
                .collect(),
            resources: resources
                .iter()
                .map(|(id, handle)| (id.clone(), handle.downgrade()))
                .collect(),
        }
    }

    pub(crate) fn resource(&self, id: &ResourceId) -> GraphResult<ResourceHandle> {
        self.resources
            .get(id)
            .ok_or_else(|| {
                topology(format!(
                    "resource {id} is not bound in this graph publication"
                ))
            })?
            .upgrade()
            .ok_or(GraphError::StaleGeneration)
    }

    pub(crate) fn component_type(
        &self,
        implementation: &ImplementationIdentity,
    ) -> Option<Arc<dyn TypeDescription>> {
        self.component_types
            .get(implementation)
            .and_then(std::sync::Weak::upgrade)
    }

    /// Whether the component has an object.
    pub(crate) fn is_constructed(&self, id: &ComponentId) -> bool {
        self.constructed.contains(id)
    }
}

/// What the registry says of those that wait, each with the ones that it waits for.
pub(super) fn held_back(
    waiting: &BTreeMap<ComponentId, BTreeSet<ComponentId>>,
    accepted: &DesiredTopology,
) -> BTreeMap<ComponentId, HeldBack> {
    let nodes = accepted.components.iter().filter_map(|node| {
        let id = node.descriptor.id();
        let held = HeldBack {
            name: node.name.to_string(),
            by: waiting.get(id)?.clone(),
        };
        Some((id.clone(), held))
    });
    nodes.collect()
}

/// The components whose failure has a stop to come: the graph calls the hook `stop`, and
/// then the component is Failed. A step of the graph's own, so the graph is Changing (P12).
/// A stop that failed itself waits for a request.
fn failure_stops_due(observed: &ObservedGraph) -> impl Iterator<Item = ComponentId> + '_ {
    let stopping = observed.components.iter().filter(|(_, node)| {
        let phase = node.failure.as_ref().map(|failure| failure.phase);
        node.state() == LifecycleState::Stopping
            && matches!(
                phase,
                Some(FailurePhase::Creation | FailurePhase::Activation | FailurePhase::Processing)
            )
    });
    stopping.map(|(id, _)| id.clone())
}

pub(super) fn publish(graph: &Graph) {
    let changed = std::mem::take(&mut *graph.metadata_changes.lock_recover());
    let desired = graph.desired.borrow().clone();
    let observed = graph.observed();
    graph.observability.telemetry.publish_components(&observed);
    let previous = graph.registry.borrow().clone();
    graph.data_flow.tells_who_is_failed(&observed.components);
    let mut flow_behind = graph.data_flow.behind(&observed);
    flow_behind.extend(failure_stops_due(&observed));
    let mut next = if !Arc::ptr_eq(&previous.desired, &desired) {
        let mut next = GraphRegistrySnapshot::new(
            desired,
            observed,
            &graph.resource_handles,
            &graph.component_types,
        );
        let ids = graph.ids.iter();
        next.constructed = ids
            .filter(|(_, index)| graph.components[**index].is_constructed())
            .map(|(id, _)| id.clone())
            .collect();
        next
    } else {
        let mut next = (*previous).clone();
        next.observed = observed.clone();
        for id in changed {
            if let Some(index) = graph.ids.get(&id) {
                let slot = &graph.components[*index];
                if slot.is_constructed() {
                    next.constructed.insert(id);
                } else {
                    next.constructed.remove(&id);
                }
            } else {
                next.constructed.remove(&id);
            }
        }
        for change in previous.observed.resources.diff(&observed.resources) {
            let id = match change {
                im::ordmap::DiffItem::Add(id, _) | im::ordmap::DiffItem::Remove(id, _) => id,
                im::ordmap::DiffItem::Update { new: (id, _), .. } => id,
            };
            match graph.resource_handles.get(id) {
                Some(handle) => {
                    next.resources.insert(id.clone(), handle.downgrade());
                }
                None => {
                    next.resources.remove(id);
                }
            }
        }
        next
    };
    next.flow_behind = flow_behind;
    next.flow = graph.data_flow.view();
    next.due_starts = graph.due_starts.clone();
    next.new_objects = graph.new_objects.clone();
    next.to_answer = graph.to_answer.clone();
    next.open_change = graph.open_change.clone();
    next.held_back = graph.held_back.clone();
    graph.registry.send_replace(Arc::new(next));
}

pub(super) fn publish_observed(
    registry: &watch::Sender<Arc<GraphRegistrySnapshot>>,
    observed: Arc<ObservedGraph>,
) {
    registry.send_modify(|current| {
        let mut next = (**current).clone();
        next.observed = observed;
        // The graph has ended, so it has no step to take.
        next.flow_behind = im::OrdSet::new();
        next.due_starts = im::OrdSet::new();
        next.new_objects = im::OrdMap::new();
        next.to_answer = im::OrdMap::new();
        next.open_change = None;
        *current = Arc::new(next);
    });
}

impl GraphControl {
    pub(crate) fn registry_snapshot(&self) -> Arc<GraphRegistrySnapshot> {
        self.registry.borrow().clone()
    }

    pub(crate) fn subscribe_registry(&self) -> watch::Receiver<Arc<GraphRegistrySnapshot>> {
        self.registry.clone()
    }
}

#[cfg(test)]
mod tests;
