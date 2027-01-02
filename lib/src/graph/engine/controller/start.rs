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
        by: StartedBy,
    ) {
        self.begin_start_with_cancellation(graph, selected, reply, by, None);
    }

    /// The start of one component that a person asked for.
    pub(super) fn begin_start_of_a_person(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        asked: Asked,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    ) {
        self.begin_start(graph, selected, Some(reply), StartedBy::Person);
        if let Some(group) = self.starting.last_mut() {
            group.asked = Some(asked);
        }
    }

    /// A start of a person for a component that starts now. It calls nothing, and ends with the
    /// start that goes on (P9).
    pub(super) fn joins_the_start(
        &mut self,
        graph: &Graph,
        component: ComponentId,
        reply: oneshot::Sender<GraphResult<StartReport>>,
    ) {
        let index = graph.ids.get(&component).copied();
        self.starting.push(Starting {
            revision: graph.snapshot.revision,
            selected: index.into_iter().collect(),
            pending: BTreeSet::new(),
            outcomes: BTreeMap::from([(component, StartOutcome::Started)]),
            reply: Some(reply),
            by: StartedBy::Person,
            asked: Some(Asked::Start),
            waits_until: None,
            has_waited: false,
            cancellation: None,
        });
    }

    /// Starts those of `selected` that are to run.
    // INVARIANT: selected component
    #[allow(clippy::expect_used)]
    pub(super) fn begin_start_with_cancellation(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: Option<oneshot::Sender<GraphResult<StartReport>>>,
        by: StartedBy,
        cancellation: Option<crate::graph::instance::StartupCancellation>,
    ) {
        for index in &selected {
            self.lifecycle_contexts
                .insert(*index, crate::observability::ExecutionContext::current());
        }
        update(graph, |state| {
            for index in &selected {
                let id = graph.nodes[*index].descriptor.id();
                let node = state.components.get_mut(id).expect("selected component");
                if graph.instance_runs
                    && node.to_run
                    && node.realization == RealizationState::Created
                    && node.lifecycle == ComponentLifecycle::Stopped
                {
                    node.started = false;
                    node.failure = None;
                }
            }
        });
        self.starting.push(Starting {
            revision: graph.snapshot.revision,
            selected: selected.clone(),
            pending: selected,
            outcomes: BTreeMap::new(),
            reply,
            by,
            asked: None,
            waits_until: None,
            has_waited: false,
            cancellation,
        });
    }

    /// Whether the change that is carried out gives the object of the component its new
    /// settings before anything can start it.
    fn gets_settings(&self, graph: &Graph, index: usize) -> bool {
        let active = self.active.get(&index);
        active.is_some_and(|active| active.operation == Operation::Reconfigure)
            || self.reconciliation.is_some() && graph.components[index].is_to_take_an_update()
    }

    pub(super) fn advance_start(&mut self, graph: &Graph) -> GraphResult<bool> {
        self.publish_who_lost_a_sender(graph, BTreeSet::new());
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
        self.decide_start_members(graph, group)?;
        self.finish_start_group(graph, group)
    }

    /// One pass over the undecided members of `group`, subscribers first:
    /// launches the Start of each member that may start now and records the
    /// outcome of each that will not start.
    // INVARIANT: the observed state has an entry for every node of this graph.
    #[allow(clippy::expect_used)]
    fn decide_start_members(&mut self, graph: &Graph, group: &mut Starting) -> GraphResult<()> {
        for index in graph.order.iter().rev().copied() {
            if !group.pending.contains(&index) {
                continue;
            }
            let node = &graph.nodes[index];
            let id = node.descriptor.id();
            let flow = &graph.data_flow;
            let has_no_room = flow.has_no_room(id);
            if flow.store_has_failed() || has_no_room && !group.waits_for_the_runner(graph) {
                // It starts when the store is back, or has gone on.
                if starts_by_itself(graph, id) {
                    self.pending_auto_start.insert(index, group.intent());
                }
                group.pending.remove(&index);
                group.outcomes.insert(id.clone(), StartOutcome::NotCreated);
                continue;
            }
            if has_no_room
                || self.suspended_starts.contains(&index)
                || self.holds_starts(index)
                || self.retiring.contains(&index)
                || self.gets_settings(graph, index)
            {
                continue;
            }
            let observed = graph.observed();
            let current = &observed.components[id];
            if graph.components[index].awaiting_update_confirmation() && current.to_run {
                continue;
            }
            let outcome = if group
                .cancellation
                .as_ref()
                .is_some_and(|guard| guard.is_cancelled())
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
                    && starts_by_itself(graph, id)
                {
                    self.pending_auto_start.insert(index, group.intent());
                }
                Some(StartOutcome::NotCreated)
            } else if !starts_by_itself(graph, id) || self.leaving.contains(id) {
                Some(taken_back(graph))
            } else if !binding_dependencies(graph, id).is_empty()
                || awaits(graph, id)
                || self.loses_a_sender(graph, index)
            {
                self.pending_auto_start.insert(index, group.intent());
                Some(StartOutcome::Blocked {
                    dependencies: binding_dependencies(graph, id),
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
                graph.components[index].take()?.started_by = group.by;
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
                // The report still waits for Start to finish.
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
                None
            };
            group.pending.remove(&index);
            // A start that waits no longer leaves Blocked for Stopped before
            // anything else is published for it (`spec/component_state.qnt`).
            if !matches!(outcome, Some(StartOutcome::Blocked { .. }))
                && current.realization == RealizationState::Created
                && current.lifecycle == ComponentLifecycle::Stopped
                && !current.waiting_for.is_empty()
                // One that names an absent part waits for it, whether or not it is started.
                && !awaits(graph, id)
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
                if matches!(outcome, StartOutcome::Blocked { .. }) && current.failure.is_none() {
                    let waiting = self.waits_of(graph, id);
                    if current.waiting_for != waiting {
                        update(graph, |state| {
                            state.components.get_mut(id).expect("component").waiting_for = waiting;
                        });
                    }
                }
                group.outcomes.insert(id.clone(), outcome);
                continue;
            }
            graph.components[index].take()?.started_by = group.by;
            if let Err(error) = self.launch_guarded(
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
            }
        }
        Ok(())
    }

    /// Whether the start of a member is still to come to something: its hook runs, or somebody
    /// waits for the answer of the runner. That one can refuse the start, and the first start
    /// after a lost place ends in that error (G9).
    fn is_still_starting(&self, graph: &Graph, group: &mut Starting) -> bool {
        let observed = graph.observed();
        let waits_for_the_runner = |index: usize| {
            let id = graph.nodes[index].descriptor.id();
            let node = observed.components.get(id);
            node.is_some_and(|node| match node.lifecycle {
                ComponentLifecycle::Starting => true,
                ComponentLifecycle::Running => !graph.data_flow.view().works(id),
                _ => false,
            })
        };
        let does = |index: &usize| self.active.get(index).map(|active| active.operation);
        let mut selected = group.selected.iter();
        if selected.any(|index| does(index) == Some(Operation::Start)) {
            return true;
        }
        let mut selected = group.selected.iter();
        let waits = group.reply.is_some()
            && selected.any(|index| {
                does(index) == Some(Operation::Process) && waits_for_the_runner(*index)
            });
        waits && group.waits_for_the_runner(graph)
    }

    /// Finishes `group` once every member is decided and no start of a
    /// member goes on: publishes its report and answers its caller.
    fn finish_start_group(&mut self, graph: &Graph, group: &mut Starting) -> GraphResult<bool> {
        if group.pending.is_empty() && !self.is_still_starting(graph, group) {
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
            if let Some(reply) = group.reply.take() {
                let _ = reply.send(Ok(report));
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Answers queued handle starts for `component`, which a later stop
    /// supersedes; otherwise they would restart the component afterwards. Returns whether there
    /// was one.
    pub(super) fn supersede_queued_starts(
        &mut self,
        graph: &Graph,
        component: &ComponentId,
    ) -> bool {
        let is_superseded = |queued: &PendingHandleRequest| queued.starts(component);
        if !self.handle_requests.iter().any(is_superseded) {
            return false;
        }
        let (superseded, retained): (VecDeque<_>, VecDeque<_>) =
            std::mem::take(&mut self.handle_requests)
                .into_iter()
                .partition(is_superseded);
        self.handle_requests = retained;
        for start in superseded {
            match start.request {
                HandleRequest::Start {
                    asked: Asked::Start,
                    reply,
                    ..
                } => {
                    let _ = reply.send(Ok(report_of(graph, component.clone(), taken_back(graph))));
                }
                request => request.reject(GraphError::StartSuperseded {
                    component: component.clone(),
                }),
            }
        }
        true
    }
}
