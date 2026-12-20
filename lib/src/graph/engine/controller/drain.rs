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

//! Draining groups: quiescing members and the finite feedback drain.

use super::*;

impl Operations {
    pub(super) fn begin_drain(
        &mut self,
        graph: &Graph,
        selected: BTreeSet<usize>,
        reply: DrainReply,
    ) {
        if self.conflicts(&selected, false) {
            reply.reject(GraphError::OperationInProgress);
            return;
        }
        let Some(next) = self.next_drain.checked_add(1) else {
            reply.reject(GraphError::internal("drain operation identity exhausted"));
            return;
        };
        let Some(deadline) = tokio::time::Instant::now().checked_add(graph.cleanup_timeout) else {
            reply.reject(GraphError::internal(
                "drain deadline is no longer representable",
            ));
            return;
        };
        self.next_drain = next;
        let feedback =
            if let Some(activity) = graph.feedback.as_ref().filter(|_| {
                selected.len() == graph.ids.len() && matches!(reply, DrainReply::Stop(_))
            }) {
                let mut producers = BTreeSet::new();
                // Validate all bindings before fencing anything.
                let admissions = match selected
                    .iter()
                    .map(|&index| {
                        let contract = graph.components[index].recovery_contract()?;
                        if contract.source_admission.is_none()
                            && matches!(
                                graph.nodes[index].role,
                                crate::graph::ComponentRole::Source
                                    | crate::graph::ComponentRole::Service
                            )
                        {
                            producers.insert(index);
                        }
                        Ok((index, contract.source_admission))
                    })
                    .collect::<GraphResult<Vec<_>>>()
                {
                    Ok(admissions) => admissions,
                    Err(error) => {
                        reply.reject(error);
                        return;
                    }
                };
                activity.begin();
                for (index, admission) in admissions {
                    if let Some(admission) = admission {
                        admission.wake_feedback();
                        update(graph, |state| {
                            // INVARIANT: the observed state has an entry for every node of this graph.
                            #[allow(clippy::expect_used)]
                            let node = state
                                .components
                                .get_mut(graph.nodes[index].descriptor.id())
                                .expect("component");
                            node.lifecycle = ComponentLifecycle::Quiescing;
                            node.transition_time = Utc::now();
                        });
                    }
                }
                for &index in &producers {
                    self.pause_for_drain(graph, index, false);
                }
                Some(FeedbackDrain {
                    producers,
                    waiting: None,
                    sealed: false,
                })
            } else {
                None
            };
        self.suspended_starts.extend(&selected);
        if matches!(reply, DrainReply::Stop(_)) {
            for index in &selected {
                // Observers are not delivery obligations: the drain must not
                // wait for one that is not reading.
                graph.components[*index].set_observers_released(true);
                self.pending_auto_start.remove(index);
                self.supersede_queued_starts(graph.nodes[*index].descriptor.id());
            }
        }
        self.draining.push(Draining {
            feedback,
            id: next,
            pending: selected.clone(),
            selected,
            waiting: BTreeMap::new(),
            deadline,
            reply,
        });
    }

    pub(super) fn next_drain_deadline(&self) -> Option<tokio::time::Instant> {
        self.draining.iter().map(|group| group.deadline).min()
    }

    // INVARIANT: the observed state has an entry for every node of this graph.
    #[allow(clippy::expect_used)]
    pub(super) fn pause_for_drain(&mut self, graph: &Graph, index: usize, temporary: bool) {
        if let Some(active) = self
            .active
            .get(&index)
            .filter(|active| active.operation == Operation::Process)
        {
            self.quiescing.insert(index);
            // A new drain supersedes the previous drain's withdrawn pause request.
            self.resume_after_quiesce.remove(&index);
            active
                .pause_component
                .store(temporary, std::sync::atomic::Ordering::Release);
            active.quiesce.send_replace(true);
            update(graph, |state| {
                let node = state
                    .components
                    .get_mut(graph.nodes[index].descriptor.id())
                    .expect("component");
                // A pause is valid only for a component that starts or runs
                // (`spec/component_state.qnt`). One that failed while its
                // processing still ends keeps its state.
                if matches!(
                    node.lifecycle,
                    ComponentLifecycle::Starting | ComponentLifecycle::Running
                ) {
                    node.lifecycle = ComponentLifecycle::Quiescing;
                }
            });
        }
    }

    /// A quiescing producer can stay blocked on a subscriber that no longer
    /// processes, such as a query stopped before shutdown. A stop waits only
    /// for subscribers that are processing: a send to a subscriber that is not, or
    /// that waits on an observer that is not reading (an application that
    /// stopped reading its channel), is abandoned, and the component
    /// publishes it again when it starts.
    pub(super) fn release_blocked_sends(&self, graph: &Graph, index: usize) {
        let Some(active) = self.active.get(&index) else {
            return;
        };
        let stalled = graph.edges.values().any(|edge| {
            let subscriber = graph.ids[&edge.definition.to.component];
            graph.ids[&edge.definition.from.component] == index
                && (graph.components[subscriber].observers_stalled()
                    || !self
                        .active
                        .get(&subscriber)
                        .is_some_and(|subscriber| subscriber.operation == Operation::Process))
        });
        if stalled
            && !active
                .released_sends
                .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            active.quiesce.send_replace(true);
        }
    }

    // INVARIANT: the observed state has an entry for every node of this graph.
    #[allow(clippy::expect_used)]
    pub(super) fn resume_quiescing(&mut self, graph: &Graph, selected: &BTreeSet<usize>) {
        for index in selected {
            if self.quiescing.contains(index) {
                if let Some(active) = self.active.get(index) {
                    active.quiesce.send_replace(false);
                    self.resume_after_quiesce.insert(*index);
                    update(graph, |state| {
                        let node = state
                            .components
                            .get_mut(graph.nodes[*index].descriptor.id())
                            .expect("component");
                        if node.failure.is_none() {
                            node.lifecycle = ComponentLifecycle::Running;
                        }
                    });
                }
            }
        }
    }

    pub(super) fn fail_drain(&mut self, graph: &Graph, group: Draining, error: GraphError) {
        if let Some(abort) = group
            .feedback
            .as_ref()
            .and_then(|feedback| feedback.waiting.as_ref())
        {
            abort.abort();
        }
        for abort in group.waiting.values() {
            abort.abort();
        }
        for index in &group.selected {
            self.suspended_starts.remove(index);
            if matches!(group.reply, DrainReply::Stop(_)) {
                graph.components[*index].set_observers_released(false);
            }
        }
        self.resume_quiescing(graph, &group.selected);
        let ids = group
            .selected
            .iter()
            .map(|index| graph.nodes[*index].descriptor.id().clone())
            .collect();
        let error = match reconcile::resume(graph, self, &ids) {
            Ok(()) => error,
            Err(cleanup) => GraphError::Cleanup {
                primary: Some(Box::new(error)),
                errors: vec![cleanup],
            },
        };
        group.reply.reject(error);
    }

    // INVARIANT: feedback drain
    #[allow(clippy::expect_used)]
    pub(super) fn complete_drain(&mut self, graph: &Graph, completion: DrainCompletion) {
        let Some(position) = self
            .draining
            .iter()
            .position(|group| group.id == completion.group)
        else {
            return;
        };
        let Some(index) = completion.index else {
            let feedback = self.draining[position]
                .feedback
                .as_mut()
                .expect("feedback drain");
            feedback.waiting = None;
            match completion.result {
                Ok(()) => {
                    feedback.sealed = true;
                    for index in self.draining[position].selected.clone() {
                        self.pause_for_drain(graph, index, false);
                    }
                }
                Err(error) => {
                    let group = self.draining.remove(position);
                    self.fail_drain(graph, group, error);
                }
            }
            return;
        };
        if self.draining[position].waiting.remove(&index).is_none() {
            // A drain abandoned for a stalled subscriber (advance_drains).
            return;
        }
        match completion.result {
            Ok(()) => self.pause_for_drain(
                graph,
                index,
                matches!(self.draining[position].reply, DrainReply::Quiesce(_)),
            ),
            Err(error) => {
                let group = self.draining.remove(position);
                self.fail_drain(graph, group, error);
            }
        }
    }

    pub(super) fn advance_drains(
        &mut self,
        graph: &Graph,
        controls: &PipeGuard,
    ) -> GraphResult<()> {
        for mut group in std::mem::take(&mut self.draining) {
            // A failed subscriber cannot satisfy an already installed handled
            // drain. Retain its actual cause instead of waiting for the deadline.
            // A rejected control notification that did not damage the
            // generation only degrades the component; it does not prevent the
            // drain. Any other recorded failure does.
            if let Some(cause) = group.selected.iter().find_map(|index| {
                if group.feedback.is_none() && !group.waiting.contains_key(index) {
                    return None;
                }
                let observed = graph.observed();
                let node = &observed.components[graph.nodes[*index].descriptor.id()];
                node.failure
                    .as_ref()
                    .filter(|failure| {
                        node.lifecycle == ComponentLifecycle::Failed
                            || failure.phase != FailurePhase::Control
                    })
                    .map(|failure| failure.cause.clone())
            }) {
                self.fail_drain(graph, group, GraphError::Reported { cause });
                continue;
            }
            if tokio::time::Instant::now() >= group.deadline {
                self.fail_drain(graph, group, GraphError::ReconciliationTimeout);
                continue;
            }
            let result = (|| {
                if let Some(feedback) = &mut group.feedback {
                    if feedback.sealed {
                        group.pending.retain(|index| {
                            self.active
                                .get(index)
                                .is_some_and(|active| active.operation == Operation::Process)
                        });
                    } else if feedback.waiting.is_none()
                        && !feedback.producers.iter().any(|index| {
                            self.active
                                .get(index)
                                .is_some_and(|active| active.operation == Operation::Process)
                        })
                    {
                        // INVARIANT: feedback enabled
                        #[allow(clippy::expect_used)]
                        let activity = graph.feedback.as_ref().expect("feedback enabled").clone();
                        let pipes = controls
                            .0
                            .iter()
                            .map(|(edge, control)| (*edge, control.clone()))
                            .collect::<Vec<_>>();
                        let deadline = group.deadline;
                        let id = group.id;
                        let identity = super::super::execution::GraphIdentity {
                            graph: graph.snapshot.id.clone(),
                            run_epoch: graph.observed().run_epoch,
                            phase: FailurePhase::Stop,
                        };
                        let (abort, registration) = AbortHandle::new_pair();
                        let joined = graph.tasks.drains.spawn(
                            identity.clone(),
                            abort.clone(),
                            async move {
                                let result = identity
                                    .run(async {
                                        Abortable::new(
                                            tokio::time::timeout_at(deadline, async {
                                                loop {
                                                    let changed = activity.changed.notified();
                                                    tokio::pin!(changed);
                                                    changed.as_mut().enable();
                                                    if let Some(epoch) = activity.idle_epoch() {
                                                        let mut idle = true;
                                                        for (edge, pipe) in &pipes {
                                                            if !pipe.is_idle().await.map_err(
                                                                |source| GraphError::Pipe {
                                                                    edge: *edge,
                                                                    source,
                                                                },
                                                            )? {
                                                                idle = false;
                                                                break;
                                                            }
                                                        }
                                                        if idle && activity.seal(epoch) {
                                                            return Ok(());
                                                        }
                                                    }
                                                    changed.await;
                                                }
                                            }),
                                            registration,
                                        )
                                        .await
                                        .map_err(|_| GraphError::Cancelled)?
                                        .map_err(|_| GraphError::ReconciliationTimeout)?
                                    })
                                    .await;
                                DrainCompletion {
                                    group: id,
                                    index: None,
                                    result,
                                }
                            },
                        )?;
                        feedback.waiting = Some(abort);
                        self.drain_futures.push(
                            async move {
                                joined.await.unwrap_or_else(|error| DrainCompletion {
                                    group: id,
                                    index: None,
                                    result: Err(error),
                                })
                            }
                            .boxed(),
                        );
                    }
                    return Ok(());
                }
                // Stable registration indices need not follow dependencies.
                // Removing an upstream must unblock its subscribers in this pass.
                for index in graph.order.iter().copied() {
                    if !group.pending.contains(&index) {
                        continue;
                    }
                    // A stop does not wait for a subscriber that is not reading:
                    // it stops at once, and what it has not handled stays
                    // unconfirmed for its next start.
                    if matches!(group.reply, DrainReply::Stop(_))
                        && !self.quiescing.contains(&index)
                        && graph.components[index].observers_stalled()
                        && self
                            .active
                            .get(&index)
                            .is_some_and(|active| active.operation == Operation::Process)
                    {
                        if let Some(abort) = group.waiting.remove(&index) {
                            abort.abort();
                        }
                        self.pause_for_drain(graph, index, false);
                        continue;
                    }
                    if group.waiting.contains_key(&index) {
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
                    if self.quiescing.contains(&index)
                        && !self.resume_after_quiesce.contains(&index)
                    {
                        if matches!(group.reply, DrainReply::Stop(_)) {
                            self.release_blocked_sends(graph, index);
                        }
                        continue;
                    }
                    let incoming: Vec<_> = graph
                        .edges
                        .iter()
                        .filter(|(edge_index, edge)| {
                            graph.ids[&edge.definition.to.component] == index
                                && group
                                    .selected
                                    .contains(&graph.ids[&edge.definition.from.component])
                                && !self.invalidated_bindings.contains(edge_index)
                        })
                        .collect();
                    if incoming.iter().any(|(_, edge)| {
                        group
                            .pending
                            .contains(&graph.ids[&edge.definition.from.component])
                    }) {
                        continue;
                    }
                    let mut drains = Vec::new();
                    for (&edge_index, edge) in incoming {
                        let from = graph.ids[&edge.definition.from.component];
                        let progress = if let Some(active) = self.active.get(&from) {
                            active
                                .outputs
                                .iter()
                                .find(|(edge, _)| *edge == edge_index)
                                .map(|(_, progress)| progress.clone())
                        } else {
                            graph.components[from]
                                .take()?
                                .outputs
                                .iter()
                                .find(|output| output.edge == edge_index)
                                .map(|output| output.progress.clone())
                        };
                        if let Some(progress) = progress {
                            let control =
                                controls.0.get(&edge_index).cloned().ok_or_else(|| {
                                    GraphError::internal("bound edge has no drain control")
                                })?;
                            drains.push((edge_index, progress, control));
                        }
                    }
                    if drains.is_empty() {
                        self.pause_for_drain(
                            graph,
                            index,
                            matches!(group.reply, DrainReply::Quiesce(_)),
                        );
                        if matches!(group.reply, DrainReply::Stop(_)) {
                            self.release_blocked_sends(graph, index);
                        }
                        continue;
                    }
                    let id = group.id;
                    let deadline = group.deadline;
                    let slot = graph.components[index].clone();
                    let identity = super::super::execution::Identity {
                        epoch: graph.observed().components[&slot.id].operation,
                        slot,
                        phase: FailurePhase::Stop,
                        action: "drain inputs",
                    };
                    let (abort, registration) = AbortHandle::new_pair();
                    let joined =
                        graph
                            .tasks
                            .drains
                            .spawn(identity.clone(), abort.clone(), async move {
                                let result = identity
                                    .run(async {
                                        Abortable::new(
                                            async {
                                                tokio::time::timeout_at(deadline, async {
                                                    for (edge, progress, control) in drains {
                                                        progress
                                                            .drained(edge, control.as_ref())
                                                            .await?;
                                                    }
                                                    Ok(())
                                                })
                                                .await
                                                .map_err(|_| GraphError::ReconciliationTimeout)?
                                            },
                                            registration,
                                        )
                                        .await
                                        .unwrap_or(Err(GraphError::Cancelled))
                                    })
                                    .await;
                                DrainCompletion {
                                    group: id,
                                    index: Some(index),
                                    result,
                                }
                            })?;
                    group.waiting.insert(index, abort);
                    self.drain_futures.push(
                        async move {
                            joined.await.unwrap_or_else(|error| DrainCompletion {
                                group: id,
                                index: Some(index),
                                result: Err(error),
                            })
                        }
                        .boxed(),
                    );
                }
                Ok(())
            })();
            if let Err(error) = result {
                self.fail_drain(graph, group, error);
            } else if group.pending.is_empty() {
                for index in &group.selected {
                    self.suspended_starts.remove(index);
                }
                match group.reply {
                    DrainReply::Stop(reply) => self.begin_stop(graph, group.selected, reply)?,
                    DrainReply::Quiesce(reply) => {
                        let _ = reply.send(Ok(group
                            .selected
                            .iter()
                            .map(|index| graph.nodes[*index].descriptor.id().clone())
                            .collect()));
                    }
                }
            } else {
                self.draining.push(group);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) async fn quiesce_before_stop(
    graph: &Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    selected: &BTreeSet<usize>,
) -> GraphResult<()> {
    // An incomplete start/constructor has no processing boundary to drain.
    // Already-running members still quiesce even while other members start.
    let processing: BTreeSet<_> = selected
        .iter()
        .copied()
        .filter(|index| {
            operations
                .active
                .get(index)
                .is_none_or(|active| active.operation == Operation::Process)
        })
        .collect();
    // Keep the group's pending members so a drain cannot finish its start report early.
    let previous = std::mem::replace(&mut operations.suspended_starts, selected.clone());
    let result = reconcile::quiesce(graph, operations, controls, cancel, processing).await;
    operations.suspended_starts = previous;
    result.map(|_| ())
}

pub(super) async fn drain_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
