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

//! The removals that cannot end by themselves.
//!
//! The graph calls a `stop` or a `dispose` that failed again only while the failure can pass
//! and its retries are not used up (P8). After that the component stays, stalled, until a
//! request (`requestCleanupAgain` in `spec/component_state.qnt`), and it holds nothing else
//! back: the rest of the change that removes it goes on, and so does each later change. It has
//! no connection any more. It has its name and the resources of its object, so only what wants
//! that name or another form of such a resource waits for it.

use super::*;

/// Whether the graph calls the `stop` or the `dispose` of the component that failed no more
/// by itself, and nobody asks for it.
pub(in crate::graph::engine::controller) fn is_stalled(graph: &Graph, id: &ComponentId) -> bool {
    let observed = graph.observed();
    let node = observed.components.get(id);
    node.is_some_and(|node| node.clean_up_failed() && !observed.own_retry_due(node))
        && !graph.retry_requests.lock_recover().contains(id)
}

/// Whether the `stop` of the component has not returned: it runs, or it has failed. A reader has
/// its place at the earlier sender until then (G5), so a connection to another one is not refused:
/// it comes after that ([`connects_after_a_stop`]).
pub(in crate::graph::engine::controller) fn is_stopping(graph: &Graph, id: &ComponentId) -> bool {
    let observed = graph.observed();
    let node = observed.components.get(id);
    node.is_some_and(|node| node.state() == crate::graph::LifecycleState::Stopping)
}

/// Makes the connections of each reader that got another sender while its `stop` had not returned.
pub(in crate::graph::engine::controller) fn connects_after_a_stop(graph: &mut Graph) {
    let observed = graph.observed();
    let late: Vec<_> = graph
        .snapshot
        .edges
        .iter()
        .filter(|edge| {
            let made = observed.relationships.get(&edge.definition);
            let to = &edge.definition.to.component;
            let reader = observed.components.get(to);
            made.is_some_and(|it| it.binding == BindingState::Declared)
                && reader.is_some_and(|it| it.realization == RealizationState::Created)
                && !is_stopping(graph, to)
                && !is_of_the_new_object(graph, &edge.definition)
        })
        .cloned()
        .collect();
    if late.is_empty() {
        return;
    }
    follow_graph(graph);
    for edge in late {
        if let Err(error) = super::super::bind(graph, &edge) {
            let failed = failure(error, FailurePhase::Binding);
            super::super::record_refused_connection(graph, &edge.definition, &failed);
        }
    }
}

impl Operations {
    /// The updates that the objects of these components have still to get in place, without those
    /// of the open change. A removal can have ended such an update in the store, and the component
    /// has not left.
    pub(in crate::graph::engine::controller) fn owed_updates(
        &self,
        graph: &Graph,
        nodes: &[DesiredComponent],
    ) -> BTreeMap<ComponentId, ComponentUpdateExecution> {
        let owed = nodes.iter().filter_map(|node| {
            let id = node.descriptor.id();
            let owed = graph.components[*graph.ids.get(id)?].owed_update()?;
            let ComponentConstruction::Factory(settings) = &node.construction else {
                return None;
            };
            let is_due = *settings == *owed.proposed && !self.is_changed_by_the_open_change(id);
            is_due.then(|| (id.clone(), owed))
        });
        owed.collect()
    }

    /// Puts each component of `current` that `target` does not have, and that is stalled,
    /// into `target`, and returns them. `erases` are the removals that erase.
    pub(in crate::graph::engine::controller) fn keeps_removals(
        &mut self,
        graph: &Graph,
        current: &DesiredTopology,
        target: &mut DesiredTopology,
        erases: &mut BTreeSet<ComponentId>,
    ) -> BTreeSet<ComponentId> {
        let nodes = current.components.iter().map(|node| node.descriptor.id());
        let leaves: Vec<_> = nodes.filter(|id| !target.has_component(id)).collect();
        let kept: BTreeSet<ComponentId> = leaves
            .iter()
            .filter(|id| is_stalled(graph, id))
            .map(|id| (*id).clone())
            .collect();
        for id in leaves {
            if self.kept.get(id).is_some_and(|erased| *erased) {
                erases.insert(id.clone());
            }
        }
        let known = std::mem::take(&mut self.kept).into_iter();
        self.kept = known
            .filter(|(id, _)| target.has_component(id) && graph.ids.contains_key(id))
            .chain(kept.iter().map(|id| (id.clone(), erases.contains(id))))
            .collect();
        self.leaving.extend(kept.iter().cloned());
        target.keeps(current, &kept);
        erases.retain(|id| !kept.contains(id));
        kept
    }
}
