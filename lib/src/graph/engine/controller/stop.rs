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

//! Stop groups: stopping, force-cancelling and propagating stops to dependents.

use super::*;

/// Carries out a stop of a component that has no `stop` hook to call: its
/// object was never started, or its stop ran when it failed
/// (`spec/component_state.qnt`: a failure goes through Stopping).
///
/// A failure that a stop clears is acknowledged, which leaves the component
/// stopped with idle outputs, and a start that waits is withdrawn. Returns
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
    update(graph, |state| {
        let node = state.components.get_mut(id).expect("component");
        acknowledged = node.acknowledge_stopped();
        // A stop request withdraws a start that waits.
        if node.realization == RealizationState::Created
            && node.lifecycle == ComponentLifecycle::Stopped
            && node.failure.is_none()
        {
            node.waiting_for.clear();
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

impl Operations {
    pub(super) fn begin_stop(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    ) -> GraphResult<()> {
        self.begin_stop_reply(graph, selected, StopReply::Graceful(reply))
    }

    // INVARIANT: selected resource user; nonempty conflicting scope
    #[allow(clippy::expect_used)]
    pub(super) fn force_scope(graph: &Graph, selected: &BTreeSet<usize>) -> GraphResult<()> {
        let desired = graph.snapshot.select(GraphSelection::All)?;
        let requested: BTreeSet<_> = selected
            .iter()
            .map(|index| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let mut required = requested.clone();
        for id in desired.resources.iter().map(|resource| &resource.id) {
            let users = desired.component_resource_users(id);
            if !users.is_disjoint(&requested)
                && (graph.tasks.resources.contains(id)
                    || graph.pending_resource_cleanup.contains_key(id)
                    || graph.observed().resources.get(id).is_some_and(|resource| {
                        resource.realization == crate::graph::ResourceRealization::CleanupRequired
                    }))
            {
                return Err(GraphError::Validation {
                    component: requested
                        .iter()
                        .next()
                        .cloned()
                        .expect("selected resource user"),
                    source: crate::graph::ForceCancellationResourceUnavailable {
                        resource: id.clone(),
                    }
                    .into(),
                });
            }
        }
        loop {
            let before = required.len();
            for (id, handle) in &graph.resource_handles {
                let mut users = desired.component_resource_users(id);
                let mut resources = BTreeSet::from([id.clone()]);
                for (other, candidate) in &graph.resource_handles {
                    if handle.same_instance(candidate)
                        || super::super::resources::same_provider(handle, candidate)
                    {
                        users.extend(desired.component_resource_users(other));
                        resources.insert(other.clone());
                    }
                }
                for edge in graph.snapshot.edges.iter() {
                    if edge.resources.keys().any(|id| resources.contains(id)) {
                        users.insert(edge.definition.from.component.clone());
                        users.insert(edge.definition.to.component.clone());
                    }
                }
                if !users.is_disjoint(&required) {
                    required.extend(users);
                }
            }
            for edge in graph.snapshot.edges.iter() {
                if edge.policy.propagate_failure
                    && required.contains(&edge.definition.from.component)
                {
                    required.insert(edge.definition.to.component.clone());
                }
                if edge.policy.fence_producer_on_failure
                    && required.contains(&edge.definition.to.component)
                {
                    required.insert(edge.definition.from.component.clone());
                }
            }
            if required.len() == before {
                break;
            }
        }
        if required != requested {
            return Err(GraphError::Validation {
                component: requested
                    .iter()
                    .next()
                    .cloned()
                    .expect("nonempty conflicting scope"),
                source: crate::graph::ForceCancellationScopeError {
                    requested,
                    required,
                }
                .into(),
            });
        }
        Ok(())
    }

    // INVARIANT: selected generation
    #[allow(clippy::expect_used)]
    pub(super) fn begin_force_cancel(
        &mut self,
        graph: &mut Graph,
        selected: BTreeSet<usize>,
        reply: oneshot::Sender<GraphResult<crate::graph::ForceCancellationReport>>,
    ) -> GraphResult<()> {
        let mut interrupted = BTreeMap::new();
        for index in &selected {
            let slot = &graph.components[*index];
            graph.deferred_activation.insert(slot.id.clone());
            let phase = self
                .active
                .get(index)
                .filter(|active| !active.operation.is_cleanup())
                .map(|active| active.operation.phase());
            let control_active = self.control_aborts.contains_key(index)
                && self
                    .control_handlers
                    .get(index)
                    .is_some_and(|handler| handler.borrow().is_some());
            if let Some(phase) = phase.or(control_active.then_some(FailurePhase::Control)) {
                let identity = super::super::execution::Identity {
                    slot: slot.clone(),
                    epoch: graph.observed().components[&slot.id].operation,
                    phase,
                    action: "force cancellation",
                };
                let cause = identity.interrupted("explicit scoped force cancellation");
                let failure = failure(cause, phase);
                interrupted.insert(slot.id.clone(), failure.clone());
                update(graph, |state| {
                    let node = state
                        .components
                        .get_mut(&slot.id)
                        .expect("selected generation");
                    node.failure = Some(failure);
                    node.health = ComponentHealth::Unavailable;
                });
            } else if let Some(cause) = slot.damage() {
                interrupted.insert(
                    slot.id.clone(),
                    failure(GraphError::Reported { cause }, FailurePhase::Processing),
                );
            }
            if interrupted.contains_key(&slot.id) {
                if let Some(abort) = self.control_aborts.get(index) {
                    abort.abort();
                }
                if self.peer_controls.remove(index).is_some() {
                    graph.peers.remove(&slot.id, slot.generation)?;
                }
            }
        }
        let (superseded, retained): (Vec<_>, Vec<_>) = std::mem::take(&mut self.draining)
            .into_iter()
            .partition(|drain| !drain.selected.is_disjoint(&selected));
        self.draining = retained;
        for drain in superseded {
            for abort in drain.waiting.values() {
                abort.abort();
            }
            for index in &drain.selected {
                self.suspended_starts.remove(index);
            }
            self.resume_quiescing(
                graph,
                &drain.selected.difference(&selected).copied().collect(),
            );
            let cause = interrupted
                .values()
                .next()
                .map(|failure| GraphError::Reported {
                    cause: failure.cause.clone(),
                })
                .unwrap_or(GraphError::Cancelled);
            drain.reply.reject(cause);
        }
        self.begin_stop_reply(graph, selected, StopReply::Forced { interrupted, reply })
    }

    // INVARIANT: selected component
    #[allow(clippy::expect_used)]
    pub(super) fn begin_stop_reply(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: StopReply,
    ) -> GraphResult<()> {
        for index in &selected {
            self.lifecycle_contexts
                .insert(*index, crate::observability::ExecutionContext::current());
        }
        let mut group = Stopping {
            revision: graph.snapshot.revision,
            selected: selected.clone(),
            pending: BTreeSet::new(),
            outcomes: BTreeMap::new(),
            reply,
        };
        for index in selected {
            self.pending_auto_start.remove(&index);
            update(graph, |state| {
                state
                    .components
                    .get_mut(graph.nodes[index].descriptor.id())
                    .expect("selected component")
                    .lifecycle_requested = true;
            });
            if let Some(control) = self.peer_controls.get(&index) {
                if let Err(error) = control.publish_not_ready() {
                    log::warn!("Cannot revoke readiness for {}: {error}", control.id());
                }
            }
            graph.switch_subscriber(graph.nodes[index].descriptor.id(), false);
            self.propagated_stop.remove(&index);
            self.failure_stop.remove(&index);
            let id = graph.nodes[index].descriptor.id();
            self.supersede_queued_starts(id);
            for starting in &mut self.starting {
                if starting.pending.remove(&index) {
                    starting
                        .outcomes
                        .insert(id.clone(), StartOutcome::NotRequested);
                }
            }
            if let Some(active) = self.active.get(&index) {
                if active.operation == Operation::Start {
                    for starting in self
                        .starting
                        .iter_mut()
                        .filter(|group| group.selected.contains(&index))
                    {
                        starting.outcomes.insert(
                            id.clone(),
                            StartOutcome::StartFailed(failure(
                                GraphError::Cancelled,
                                FailurePhase::Activation,
                            )),
                        );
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
                    group.pending.insert(index);
                    continue;
                }
                let acknowledged = acknowledge_stop(graph, id);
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
        let failed: BTreeMap<_, _> = self
            .stopping
            .iter()
            .flat_map(|group| group.outcomes.iter())
            .filter_map(|(id, outcome)| match outcome {
                StopOutcome::StopFailed(failure) => Some((graph.ids[id], failure.clone())),
                _ => None,
            })
            .collect();
        let blocked = cleanup_blockers(graph, &failed.keys().copied().collect())?;
        for group in &mut self.stopping {
            for (&index, &producer) in &blocked {
                if group.pending.remove(&index) {
                    let id = graph.nodes[index].descriptor.id().clone();
                    group
                        .outcomes
                        .insert(id, StopOutcome::StopFailed(failed[&producer].clone()));
                }
            }
        }
        let pending: BTreeSet<_> = self
            .stopping
            .iter()
            .flat_map(|group| group.pending.iter().copied())
            .chain(self.propagated_stop.iter().copied())
            .collect();
        for index in graph.order.iter().copied() {
            if !pending.contains(&index) {
                continue;
            }
            if !self.active.contains_key(&index) && !self.stop_after_abort.contains(&index) {
                if graph.snapshot.edges.iter().any(|edge| {
                    graph.ids[&edge.definition.to.component] == index
                        && pending.contains(&graph.ids[&edge.definition.from.component])
                }) {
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

    // INVARIANT: dependent
    #[allow(clippy::expect_used)]
    pub(super) fn propagate(&mut self, graph: &Graph, origin: usize) -> GraphResult<()> {
        let mut affected = BTreeSet::from([origin]);
        loop {
            let before = affected.len();
            for edge in graph.snapshot.edges.iter() {
                if edge.policy.propagate_failure
                    && affected.contains(&graph.ids[&edge.definition.from.component])
                {
                    affected.insert(graph.ids[&edge.definition.to.component]);
                }
                if edge.policy.fence_producer_on_failure
                    && affected.contains(&graph.ids[&edge.definition.to.component])
                {
                    affected.insert(graph.ids[&edge.definition.from.component]);
                }
            }
            if affected.len() == before {
                break;
            }
        }
        affected.remove(&origin);
        for index in affected {
            let id = graph.nodes[index].descriptor.id().clone();
            let failure = failure(
                GraphError::DependencyUnavailable {
                    component: id.clone(),
                    dependency: graph.nodes[origin].descriptor.id().clone(),
                },
                FailurePhase::Processing,
            );
            for starting in &mut self.starting {
                if starting.pending.remove(&index)
                    || self
                        .active
                        .get(&index)
                        .is_some_and(|active| active.operation == Operation::Start)
                {
                    starting.outcomes.insert(
                        id.clone(),
                        StartOutcome::Blocked {
                            dependencies: vec![graph.nodes[origin].descriptor.id().clone()],
                        },
                    );
                }
            }
            let attempted = if let Some(active) = self.active.get(&index) {
                if !active.operation.is_cleanup() {
                    active.abort.abort();
                    self.stop_after_abort.insert(index);
                }
                true
            } else {
                match graph.components[index].take() {
                    Ok(lease) => lease.attempted,
                    Err(GraphError::OperationInProgress) => true,
                    Err(error) => return Err(error),
                }
            };
            if attempted {
                self.propagated_stop.insert(index);
            } else {
                // No hook is due: a dependent that is published as started
                // only passes through Stopping.
                super::publish_stopping_if_started(graph, &id);
            }
            update(graph, |state| {
                let node = state.components.get_mut(&id).expect("dependent");
                node.lifecycle = if attempted {
                    ComponentLifecycle::Stopping
                } else {
                    ComponentLifecycle::Failed
                };
                node.health = ComponentHealth::Unavailable;
                node.failure = Some(failure);
                node.transition_time = Utc::now();
            });
        }
        Ok(())
    }

    pub(super) fn finish_stop(&mut self, graph: &Graph) {
        for mut group in std::mem::take(&mut self.stopping) {
            let waiting_for_controls = match &group.reply {
                StopReply::Forced { interrupted, .. } => interrupted
                    .keys()
                    .any(|id| self.control_aborts.contains_key(&graph.ids[id])),
                StopReply::Graceful(_) => false,
            };
            if !group.pending.is_empty() || waiting_for_controls {
                self.stopping.push(group);
                continue;
            }
            let failed = group
                .outcomes
                .values()
                .any(|outcome| matches!(outcome, StopOutcome::StopFailed(_)));
            if let StopReply::Forced { interrupted, .. } = &mut group.reply {
                let observed = graph.observed();
                for (id, cause) in interrupted {
                    if let Some(current) = observed.components[id].failure.as_ref() {
                        *cause = current.clone();
                    }
                }
            }
            group.reply.send(StopReport {
                revision: group.revision,
                summary: if failed {
                    OperationSummary::CompletedWithFailures
                } else {
                    OperationSummary::Completed
                },
                components: group.outcomes,
            });
            graph.state.send_replace(GraphState::Running);
        }
    }
}
