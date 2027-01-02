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

//! Live additions: deferred creation and accepting new members into a running graph.

use super::*;

impl Operations {
    // INVARIANT: declared component
    #[allow(clippy::expect_used)]
    pub(super) fn defer_creation(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        waiting: Vec<crate::graph::DependencyWait>,
    ) -> CreationOutcome {
        self.pending_creation.insert(index, operation);
        let id = graph.nodes[index].descriptor.id();
        let current = graph.observed();
        // A component that waits before it has an initialized object is
        // Pending; one that waits with that object is Blocked
        // (`spec/component_state.qnt`). An object that a program supplied and
        // the graph has not initialized yet is not one.
        let built = graph.components[index]
            .take()
            .is_ok_and(|lease| lease.initialized && !lease.disposed);
        let realization = if built {
            RealizationState::Blocked
        } else {
            RealizationState::Pending
        };
        let unchanged = current.components[id].realization == realization
            && current.components[id].deferred != built
            && current.components[id].waiting_for == waiting;
        let outcome = CreationOutcome::Blocked {
            dependencies: waiting
                .iter()
                .filter_map(|dependency| match dependency {
                    crate::graph::DependencyWait::Component { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
            resources: waiting
                .iter()
                .filter_map(|dependency| match dependency {
                    crate::graph::DependencyWait::Resource { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
        };
        if !unchanged {
            update(graph, |state| {
                let node = state.components.get_mut(id).expect("declared component");
                node.realization = realization;
                node.deferred = !built;
                node.waiting_for = waiting;
                node.transition_time = Utc::now();
                if let Some(report) = &mut state.deployment {
                    let report = Arc::make_mut(report);
                    report.components.insert(id.clone(), outcome.clone());
                    report.summary = OperationSummary::CompletedWithFailures;
                }
            });
        }
        outcome
    }

    pub(super) fn advance_additions(&mut self, graph: &Graph) -> GraphResult<()> {
        let pending =
            if self.creation_dirty || self.creation_revision != Some(graph.snapshot.revision) {
                self.creation_dirty = false;
                self.creation_revision = Some(graph.snapshot.revision);
                std::mem::take(&mut self.pending_creation)
            } else {
                BTreeMap::new()
            };
        // Producers are created before their subscribers (7.7): in data order,
        // a subscriber stays pending, waiting for them, while producers it reads
        // are being created, so it is built against them. A producer waiting
        // for a dependency of its own does not hold it.
        let mut creating: BTreeSet<ComponentId> = self
            .active
            .iter()
            .filter(|(_, active)| active.operation == Operation::Create)
            .map(|(index, _)| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let position: BTreeMap<usize, usize> = graph
            .order
            .iter()
            .enumerate()
            .map(|(position, index)| (*index, position))
            .collect();
        let mut pending: Vec<(usize, Operation)> = pending.into_iter().collect();
        pending.sort_by_key(|(index, _)| (position.get(index).copied(), *index));
        for (index, operation) in pending {
            let id = graph.nodes[index].descriptor.id();
            if graph.ids.get(id) != Some(&index)
                || graph.observed().components[id].failure.is_some()
            {
                continue;
            }
            if self.active.contains_key(&index)
                || self.conflicts(&BTreeSet::from([index]), true)
                || self
                    .reconciliation
                    .as_ref()
                    .is_some_and(|reservation| reservation.components.contains(id))
            {
                self.pending_creation.insert(index, operation);
                creating.insert(id.clone());
                continue;
            }
            let waiting = absent_for_build(graph, index);
            if !waiting.is_empty() {
                self.defer_creation(graph, index, operation, waiting);
                continue;
            }
            let producers: BTreeSet<&ComponentId> = graph
                .snapshot
                .edges
                .iter()
                .map(|edge| {
                    (
                        &edge.definition.from.component,
                        &edge.definition.to.component,
                    )
                })
                .filter(|(from, to)| *to == id && *from != id && creating.contains(*from))
                .map(|(from, _)| from)
                .collect();
            if !producers.is_empty() {
                let waiting: Vec<_> = producers
                    .into_iter()
                    .map(|producer| crate::graph::DependencyWait::Component {
                        id: producer.clone(),
                    })
                    // A producer that is being built hides no absent one (W3).
                    .chain(super::dependencies::absent_parts(graph, id))
                    .collect();
                creating.insert(id.clone());
                self.pending_creation.insert(index, operation);
                let current = &graph.observed().components[id];
                if !current.build_queued() || current.waiting_for != waiting {
                    update(graph, |state| {
                        // INVARIANT: declared component
                        #[allow(clippy::expect_used)]
                        let node = state.components.get_mut(id).expect("declared component");
                        node.realization = RealizationState::Pending;
                        node.deferred = false;
                        node.waiting_for = waiting;
                        node.transition_time = Utc::now();
                    });
                }
                continue;
            }
            if let Err(error) = self.launch(graph, index, operation) {
                let failure = failure(error, FailurePhase::Creation);
                super::publish_creating_if_pending(graph, id);
                update(graph, |state| {
                    // INVARIANT: declared component; ready component
                    #[allow(clippy::expect_used)]
                    let node = state.components.get_mut(id).expect("declared component");
                    node.realization = RealizationState::CreationFailed;
                    node.failure = Some(failure);
                });
            } else {
                creating.insert(id.clone());
            }
        }
        let newly_ready: Vec<_> = graph
            .observed()
            .components
            .iter()
            .filter(|(id, node)| {
                !node.started
                    && node.failure.is_none()
                    && matches!(
                        node.lifecycle,
                        ComponentLifecycle::Starting | ComponentLifecycle::Running
                    )
                    && graph.ids.get(*id).is_some_and(|index| {
                        self.active
                            .get(index)
                            .is_some_and(|active| active.operation == Operation::Process)
                    })
                    && graph.components[graph.ids[*id]]
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire)
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !newly_ready.is_empty() {
            update(graph, |state| {
                for id in &newly_ready {
                    // INVARIANT: declared component; ready component
                    #[allow(clippy::expect_used)]
                    let node = state.components.get_mut(id).expect("ready component");
                    node.started = true;
                    node.lifecycle = ComponentLifecycle::Running;
                }
            });
        }
        let connecting = connecting(graph, self);
        let eligible = |index: &usize| {
            let id = graph.nodes[*index].descriptor.id();
            let observed = graph.observed();
            graph.ids.get(id) == Some(index)
                && observed.components[id].realization == RealizationState::Created
                && observed.components[id].failure.is_none()
                && !connecting.contains(id)
                && starts_by_itself(graph, id)
                && !self.conflicts(&BTreeSet::from([*index]), true)
                && !self.loses_a_sender(graph, *index)
                && !self.has_a_new_object_to_start(graph, *index)
                && !graph.data_flow.has_no_room(id)
                // The change that stops it starts it again at its end.
                && self.reconciliation.as_ref().is_none_or(|it| !it.components.contains(id))
                && binding_dependencies(graph, id).is_empty()
                && !awaits(graph, id)
        };
        let mut guarded: Vec<_> = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| {
                intent
                    .cancellation
                    .as_ref()
                    .is_some_and(|guard| guard.is_cancelled() || eligible(index))
            })
            .map(|(index, intent)| (*index, intent.clone()))
            .collect();
        let guarded_indices: BTreeSet<_> = guarded.iter().map(|(index, _)| *index).collect();
        // Subscribers start before their producers (7.7).
        guarded.sort_by_key(|(index, _)| {
            std::cmp::Reverse(graph.order.iter().position(|ordered| ordered == index))
        });
        // The starts that the same one asked for are one group, and the others follow in the
        // next pass.
        let next = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| intent.cancellation.is_none() && eligible(index))
            .map(|(_, intent)| intent.by)
            .next();
        let ready: BTreeSet<_> = self
            .pending_auto_start
            .iter()
            .filter(|(index, intent)| {
                intent.cancellation.is_none() && Some(intent.by) == next && eligible(index)
            })
            .map(|(index, _)| *index)
            .collect();
        self.pending_auto_start.retain(|index, _| {
            let id = graph.nodes[*index].descriptor.id();
            graph.ids.get(id) == Some(index)
                && starts_by_itself(graph, id)
                && !ready.contains(index)
                && !guarded_indices.contains(index)
        });
        for (index, intent) in guarded {
            if !intent
                .cancellation
                .as_ref()
                .is_some_and(|guard| guard.is_cancelled())
            {
                self.begin_start_with_cancellation(
                    graph,
                    BTreeSet::from([index]),
                    None,
                    intent.by,
                    intent.cancellation,
                );
            }
        }
        if let Some(by) = next {
            self.begin_start(graph, ready, None, by);
        }
        Ok(())
    }
}
