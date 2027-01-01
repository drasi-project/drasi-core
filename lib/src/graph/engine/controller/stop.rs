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

//! Stop groups: stopping and force-cancelling.

use super::*;

/// Carries out a stop of a component that has no `stop` hook to call: its
/// object was never started, or its stop ran when it failed
/// (`spec/component_state.qnt`: a failure goes through Stopping).
///
/// A failure that a stop clears is acknowledged, which leaves the component
/// stopped with idle outputs. One that waits stays Blocked with its cause (W3). Returns
/// whether a failure was acknowledged.
// INVARIANT: the observed state has an entry for every node of this graph.
#[allow(clippy::expect_used)]
pub(super) fn acknowledge_stop(graph: &Graph, id: &ComponentId) -> bool {
    // A start that was cancelled before its hook ran may still be published
    // as started.
    if graph.observed().components[id]
        .failure
        .as_ref()
        .is_some_and(crate::graph::ComponentFailure::cleared_by_stop)
    {
        super::publish_stopping_if_started(graph, id);
    }
    let mut acknowledged = false;
    let waiting = binding_waits(graph, id);
    update(graph, |state| {
        let node = state.components.get_mut(id).expect("component");
        acknowledged = node.acknowledge_stopped();
        if node.realization == RealizationState::Created
            && node.lifecycle == ComponentLifecycle::Stopped
            && node.failure.is_none()
        {
            node.waiting_for = waiting;
        }
        if acknowledged {
            // The outputs of a stopped component are idle.
            let edges = state
                .outgoing_relationships(id)
                .filter(|(_, observed)| {
                    observed.binding == BindingState::Bound
                        && observed.availability != DataAvailability::Exhausted
                })
                .map(|(edge, _)| edge.clone())
                .collect::<Vec<_>>();
            for edge in edges {
                if let Some(relationship) = state.relationships.get_mut(&edge) {
                    relationship.availability = DataAvailability::Idle;
                }
            }
        }
    });
    acknowledged
}

/// Whether the component is Stopping, so that its hook `stop` is due.
pub(super) fn stops(graph: &Graph, id: &ComponentId) -> bool {
    let observed = graph.observed();
    let node = observed.components.get(id);
    node.is_some_and(|node| {
        node.realization == RealizationState::Created
            && node.lifecycle == ComponentLifecycle::Stopping
    })
}

impl Operations {
    /// A `stop` or a `dispose` that failed is called again, `retries` times by the graph
    /// itself. From here on the component is not stalled (`requestCleanupAgain` in
    /// `spec/component_state.qnt`): the failure on record is the one from before that hook,
    /// if there was one, until the call has ended.
    pub(super) fn calls_the_clean_up_again(&self, graph: &Graph, index: usize, retries: u32) {
        let id = graph.nodes[index].descriptor.id();
        let before = self.failed_before_stop.get(&index);
        update(graph, |state| {
            let node = state.components.get_mut(id);
            let Some(node) = node.filter(|node| node.clean_up_failed()) else {
                return;
            };
            node.retries = retries;
            let Some(failed) = node.failure.take() else {
                return;
            };
            let of = |phase, failed| Some(ComponentFailure { phase, ..failed });
            node.failure = match node.realization {
                RealizationState::Creating => of(
                    FailurePhase::Creation,
                    super::completion::creation_failure(failed),
                ),
                // A panic of the hook damaged the object, and that stays on record.
                RealizationState::Created if failed.cause.damages_generation() => {
                    of(FailurePhase::Processing, failed)
                }
                RealizationState::Created => before.cloned(),
                _ => None,
            };
        });
    }

    // INVARIANT: selected component
    #[allow(clippy::expect_used)]
    pub(super) fn begin_stop_reply(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        failed: BTreeMap<usize, ComponentFailure>,
        of_the_instance: bool,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    ) -> GraphResult<()> {
        for index in &selected {
            self.lifecycle_contexts
                .insert(*index, crate::observability::ExecutionContext::current());
        }
        let mut group = Stopping {
            revision: graph.snapshot.revision,
            selected: selected.clone(),
            pending: BTreeSet::new(),
            failed,
            outcomes: BTreeMap::new(),
            reply,
        };
        for index in selected {
            self.pending_auto_start.remove(&index);
            let id = graph.nodes[index].descriptor.id();
            // A failure from before the request for one component is acknowledged, and one
            // that came after it stays. A stop of the instance ends none.
            let failed = group.failed.contains_key(&index)
                && graph.observed().components[id].failure.is_some();
            if !failed && !of_the_instance {
                self.failure_stop.remove(&index);
            }
            self.stop_again.remove(&index);
            if !of_the_instance {
                self.failed_before_stop.remove(&index);
            }
            for starting in &mut self.starting {
                if starting.pending.remove(&index) {
                    starting.outcomes.insert(id.clone(), taken_back(graph));
                }
            }
            // A stop of a component whose object is not built yet calls no hook. It says that
            // the component is not to run (`spec/component_state.qnt`), and the build goes on.
            if graph.observed().components[id].realization != RealizationState::Created
                && self
                    .active
                    .get(&index)
                    .is_some_and(|active| active.operation == Operation::Create)
            {
                group.outcomes.insert(id.clone(), StopOutcome::NotCreated);
                continue;
            }
            if let Some(active) = self.active.get(&index) {
                if active.operation == Operation::Start {
                    for starting in self
                        .starting
                        .iter_mut()
                        .filter(|group| group.selected.contains(&index))
                    {
                        // The start has not failed, and who asked for it hears that.
                        let outcome = match starting.asked {
                            Some(Asked::Start) => taken_back(graph),
                            Some(Asked::Retry) | None => StartOutcome::StartFailed(failure(
                                GraphError::Cancelled,
                                FailurePhase::Activation,
                            )),
                        };
                        starting.outcomes.insert(id.clone(), outcome);
                    }
                }
                if !active.operation.is_cleanup() {
                    active.abort.abort();
                    self.stop_after_abort.insert(index);
                }
                group.pending.insert(index);
            } else {
                let attempted = match graph.components[index].take() {
                    Ok(lease) => lease.attempted,
                    Err(GraphError::OperationInProgress) => {
                        group.pending.insert(index);
                        continue;
                    }
                    Err(error) => {
                        group.outcomes.insert(
                            id.clone(),
                            StopOutcome::StopFailed(failure(error, FailurePhase::Stop)),
                        );
                        continue;
                    }
                };
                if attempted {
                    self.calls_the_clean_up_again(graph, index, 0);
                    group.pending.insert(index);
                    continue;
                }
                if let Some(failure) = group.failed.remove(&index) {
                    group
                        .outcomes
                        .insert(id.clone(), StopOutcome::StopFailed(failure));
                    continue;
                }
                let keeps_its_failure = of_the_instance
                    && graph.observed().components[id].lifecycle == ComponentLifecycle::Failed;
                let acknowledged = !keeps_its_failure && acknowledge_stop(graph, id);
                let outcome = if acknowledged {
                    StopOutcome::Stopped
                } else if graph.observed().components[id].realization != RealizationState::Created {
                    StopOutcome::NotCreated
                } else {
                    StopOutcome::AlreadyStopped
                };
                group.outcomes.insert(id.clone(), outcome);
            }
        }
        self.stopping.push(group);
        self.finish_stop(graph);
        Ok(())
    }

    pub(super) fn advance_stop(&mut self, graph: &Graph) -> GraphResult<()> {
        let pending: BTreeSet<_> = self
            .stopping
            .iter()
            .flat_map(|group| group.pending.iter().copied())
            .chain(self.failure_stop.iter().copied())
            .chain(self.stop_again.iter().copied())
            .collect();
        for index in graph.order.iter().copied() {
            if !pending.contains(&index) {
                continue;
            }
            if !self.active.contains_key(&index) && !self.stop_after_abort.contains(&index) {
                // A failure stops its component at once, whatever its producers do.
                if !self.failure_stop.contains(&index)
                    && !self.stop_again.contains(&index)
                    && graph.snapshot.edges.iter().any(|edge| {
                        graph.ids[&edge.definition.to.component] == index
                            && pending.contains(&graph.ids[&edge.definition.from.component])
                    })
                {
                    continue;
                }
                match self.launch(graph, index, Operation::Stop) {
                    Ok(()) | Err(GraphError::OperationInProgress) => {}
                    Err(error) => {
                        self.fail_operation(graph, index, Operation::Stop, error)?;
                    }
                }
            }
        }
        self.finish_stop(graph);
        Ok(())
    }

    pub(super) fn finish_stop(&mut self, graph: &Graph) {
        for group in std::mem::take(&mut self.stopping) {
            if !group.pending.is_empty() {
                self.stopping.push(group);
                continue;
            }
            let failed = group
                .outcomes
                .values()
                .any(|outcome| matches!(outcome, StopOutcome::StopFailed(_)));
            let _ = group.reply.send(Ok(StopReport {
                revision: group.revision,
                summary: if failed {
                    OperationSummary::CompletedWithFailures
                } else {
                    OperationSummary::Completed
                },
                components: group.outcomes,
            }));
            graph.state.send_replace(GraphState::Running);
        }
    }
}
