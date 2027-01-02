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

//! Draining groups: the members of a stop or of a pause, in the order of the data.

use super::*;

impl Operations {
    /// Begins a stop with a drain, or a pause, of `selected`. A member of a stop is
    /// Stopping from here on: its hook `stop` comes when the group has drained
    /// (`spec/graph_flow.qnt`, G4).
    pub(super) fn begin_drain(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: DrainReply,
    ) {
        self.drain(graph, selected, reply, false);
    }

    /// The same for the stop of the instance, which ends no failure and builds nothing
    /// (`stop` in `spec/drasilib_unit.qnt`).
    pub(super) fn begin_stop_of_the_instance(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: oneshot::Sender<GraphResult<StopReport>>,
    ) {
        self.drain(graph, selected, DrainReply::Stop(reply), true);
    }

    fn drain(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: DrainReply,
        of_the_instance: bool,
    ) {
        if self.conflicts(&selected, false) {
            reply.reject(GraphError::OperationInProgress);
            return;
        }
        let Some(deadline) = tokio::time::Instant::now().checked_add(graph.cleanup_timeout) else {
            reply.reject(GraphError::internal(
                "drain deadline is no longer representable",
            ));
            return;
        };
        self.suspended_starts.extend(&selected);
        if matches!(reply, DrainReply::Stop(_)) {
            if !of_the_instance {
                self.builds_again_after_a_stop(graph, &selected);
            }
            for index in &selected {
                self.pending_auto_start.remove(index);
            }
            update(graph, |state| {
                for index in &selected {
                    let id = graph.nodes[*index].descriptor.id();
                    if let Some(node) = state.components.get_mut(id) {
                        if node.realization == RealizationState::Created && is_started(node) {
                            node.lifecycle = ComponentLifecycle::Stopping;
                            node.transition_time = Utc::now();
                        }
                    }
                }
            });
        }
        self.draining.push(Draining {
            pending: selected.clone(),
            selected,
            failed: BTreeMap::new(),
            deadline,
            of_the_instance,
            reply,
        });
    }

    /// When a drain ends by force, a start does not wait for the runner any more, or a `dispose`
    /// that failed is called again.
    pub(super) fn next_deadline(&self) -> Option<tokio::time::Instant> {
        let groups = self.draining.iter().map(|group| group.deadline);
        let starts = self.starting.iter().filter(|group| !group.has_waited);
        let of_the_change = self.next_try_of_the_change();
        groups
            .chain(starts.filter_map(|group| group.waits_until))
            .chain(self.next_switch_deadline())
            .chain(of_the_change)
            .min()
    }

    /// Whether a stop that still drains has this member.
    pub(super) fn drains_for_a_stop(&self, index: usize) -> bool {
        self.draining.iter().any(|group| {
            matches!(group.reply, DrainReply::Stop(_)) && group.selected.contains(&index)
        })
    }

    // INVARIANT: the observed state has an entry for every node of this graph.
    #[allow(clippy::expect_used)]
    pub(super) fn pause_for_drain(&mut self, graph: &Graph, index: usize, ask: Ask) {
        if let Some(active) = self
            .active
            .get(&index)
            .filter(|active| active.operation == Operation::Process)
        {
            self.quiescing.insert(index);
            // A new drain supersedes the previous drain's withdrawn pause request.
            self.resume_after_quiesce.remove(&index);
            active.asked.send_replace(Some(ask));
            active
                .withdrawn
                .store(false, std::sync::atomic::Ordering::Release);
            update(graph, |state| {
                let node = state
                    .components
                    .get_mut(graph.nodes[index].descriptor.id())
                    .expect("component");
                // A pause is valid only for a component that starts or runs
                // (`spec/component_state.qnt`). One that failed while its
                // processing still ends keeps its state, and so does a
                // member of a stop.
                if matches!(
                    node.lifecycle,
                    ComponentLifecycle::Starting | ComponentLifecycle::Running
                ) {
                    node.lifecycle = ComponentLifecycle::Quiescing;
                }
            });
        }
    }

    /// Withdraws a pause. A member goes on by itself when its work has ended: the
    /// completion starts it again.
    pub(super) fn resume_quiescing(&mut self, selected: &BTreeSet<usize>) {
        for index in selected {
            if !self.quiescing.contains(index) {
                continue;
            }
            let Some(active) = self.active.get(index) else {
                continue;
            };
            active
                .withdrawn
                .store(true, std::sync::atomic::Ordering::Release);
            self.resume_after_quiesce.insert(*index);
            // The runner cannot take back a drain, so it ends at once, and the step that
            // is cut comes again. The component is Running when it works again, and not
            // before.
            active.asked.send_if_modified(|asked| {
                let drains = *asked == Some(Ask::Stop(StopMode::Drain));
                if drains {
                    *asked = Some(Ask::Stop(StopMode::Abort));
                }
                drains
            });
        }
    }

    /// A pause that reached its time limit is withdrawn.
    fn withdraw_pause(
        &mut self,
        graph: &Graph,
        selected: &BTreeSet<usize>,
        reply: oneshot::Sender<GraphResult<Vec<ComponentId>>>,
    ) {
        for index in selected {
            self.suspended_starts.remove(index);
        }
        self.resume_quiescing(selected);
        let ids = selected
            .iter()
            .map(|index| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let error = GraphError::ReconciliationTimeout;
        let error = match reconcile::resume(graph, self, &ids) {
            Ok(()) => error,
            Err(cleanup) => GraphError::Cleanup {
                primary: Some(Box::new(error)),
                errors: vec![cleanup],
            },
        };
        let _ = reply.send(Err(error));
    }

    /// A stop that reached its time limit forces the members that still drain, and its
    /// answer names them.
    fn cut_drain(&self, graph: &Graph, group: &mut Draining) {
        for index in std::mem::take(&mut group.pending) {
            if self
                .active
                .get(&index)
                .is_some_and(|active| active.operation == Operation::Process)
            {
                let timeout = GraphError::StopTimeout {
                    component: graph.nodes[index].descriptor.id().clone(),
                };
                group
                    .failed
                    .entry(index)
                    .or_insert_with(|| failure(timeout, FailurePhase::Stop));
            }
        }
    }

    pub(super) fn advance_drains(&mut self, graph: &Graph) -> GraphResult<()> {
        for mut group in std::mem::take(&mut self.draining) {
            let stops = matches!(group.reply, DrainReply::Stop(_));
            if tokio::time::Instant::now() >= group.deadline {
                match group.reply {
                    DrainReply::Stop(_) => self.cut_drain(graph, &mut group),
                    DrainReply::Quiesce(reply) => {
                        self.withdraw_pause(graph, &group.selected, reply);
                        continue;
                    }
                }
            }
            // Stable registration indices need not follow dependencies.
            // Removing an upstream must unblock its subscribers in this pass.
            for index in graph.order.iter().copied() {
                if !group.pending.contains(&index) {
                    continue;
                }
                let processing = self
                    .active
                    .get(&index)
                    .is_some_and(|active| active.operation == Operation::Process);
                if !processing {
                    group.pending.remove(&index);
                    continue;
                }
                let asked =
                    self.quiescing.contains(&index) && !self.resume_after_quiesce.contains(&index);
                let follows = graph.snapshot.edges.iter().any(|edge| {
                    graph.ids[&edge.definition.to.component] == index
                        && group
                            .pending
                            .contains(&graph.ids[&edge.definition.from.component])
                });
                if !asked && !follows {
                    let ask = if stops {
                        Ask::Stop(StopMode::Drain)
                    } else {
                        Ask::Pause
                    };
                    self.pause_for_drain(graph, index, ask);
                }
            }
            if !group.pending.is_empty() {
                self.draining.push(group);
                continue;
            }
            for index in &group.selected {
                self.suspended_starts.remove(index);
            }
            match group.reply {
                DrainReply::Stop(reply) => self.begin_stop_reply(
                    graph,
                    group.selected,
                    group.failed,
                    group.of_the_instance,
                    reply,
                )?,
                DrainReply::Quiesce(reply) => {
                    let _ = reply.send(Ok(group
                        .selected
                        .iter()
                        .map(|index| graph.nodes[*index].descriptor.id().clone())
                        .collect()));
                }
            }
        }
        Ok(())
    }
}

/// Whether the component is in a state from which a stop goes through Stopping.
pub(super) fn is_started(node: &ObservedComponent) -> bool {
    matches!(
        node.lifecycle,
        ComponentLifecycle::Starting
            | ComponentLifecycle::Running
            | ComponentLifecycle::Quiescing
            | ComponentLifecycle::Quiesced
    )
}

pub(super) async fn drain_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
