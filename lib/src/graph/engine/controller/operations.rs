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

//! The controller's operation groups and the reservations that serialise them.

use super::*;

#[derive(Default)]
pub(super) struct Operations {
    pub(super) lifecycle_contexts: BTreeMap<usize, crate::observability::ExecutionContext>,
    pub(super) futures: FuturesUnordered<BoxFuture<'static, Completion>>,
    pub(super) active: BTreeMap<usize, Active>,
    /// What goes on with the staged object of a component, beside the operation in
    /// `active`.
    pub(super) staging: BTreeMap<usize, Staging>,
    /// The components that get a new object ([`super::switch`]).
    pub(super) switches: BTreeMap<usize, Switch>,
    /// The objects that another one has replaced and that are not disposed yet.
    pub(super) old_objects: BTreeMap<usize, OldObject>,
    /// The readers that are to be at rest for the exchange of a sender, which loses the port
    /// that they read (P7).
    pub(super) held_for_a_sender: BTreeSet<usize>,
    /// The all-or-nothing change that is open.
    pub(super) open: Option<OpenChange>,
    /// The changes that are answered when the switches of their components have ended.
    pub(super) answering: Vec<Answering>,
    pub(super) starting: Vec<Starting>,
    pub(super) suspended_starts: BTreeSet<usize>,
    pub(super) stopping: Vec<Stopping>,
    pub(super) draining: Vec<Draining>,
    /// Handle starts and stops waiting for a conflicting operation, in arrival order.
    pub(super) handle_requests: VecDeque<PendingHandleRequest>,
    pub(super) stop_after_abort: BTreeSet<usize>,
    /// A dispose of a started object runs as two operations, so that each
    /// hook runs in its own state: the Stop first, then the Dispose that
    /// this map holds for the component, with its retirement.
    pub(super) dispose_after_stop: BTreeMap<usize, Option<Retirement>>,
    /// The components that failed and whose `stop` hook is due: a failure
    /// of a started component goes through Stopping, and the component is
    /// Failed when the hook has returned.
    pub(super) failure_stop: BTreeSet<usize>,
    /// The components whose `stop` hook failed and is due again, called by the graph
    /// itself (P8).
    pub(super) stop_again: BTreeSet<usize>,
    /// The components that a change removed and that stay until a request, because their
    /// `stop` or `dispose` failed for good. With whether the removal erases their data.
    pub(super) kept: BTreeMap<ComponentId, bool>,
    /// The components whose failure, or whose `stop` that failed, a retry of the present
    /// reconciliation ends. Their start is due until it begins (`canRetryStart` and
    /// `canAutoStart` in `spec/component_state.qnt`).
    pub(super) retrying: BTreeSet<usize>,
    /// The components whose last `stop` hook failed, and that stay Stopping.
    pub(super) stop_failed: BTreeSet<usize>,
    /// The failure for which a component stops, while the `stop` hook that it leads to has
    /// failed: the component is Failed with it when a later call returns.
    pub(super) failed_before_stop: BTreeMap<usize, ComponentFailure>,
    pub(super) exhausted: BTreeSet<usize>,
    pub(super) quiescing: BTreeSet<usize>,
    pub(super) paused: BTreeSet<usize>,
    pub(super) resume_after_quiesce: BTreeSet<usize>,
    pub(super) pending_creation: BTreeMap<usize, Operation>,
    pub(super) creation_revision: Option<GraphRevision>,
    pub(super) creation_dirty: bool,
    pub(super) resource_revision: Option<GraphRevision>,
    pub(super) resources_dirty: bool,
    pub(super) pending_auto_start: BTreeMap<usize, PendingActivation>,
    pub(super) reconciliation: Option<ReconciliationReservation>,
    pub(super) retirements: FuturesUnordered<BoxFuture<'static, RetirementCompletion>>,
    pub(super) retiring: BTreeSet<usize>,
    /// The graph is stopping for shutdown and is never restarted.
    pub(super) terminal_stop: bool,
}

pub(super) struct ReconciliationReservation {
    pub(super) components: BTreeSet<ComponentId>,
    pub(super) committed: bool,
}

impl ReconciliationReservation {
    pub(super) fn permits(&self, graph: &Graph, command: &Command) -> bool {
        let disjoint = |selection: &GraphSelection| {
            select(graph, selection).map_or(true, |selected| {
                selected.iter().all(|index| {
                    !self
                        .components
                        .contains(graph.nodes[*index].descriptor.id())
                })
            })
        };
        let observed = graph.observed();
        let stoppable = |id: &ComponentId| {
            !self.components.contains(id)
                || self.committed
                    && observed
                        .components
                        .get(id)
                        .is_some_and(|node| !node.started)
        };
        match command {
            Command::Preview { .. }
            | Command::ObservePlugin { .. }
            | Command::RetryNewObject { .. }
            | Command::InstanceStarts { .. }
            | Command::IsToRun { .. }
            | Command::ApplyChange { .. }
            | Command::PutBackChange { .. }
            | Command::EndChange { .. }
            | Command::CaughtUp(_) => true,
            #[cfg(test)]
            Command::AutoStart => true,
            Command::Start { selection, .. } | Command::Quiesce { selection, .. } => {
                disjoint(selection)
            }
            Command::HandleStart { component, .. } => !self.components.contains(component),
            Command::HandleStop { component, .. } => stoppable(component),
            Command::StartMembers { members, .. } => {
                members.keys().all(|id| !self.components.contains(id))
            }
            Command::StopMembers { members, .. } => members.keys().all(stoppable),
            _ => false,
        }
    }
}

impl Operations {
    /// Publishes which components the graph is about to start by itself, when that
    /// changed. A queued start whose producer has to run and does not is not one: it
    /// waits for a change.
    ///
    /// So it does with what it still does for the new and the old objects.
    pub(super) fn publish_next_steps(&self, graph: &mut Graph) {
        let observed = graph.observed();
        let mut due = im::OrdSet::new();
        // Producers first.
        for index in &graph.order {
            let id = graph.nodes[*index].descriptor.id();
            let is_queued = self.pending_auto_start.contains_key(index)
                || self.retrying.contains(index)
                || self
                    .starting
                    .iter()
                    .any(|group| group.pending.contains(index));
            let queued = is_queued && starts_by_itself(graph, id)
                || self.is_to_run_after_switch(graph, *index);
            if !queued {
                continue;
            }
            let failed = observed.components.get(id);
            if failed.is_some_and(|it| it.failure.is_none()) {
                due.insert(id.clone());
            }
        }
        let new_objects = self.new_objects(graph);
        let given = self.active.keys().filter_map(|index| {
            let update = self.to_answer(graph, *index)?;
            Some((graph.components[*index].id.clone(), update.clone()))
        });
        let to_answer = given.collect();
        let open_change = self.open_change_status();
        let change_is_as_told = graph.open_change.as_deref() == open_change;
        if graph.due_starts != due
            || graph.new_objects != new_objects
            || graph.to_answer != to_answer
            || !change_is_as_told
        {
            if !change_is_as_told {
                graph.open_change = open_change.cloned().map(Arc::new);
            }
            graph.due_starts = due;
            graph.new_objects = new_objects;
            graph.to_answer = to_answer;
            super::super::registry::publish(graph);
        }
    }

    /// The start of the component is due from the next publication on, if it is to run.
    pub(super) fn retries_the_start(&mut self, graph: &mut Graph, index: usize) {
        let id = graph.nodes[index].descriptor.id().clone();
        if starts_by_itself(graph, &id) {
            self.retrying.insert(index);
            graph.due_starts.insert(id);
        }
    }

    /// The reconciliation has ended. It can have ended before it started what it retried.
    pub(super) fn starts_what_was_retried(&mut self, graph: &Graph) {
        for index in std::mem::take(&mut self.retrying) {
            let id = graph.nodes[index].descriptor.id();
            let observed = graph.observed();
            let rests = observed.components.get(id).is_some_and(|node| {
                node.realization == RealizationState::Created
                    && node.lifecycle == ComponentLifecycle::Stopped
                    && node.failure.is_none()
                    && node.waiting_for.is_empty()
            });
            if rests && starts_by_itself(graph, id) && !self.switches.contains_key(&index) {
                self.pending_auto_start.entry(index).or_default();
            }
        }
    }

    /// Whether the component does its work, or gets ready for it.
    pub(super) fn works(&self, graph: &Graph, id: &ComponentId) -> bool {
        let active = graph.ids.get(id).and_then(|index| self.active.get(index));
        active.is_some_and(|active| active.operation == Operation::Process)
    }

    /// The update whose settings the object at `index` was given while it works, until it
    /// answers.
    pub(super) fn to_answer(&self, graph: &Graph, index: usize) -> Option<&Arc<str>> {
        let given = self.active.get(&index)?.given.as_ref()?;
        (!graph.components[index].has_taken(given)).then_some(given)
    }

    /// Forgets the component at `index`, which leaves the graph or is built anew.
    pub(super) fn forget(&mut self, index: usize) {
        self.pending_creation.remove(&index);
        self.pending_auto_start.remove(&index);
        self.stop_again.remove(&index);
        self.retrying.remove(&index);
        self.stop_failed.remove(&index);
        self.failed_before_stop.remove(&index);
        self.exhausted.remove(&index);
        self.paused.remove(&index);
    }

    pub(super) fn dependencies_changed(&mut self) {
        self.creation_dirty = true;
        self.resources_dirty = true;
    }

    pub(super) fn complete_retirement(
        &mut self,
        graph: &Graph,
        completion: RetirementCompletion,
    ) -> GraphResult<()> {
        let RetirementCompletion { slot, result } = completion;
        if let Err(error) = &result {
            log::error!("Retained retirement failed: {error}");
            let mut affected = self.retiring.clone();
            if let Some(slot) = slot {
                if let Some(index) = graph
                    .ids
                    .get(&slot.id)
                    .filter(|index| Arc::ptr_eq(&graph.components[**index], &slot))
                {
                    affected.insert(*index);
                }
            }
            for index in &affected {
                if graph.components[*index].damage().is_some() {
                    if let Some(active) = self.active.get(index) {
                        if !active.operation.is_cleanup() {
                            active.abort.abort();
                            self.stop_after_abort.insert(*index);
                        }
                    }
                    self.failure_stop.insert(*index);
                }
            }
            // The stop of each damaged component follows: one that is
            // started, or that already stops, is Failed when that stop has
            // returned (`spec/component_state.qnt`).
            for index in &affected {
                let slot = &graph.components[*index];
                if slot.damage().is_some() {
                    super::publish_stopping_if_started(graph, &slot.id);
                }
            }
            update(graph, |state| {
                for index in &affected {
                    let slot = &graph.components[*index];
                    if let Some(cause) = slot.damage() {
                        if let Some(node) = state.components.get_mut(&slot.id) {
                            node.failure = Some(failure(
                                GraphError::Reported { cause },
                                FailurePhase::Removal,
                            ));
                            if node.realization != RealizationState::Created
                                || node.lifecycle != ComponentLifecycle::Stopping
                            {
                                node.lifecycle = ComponentLifecycle::Failed;
                            }
                            node.health = ComponentHealth::Unavailable;
                        }
                    }
                }
            });
            for index in affected {
                let slot = &graph.components[index];
                if slot.damage().is_some() && super::stop::stops(graph, &slot.id) {
                    self.failure_stop.insert(index);
                }
            }
        }
        result
    }

    /// Whether a lifecycle group or retirement reserves any of `selected`.
    ///
    /// A start group reserves only members it has yet to settle or whose
    /// `Start` is still running. Settled members (blocked, not created, already
    /// running) wait for their own later activation, so an unfinished sibling's
    /// Start, possibly waiting on those members, must not keep them reserved.
    pub(super) fn conflicts(&self, selected: &BTreeSet<usize>, starts: bool) -> bool {
        self.conflicts_with_groups(selected)
            || (starts && selected.iter().any(|index| self.holds_starts(*index)))
            || (starts
                && self.starting.iter().any(|group| {
                    selected.iter().any(|index| {
                        group.pending.contains(index)
                            || group.selected.contains(index)
                                && self
                                    .active
                                    .get(index)
                                    .is_some_and(|active| active.operation == Operation::Start)
                    })
                }))
    }

    /// Whether a stop, a pause or a retirement reserves any of `selected`.
    pub(super) fn conflicts_with_groups(&self, selected: &BTreeSet<usize>) -> bool {
        !selected.is_disjoint(&self.retiring)
            || self
                .stopping
                .iter()
                .any(|group| !group.selected.is_disjoint(selected))
            || self
                .draining
                .iter()
                .any(|group| !group.selected.is_disjoint(selected))
    }
}
