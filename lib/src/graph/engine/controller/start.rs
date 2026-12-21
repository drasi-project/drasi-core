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

//! Start groups: activating selected members in dependency order.

use super::*;

impl Operations {
    pub(super) fn begin_start(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        force: bool,
    ) {
        self.begin_start_with_cancellation(graph, selected, reply, force, None);
    }

    pub(super) fn begin_start_with_cancellation(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        force: bool,
        cancellation: Option<crate::graph::instance::StartupCancellation>,
    ) {
        let force = if force {
            selected.clone()
        } else {
            BTreeSet::new()
        };
        self.begin_selected_start(graph, selected, reply, force, cancellation);
    }

    // INVARIANT: selected component
    #[allow(clippy::expect_used)]
    pub(super) fn begin_selected_start(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        force: BTreeSet<usize>,
        cancellation: Option<crate::graph::instance::StartupCancellation>,
    ) {
        if self.draining.is_empty()
            && self.stopping.is_empty()
            && !self
                .active
                .values()
                .any(|active| active.operation == Operation::Process)
        {
            if let Some(activity) = &graph.feedback {
                activity.resume();
            }
        }
        for index in &selected {
            self.lifecycle_contexts
                .insert(*index, crate::observability::ExecutionContext::current());
        }
        update(graph, |state| {
            for index in &selected {
                let id = graph.nodes[*index].descriptor.id();
                let node = state.components.get_mut(id).expect("selected component");
                if (force.contains(index)
                    || graph.snapshot.lifecycle_policies[id].auto_start
                        && !graph.deferred_activation.contains(id))
                    && node.realization == RealizationState::Created
                    && node.lifecycle == ComponentLifecycle::Stopped
                {
                    node.started = false;
                    node.failure = None;
                    node.lifecycle_requested = true;
                }
            }
        });
        self.starting.push(Starting {
            revision: graph.snapshot.revision,
            selected: selected.clone(),
            pending: selected,
            outcomes: BTreeMap::new(),
            reply,
            force,
            cancellation,
            stop_after_rebuild: false,
            rebuild_query: None,
        });
    }

    pub(super) fn advance_start(&mut self, graph: &Graph) -> GraphResult<bool> {
        if graph
            .retirement
            .as_ref()
            .is_some_and(|state| state.active() && !state.retired())
        {
            return Ok(false);
        }
        let mut released = false;
        for mut group in std::mem::take(&mut self.starting) {
            match self.advance_start_group(graph, &mut group) {
                Ok(true) => released = true,
                Ok(false) | Err(GraphError::OperationInProgress) => self.starting.push(group),
                Err(error) => {
                    released = true;
                    let failed = failure(error, FailurePhase::Activation);
                    for index in &group.selected {
                        group
                            .outcomes
                            .entry(graph.nodes[*index].descriptor.id().clone())
                            .or_insert_with(|| StartOutcome::StartFailed(failed.clone()));
                    }
                    let report = StartReport {
                        revision: group.revision,
                        summary: OperationSummary::CompletedWithFailures,
                        components: group.outcomes,
                    };
                    update(graph, |state| {
                        state.startup = Some(Arc::new(report.clone()))
                    });
                    if let Some(reply) = group.reply {
                        let _ = reply.send(Ok(report));
                    }
                }
            }
        }
        if released {
            self.dependencies_changed();
        }
        Ok(released)
    }

    pub(super) fn advance_start_group(
        &mut self,
        graph: &Graph,
        group: &mut Starting,
    ) -> GraphResult<bool> {
        // A member waits while a `RequiresRunning` producer of its group is
        // undecided. A producer decided without a Start (not created, not
        // requested, blocked) completes no operation that would advance the
        // group again, so the members behind it are decided now.
        while self.decide_start_members(graph, group)? {}
        self.finish_start_group(graph, group)
    }

    /// One pass over the undecided members of `group`, subscribers first:
    /// launches the Start of each member that may start now and records the
    /// outcome of each that will not start. Returns whether it decided a
    /// member without launching its Start.
    // INVARIANT: the observed state has an entry for every node of this graph.
    #[allow(clippy::expect_used)]
    fn decide_start_members(&mut self, graph: &Graph, group: &mut Starting) -> GraphResult<bool> {
        let mut decided = false;
        for index in graph.order.iter().rev().copied() {
            if !group.pending.contains(&index)
                || self.suspended_starts.contains(&index)
                || self.retiring.contains(&index)
            {
                continue;
            }
            let node = &graph.nodes[index];
            let id = node.descriptor.id();
            let observed = graph.observed();
            let current = &observed.components[id];
            let force = group.force.contains(&index);
            if group.rebuild_query.is_some()
                && current.realization != RealizationState::Created
                && current.failure.is_none()
            {
                continue;
            }
            if graph.components[index].awaiting_update_confirmation()
                && (force
                    || graph.snapshot.lifecycle_policies[id].auto_start
                        && !graph.deferred_activation.contains(id))
            {
                if group.rebuild_query.as_ref() == Some(id) {
                    group.pending.remove(&index);
                    group.outcomes.insert(id.clone(), StartOutcome::Started);
                }
                continue;
            }
            let outcome = if group
                .cancellation
                .as_ref()
                .is_some_and(|guard| guard.is_cancelled())
                || graph.component_retired(id)
            {
                Some(StartOutcome::NotRequested)
            } else if let Some(cause) = graph.components[index].damage() {
                Some(StartOutcome::StartFailed(failure(
                    GraphError::Reported { cause },
                    FailurePhase::Activation,
                )))
            } else if let Some(failed) =
                current.failure.as_ref().filter(|_| current.update_failed())
            {
                // The object did not take its accepted update, so it is not
                // started again with the configuration it has: a
                // replacement, a new definition or a retry that can pass
                // builds the component anew from the accepted configuration.
                Some(StartOutcome::StartFailed(failed.clone()))
            } else if current.realization != RealizationState::Created {
                if current.failure.is_none()
                    && !current.waiting_for.is_empty()
                    && (force || graph.snapshot.lifecycle_policies[id].auto_start)
                    && !graph.deferred_activation.contains(id)
                {
                    self.pending_auto_start.insert(index, group.intent(index));
                }
                Some(StartOutcome::NotCreated)
            } else if !force
                && (graph.deferred_activation.contains(id)
                    || !graph.snapshot.lifecycle_policies[id].auto_start)
            {
                Some(StartOutcome::NotRequested)
            } else if !binding_dependencies(graph, id).is_empty() || awaits(graph, id) {
                self.pending_auto_start.insert(index, group.intent(index));
                Some(StartOutcome::Blocked {
                    dependencies: binding_dependencies(graph, id),
                })
            } else if !self.readiness_satisfied(graph, id) {
                self.pending_auto_start.insert(index, group.intent(index));
                Some(StartOutcome::Blocked {
                    dependencies: graph
                        .snapshot
                        .edges
                        .iter()
                        .filter(|edge| edge.definition.from.component == *id)
                        .map(|edge| edge.definition.to.component.clone())
                        .chain(
                            graph
                                .snapshot
                                .control_connections
                                .iter()
                                .chain(graph.snapshot.subscriptions.iter())
                                .filter(|(from, _)| from == id)
                                .map(|(_, to)| to.clone()),
                        )
                        .collect(),
                })
            } else if current.lifecycle == ComponentLifecycle::Running {
                Some(StartOutcome::AlreadyRunning)
            } else if current.lifecycle == ComponentLifecycle::Quiesced {
                self.paused.remove(&index);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    if !graph.components[index]
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire)
                    {
                        node.started = false;
                    }
                    node.lifecycle = if node.started {
                        ComponentLifecycle::Running
                    } else {
                        ComponentLifecycle::Starting
                    };
                });
                match self.launch(graph, index, Operation::Process) {
                    Ok(()) => Some(StartOutcome::AlreadyRunning),
                    Err(error) => Some(StartOutcome::StartFailed(self.fail_operation(
                        graph,
                        index,
                        Operation::Start,
                        error,
                    )?)),
                }
            } else if self.active.get(&index).is_some_and(|active| {
                active.operation == Operation::Start
                    || (active.operation == Operation::Process
                        && current.lifecycle == ComponentLifecycle::Starting)
            }) {
                // Join an existing activation rather than treating it as a blocker.
                // The report still waits for Start to finish; readiness is separate.
                Some(StartOutcome::Started)
            } else if self.active.contains_key(&index)
                || self.exhausted.contains(&index)
                || (matches!(
                    current.lifecycle,
                    ComponentLifecycle::Failed | ComponentLifecycle::Stopping
                ) && graph.components[index].take()?.attempted)
            {
                Some(StartOutcome::Blocked {
                    dependencies: vec![id.clone()],
                })
            } else {
                let dependencies: Vec<_> = graph
                    .snapshot
                    .edges
                    .iter()
                    .filter(|edge| {
                        edge.definition.to.component == *id
                            && edge.policy.activation == ActivationCoupling::RequiresRunning
                            && observed.components[&edge.definition.from.component].lifecycle
                                != ComponentLifecycle::Running
                    })
                    .map(|edge| edge.definition.from.component.clone())
                    .collect();
                if dependencies.iter().any(|dependency| {
                    let index = graph.ids[dependency];
                    group.pending.contains(&index)
                        || self.active.get(&index).is_some_and(|active| {
                            active.operation == Operation::Start
                                || observed.components[dependency].lifecycle
                                    == ComponentLifecycle::Starting
                        })
                }) {
                    continue;
                }
                if dependencies.is_empty() {
                    None
                } else {
                    self.pending_auto_start.insert(index, group.intent(index));
                    Some(StartOutcome::Blocked { dependencies })
                }
            };
            group.pending.remove(&index);
            // A start that waits no longer leaves Blocked for Stopped before
            // anything else is published for it (`spec/component_state.qnt`).
            if !matches!(outcome, Some(StartOutcome::Blocked { .. }))
                && current.realization == RealizationState::Created
                && current.lifecycle == ComponentLifecycle::Stopped
                && !current.waiting_for.is_empty()
            {
                update(graph, |state| {
                    state
                        .components
                        .get_mut(id)
                        .expect("component")
                        .waiting_for
                        .clear();
                });
            }
            if let Some(outcome) = outcome {
                decided = true;
                if let StartOutcome::Blocked { dependencies } = &outcome {
                    if current.failure.is_none() {
                        let mut waiting = binding_waits(graph, id);
                        if waiting.is_empty() {
                            waiting.extend(
                                dependencies
                                    .iter()
                                    .filter(|dependency| *dependency != id)
                                    .map(|dependency| crate::graph::DependencyWait::Component {
                                        id: dependency.clone(),
                                    }),
                            );
                        }
                        if current.waiting_for != waiting {
                            update(graph, |state| {
                                state.components.get_mut(id).expect("component").waiting_for =
                                    waiting;
                            });
                        }
                    }
                }
                group.outcomes.insert(id.clone(), outcome);
            } else if let Err(error) = self.launch_guarded(
                graph,
                index,
                Operation::Start,
                None,
                group.cancellation.clone(),
            ) {
                let failure = self.fail_operation(graph, index, Operation::Start, error)?;
                group
                    .outcomes
                    .insert(id.clone(), StartOutcome::StartFailed(failure));
                decided = true;
            }
        }
        Ok(decided)
    }

    /// Finishes `group` once every member is decided and no Start of a
    /// member is running: publishes its report and answers its caller.
    fn finish_start_group(&mut self, graph: &Graph, group: &mut Starting) -> GraphResult<bool> {
        if group.pending.is_empty()
            && !self.active.iter().any(|(index, active)| {
                group.selected.contains(index) && active.operation == Operation::Start
            })
        {
            let failed = group.outcomes.values().any(|outcome| {
                matches!(
                    outcome,
                    StartOutcome::StartFailed(_)
                        | StartOutcome::NotCreated
                        | StartOutcome::Blocked { .. }
                )
            });
            let report = StartReport {
                revision: group.revision,
                summary: if failed {
                    OperationSummary::CompletedWithFailures
                } else {
                    OperationSummary::Completed
                },
                components: std::mem::take(&mut group.outcomes),
            };
            update(graph, |state| {
                state.startup = Some(Arc::new(report.clone()))
            });
            graph.state.send_replace(GraphState::Running);
            if group.stop_after_rebuild {
                let (reply, _) = oneshot::channel();
                self.begin_stop(graph, group.selected.clone(), reply)?;
            }
            if let Some(reply) = group.reply.take() {
                let _ = reply.send(Ok(report));
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Rejects queued handle starts for `component`, which a later stop
    /// supersedes; otherwise they would restart the component afterwards.
    pub(super) fn supersede_queued_starts(&mut self, component: &ComponentId) {
        let is_superseded = |queued: &PendingHandleRequest| match &queued.request {
            HandleRequest::Start { component: id, .. } => id == component,
            HandleRequest::StartMembers { members, .. } => members.contains_key(component),
            _ => false,
        };
        if !self.handle_requests.iter().any(is_superseded) {
            return;
        }
        let (superseded, retained): (VecDeque<_>, VecDeque<_>) =
            std::mem::take(&mut self.handle_requests)
                .into_iter()
                .partition(is_superseded);
        self.handle_requests = retained;
        for start in superseded {
            start.request.reject(GraphError::StartSuperseded {
                component: component.clone(),
            });
        }
    }
}
