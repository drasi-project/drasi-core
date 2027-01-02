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

//! Completing and failing operations reported by member tasks.

use super::*;
use crate::graph::LifecycleState;

/// The failure of the creation itself, without a failure of the clean-up after it.
pub(super) fn creation_failure(failed: ComponentFailure) -> ComponentFailure {
    let GraphError::Cleanup {
        primary: Some(primary),
        ..
    } = failed.cause.as_ref()
    else {
        return failed;
    };
    let GraphError::Reported { cause } = primary.as_ref() else {
        return failed;
    };
    let cause = cause.clone();
    let phase = super::super::addition::creation_phase(&cause);
    failure(GraphError::Reported { cause }, phase)
}

impl Operations {
    // INVARIANT: validated active operation; component; added component; outgoing relationship;
    // creation and the staged object handled above
    #[allow(clippy::expect_used, clippy::unreachable)]
    pub(super) fn complete(
        &mut self,
        graph: &Graph,
        mut completion: Completion,
    ) -> GraphResult<()> {
        let store_has_failed = graph.data_flow.store_has_failed();
        if completion.operation.place() == Place::Staged {
            if store_has_failed && completion.operation == Operation::Stage {
                // No build has failed for it, and the object is still wanted.
                let is_built = matches!(completion.result, Ok(Ok(())));
                completion.result = Ok(is_built.then_some(()).ok_or(GraphError::Cancelled));
            }
            self.complete_staged(graph, completion);
            return Ok(());
        }
        let Some(active) = self.active.get(&completion.index) else {
            log::debug!("Ignoring completion for an operation that is no longer active");
            return Ok(());
        };
        let slot = &graph.components[completion.index];
        if active.epoch != completion.epoch || slot.generation() != completion.generation {
            log::debug!("Ignoring completion for an obsolete component generation or operation");
            return Ok(());
        }
        let mut active = self
            .active
            .remove(&completion.index)
            .expect("validated active operation");
        if store_has_failed && self.ends_with_the_store(graph, &mut active, &mut completion) {
            self.stop_after_abort.remove(&completion.index);
            return Ok(());
        }
        // The dispose that follows this stop, if the stop succeeds.
        let dispose_after = if completion.operation == Operation::Stop {
            self.dispose_after_stop.remove(&completion.index)
        } else {
            None
        };
        if self.stop_after_abort.remove(&completion.index) {
            let result = completion
                .result
                .map_err(|_| GraphError::Cancelled)
                .and_then(|result| result);
            let interrupted_failure = result
                .err()
                .filter(|error| !matches!(error.underlying(), GraphError::Cancelled))
                .map(|error| failure(slot.preserve_failure(error), completion.operation.phase()));
            if let Some(reply) = active.reply {
                let _ = reply.send(Err(GraphError::Cancelled));
            }
            self.quiescing.remove(&completion.index);
            if let Some(failure) = interrupted_failure
                .as_ref()
                .filter(|_| completion.operation == Operation::Process)
            {
                slot.stop_aborts
                    .store(true, std::sync::atomic::Ordering::Release);
                if self.fails_in_a_stop(completion.index, failure) {
                    self.failure_stop.insert(completion.index);
                }
            }
            if let Some(failure) = interrupted_failure {
                update(graph, |state| {
                    state
                        .components
                        .get_mut(&slot.id)
                        .expect("component")
                        .failure = Some(failure)
                });
            }
            if let Some(cause) = slot.damage() {
                // A component that is started goes through Stopping. It stays
                // there while the stop that this abort was for is queued, and
                // is Failed when that stop has returned.
                let stop_follows = self.failure_stop.contains(&completion.index)
                    || self
                        .stopping
                        .iter()
                        .any(|group| group.pending.contains(&completion.index));
                super::publish_stopping_if_started(graph, &slot.id);
                update(graph, |state| {
                    let node = state.components.get_mut(&slot.id).expect("component");
                    if !node
                        .failure
                        .as_ref()
                        .is_some_and(|failure| failure.cause.damages_generation())
                    {
                        node.failure = Some(failure(
                            GraphError::Reported { cause },
                            completion.operation.phase(),
                        ));
                    }
                    if !(stop_follows
                        && node.realization == RealizationState::Created
                        && node.lifecycle == ComponentLifecycle::Stopping)
                    {
                        node.lifecycle = ComponentLifecycle::Failed;
                    }
                    node.health = ComponentHealth::Unavailable;
                });
            }
            // A construction that is cancelled is a failed creation. An
            // update of a built object that is cancelled leaves the state as
            // it is: the stop that follows goes on.
            if completion.operation == Operation::Create {
                let is_supplied = graph.snapshot.has_a_supplied_object(&slot.id);
                update(graph, |state| {
                    let node = state.components.get_mut(&slot.id).expect("component");
                    node.realization = RealizationState::CreationFailed;
                    if slot.damage().is_none() {
                        let mut failure = failure(GraphError::Cancelled, FailurePhase::Creation);
                        if is_supplied {
                            failure.disposition = FailureDisposition::Terminal;
                        }
                        node.failure = Some(failure);
                        node.lifecycle = ComponentLifecycle::Stopped;
                    }
                });
            }
            return Ok(());
        }
        let mut result = completion.result.map_err(|_| GraphError::Cancelled)?;
        let mut exchanged = None;
        if completion.operation == Operation::Stop {
            exchanged = slot.exchanged.lock_recover().take();
            if let Some(exchanged) = &mut exchanged {
                // The stop has returned, so what failed or was cut after it is the start of
                // the new object.
                if let Err(error) = std::mem::replace(&mut result, Ok(())) {
                    exchanged.not_placed.get_or_insert(error);
                }
            } else if result.is_ok() {
                self.stops_without_exchange(graph, completion.index);
            }
        }
        if completion.operation != Operation::Process {
            self.dependencies_changed();
        }
        if !completion.operation.is_cleanup() && result.is_ok() {
            if let Some(cause) = slot.damage() {
                result = Err(GraphError::Reported { cause });
            }
        }
        if completion.operation == Operation::Start
            && matches!(&result, Err(error) if matches!(error.underlying(), GraphError::StartSuperseded { .. }))
        {
            self.withdraw_start(graph, completion.index);
            if let Some(reply) = active.reply {
                let _ = reply.send(result);
            }
            return Ok(());
        }
        let id = &slot.id;
        if completion.operation == Operation::Reconfigure {
            // An update in place that the object takes publishes no state. One that it
            // refuses is the failure of the component (`update` in
            // `spec/drasilib_unit.qnt`).
            if let Err(error) = result {
                let Some(error) = self.refuses_in_place(graph, completion.index, error) else {
                    return Ok(());
                };
                let failed =
                    self.fail_operation(graph, completion.index, completion.operation, error)?;
                report_creation(graph, id, CreationOutcome::CreationFailed(failed));
            }
            return Ok(());
        }
        if completion.operation == Operation::Create && result.is_ok() {
            if let Some(failure) = &graph.observed().components[id].failure {
                result = Err(GraphError::Reported {
                    cause: failure.cause.clone(),
                });
            }
        }
        if completion.operation == Operation::Process
            && graph.observed().components[id].lifecycle == ComponentLifecycle::Starting
        {
            if slot
                .processing_ready
                .load(std::sync::atomic::Ordering::Acquire)
            {
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.started = true;
                    node.lifecycle = ComponentLifecycle::Running;
                });
            } else if result.is_ok() {
                result = Err(GraphError::StartupIncomplete);
            }
        }
        if completion.operation == Operation::Create {
            let retire_failed_creation = result.is_err()
                && slot
                    .take()
                    .is_ok_and(|lease| lease.component.is_constructed() && !lease.disposed);
            let outcome = match result {
                Ok(()) => {
                    let waiting = binding_waits(graph, id);
                    let connected = waiting.is_empty();
                    update(graph, |state| {
                        let node = state.components.get_mut(id).expect("added component");
                        node.realization = if connected {
                            RealizationState::Created
                        } else {
                            RealizationState::Blocked
                        };
                        node.failure = None;
                        node.waiting_for = waiting;
                        node.transition_time = Utc::now();
                    });
                    record_what_does_not_fit(graph, id);
                    if connected {
                        CreationOutcome::Created
                    } else {
                        CreationOutcome::Blocked {
                            dependencies: Vec::new(),
                            resources: Vec::new(),
                        }
                    }
                }
                Err(error) => {
                    let phase = super::super::addition::creation_phase(&error);
                    let mut failure = failure(error, phase);
                    if graph.snapshot.has_a_supplied_object(id) {
                        // The graph can build no other object.
                        failure.disposition = FailureDisposition::Terminal;
                    }
                    update(graph, |state| {
                        let node = state.components.get_mut(id).expect("added component");
                        // A declaration mismatch with a bound resource blocks
                        // the node until either side changes.
                        node.realization = if failure.phase == FailurePhase::Binding {
                            RealizationState::Blocked
                        } else if retire_failed_creation {
                            // The clean-up of the object that was not finished is a
                            // part of the creation (`spec/component_state.qnt`): the
                            // component is CreationFailed when its `dispose` returned.
                            RealizationState::Creating
                        } else {
                            RealizationState::CreationFailed
                        };
                        node.health = ComponentHealth::Unavailable;
                        node.failure = Some(failure.clone());
                        node.transition_time = Utc::now();
                    });
                    CreationOutcome::CreationFailed(failure)
                }
            };
            report_creation(graph, id, outcome);
            if retire_failed_creation {
                self.launch_cleanup(
                    graph,
                    completion.index,
                    Operation::Dispose,
                    Some(Retirement::preserve(
                        crate::graph::DisposeReason::InitializationFailure,
                    )),
                )?;
            }
            return Ok(());
        }
        let mut succeeded = result.is_ok();
        if completion.operation == Operation::Start {
            // The new object can have got its place only now.
            self.follows_the_exchange(graph, completion.index);
        }
        match (completion.operation, result) {
            (Operation::Start, Ok(())) => {
                // A stop that came during the start has published Stopping.
                let stops = self.drains_for_a_stop(completion.index);
                let automatically_ready = slot
                    .processing_ready
                    .load(std::sync::atomic::Ordering::Acquire);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.lifecycle = if stops {
                        ComponentLifecycle::Stopping
                    } else if automatically_ready {
                        ComponentLifecycle::Running
                    } else {
                        ComponentLifecycle::Starting
                    };
                    node.health = ComponentHealth::Unknown;
                    node.failure = None;
                    node.started = automatically_ready;
                    node.transition_time = Utc::now();
                });
                for group in self
                    .starting
                    .iter_mut()
                    .filter(|group| group.selected.contains(&completion.index))
                {
                    group.outcomes.insert(id.clone(), StartOutcome::Started);
                }
                if stops {
                    self.paused.insert(completion.index);
                } else if self
                    .draining
                    .iter()
                    .any(|group| group.selected.contains(&completion.index))
                {
                    self.paused.insert(completion.index);
                    update(graph, |state| {
                        state.components.get_mut(id).expect("component").lifecycle =
                            ComponentLifecycle::Quiesced;
                    });
                } else {
                    if let Err(error) = self.launch(graph, completion.index, Operation::Process) {
                        succeeded = false;
                        self.fail_operation(graph, completion.index, Operation::Start, error)?;
                    }
                }
            }
            (Operation::Process, Ok(())) => {
                if self.quiescing.remove(&completion.index) {
                    self.paused.insert(completion.index);
                    if graph.observed().components[id].lifecycle == ComponentLifecycle::Stopping {
                        return Ok(());
                    }
                    update(graph, |state| {
                        let observed = state.components.get_mut(id).expect("component");
                        observed.lifecycle = ComponentLifecycle::Quiesced;
                        observed.transition_time = Utc::now();
                    });
                    if self.resume_after_quiesce.remove(&completion.index) {
                        self.paused.remove(&completion.index);
                        update(graph, |state| {
                            let node = state.components.get_mut(id).expect("component");
                            node.started &= slot
                                .processing_ready
                                .load(std::sync::atomic::Ordering::Acquire);
                            node.lifecycle = if node.started {
                                ComponentLifecycle::Running
                            } else {
                                ComponentLifecycle::Starting
                            };
                        });
                        if let Err(error) = self.launch(graph, completion.index, Operation::Process)
                        {
                            self.fail_operation(
                                graph,
                                completion.index,
                                Operation::Process,
                                error,
                            )?;
                        }
                    }
                    return Ok(());
                }
                self.exhausted.insert(completion.index);
                update(graph, |state| {
                    state.components.get_mut(id).expect("component").exhausted = true
                });
                update(graph, |state| {
                    let edges = state
                        .outgoing_relationships(id)
                        .filter(|(_, observed)| observed.binding == BindingState::Bound)
                        .map(|(edge, _)| edge.clone())
                        .collect::<Vec<_>>();
                    for edge in edges {
                        state
                            .relationships
                            .get_mut(&edge)
                            .expect("outgoing relationship")
                            .availability = DataAvailability::Exhausted;
                    }
                });
            }
            (Operation::Stop | Operation::Dispose, Ok(())) => {
                // The work failed when the stop had cut it: nobody has heard of that yet.
                let late = slot.take().ok().and_then(|mut it| it.late_failure.take());
                let late = late.map(|error| failure(error, FailurePhase::Processing));
                if let Some(late) = &late {
                    self.failure_stop.insert(completion.index);
                    self.fails_in_a_stop(completion.index, late);
                }
                // The stop of a component that failed: it is Failed now, and its outputs
                // stay unavailable, as they are after a failure.
                self.stop_again.remove(&completion.index);
                let before = self.failed_before_stop.remove(&completion.index);
                let before = before
                    .filter(|_| completion.operation == Operation::Stop && dispose_after.is_none());
                // The object that refused an update is not used again, whatever ended its work or
                // called its `stop` (U4).
                let refused = slot
                    .refusal()
                    .filter(|_| completion.operation == Operation::Stop && dispose_after.is_none());
                let failed = self.failure_stop.remove(&completion.index)
                    || before.is_some()
                    || refused.is_some();
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    if before.is_some() && !node.is_damaged() {
                        node.failure = before;
                    }
                    if late.is_some() {
                        node.failure = late;
                    }
                    if refused.is_some() && !node.is_damaged() && !node.update_failed() {
                        node.failure = refused;
                    }
                    if completion.operation == Operation::Dispose
                        && node.realization == RealizationState::Creating
                    {
                        // The clean-up of a failed creation is done.
                        node.failure = Some(match node.failure.take() {
                            Some(failed) => creation_failure(failed),
                            None => failure(GraphError::Cancelled, FailurePhase::Creation),
                        });
                        node.realization = RealizationState::CreationFailed;
                        node.deferred = false;
                    }
                    if completion.operation == Operation::Dispose
                        && node.realization != RealizationState::CreationFailed
                        && node.failure.as_ref().is_some_and(|failure| {
                            failure.phase == FailurePhase::Removal
                                && !failure.cause.damages_generation()
                        })
                    {
                        node.failure = None;
                    }
                    let creation_failure = (completion.operation == Operation::Dispose
                        && node.realization == RealizationState::CreationFailed)
                        .then(|| node.failure.clone())
                        .flatten();
                    // The exchange of the objects of a Blocked component is no stop of it: it is
                    // Blocked until the exchange says what it waits for now.
                    let waits =
                        (node.state() == LifecycleState::Blocked).then(|| node.waiting_for.clone());
                    node.record_stopped(if failed {
                        ComponentLifecycle::Failed
                    } else {
                        ComponentLifecycle::Stopped
                    });
                    if let Some(waits) = waits {
                        node.waiting_for = waits;
                    }
                    if creation_failure.is_some() {
                        node.failure = creation_failure;
                    }
                    node.health = if failed || slot.damage().is_some() {
                        ComponentHealth::Unavailable
                    } else {
                        ComponentHealth::Unknown
                    };
                    let edges = state
                        .outgoing_relationships(id)
                        .filter(|(_, observed)| {
                            !failed
                                && observed.binding == BindingState::Bound
                                && observed.availability != DataAvailability::Exhausted
                        })
                        .map(|(edge, _)| edge.clone())
                        .collect::<Vec<_>>();
                    for edge in edges {
                        state
                            .relationships
                            .get_mut(&edge)
                            .expect("outgoing relationship")
                            .availability = DataAvailability::Idle;
                    }
                });
                for group in self
                    .stopping
                    .iter_mut()
                    .filter(|group| group.selected.contains(&completion.index))
                {
                    group.pending.remove(&completion.index);
                    let outcome = match group.failed.remove(&completion.index) {
                        Some(failure) => StopOutcome::StopFailed(failure),
                        None => StopOutcome::Stopped,
                    };
                    group.outcomes.insert(id.clone(), outcome);
                }
                if let Some(exchanged) = exchanged {
                    self.complete_exchange(graph, completion.index, exchanged)?;
                }
            }
            (operation, Err(error)) => {
                // The object that works did not take its new settings, so its failure is the
                // one of an update.
                let operation = if operation == Operation::Process && slot.refusal().is_some() {
                    Operation::Reconfigure
                } else {
                    operation
                };
                self.fail_operation(graph, completion.index, operation, error)?;
            }
            (
                Operation::Create | Operation::Reconfigure | Operation::Stage | Operation::Discard,
                Ok(()),
            ) => {
                unreachable!("creation and the staged object are handled above")
            }
        }
        self.finish_stop(graph);
        if let Some(retirement) = dispose_after.filter(|_| succeeded) {
            // The stop is complete and published. The dispose runs as its own
            // operation, in Disposing, and answers the caller of the stop.
            match self.launch_cleanup(graph, completion.index, Operation::Dispose, retirement) {
                Ok(()) => {
                    if let Some(next) = self.active.get_mut(&completion.index) {
                        next.reply = active.reply;
                    }
                }
                Err(error) => {
                    let failed =
                        self.fail_operation(graph, completion.index, Operation::Dispose, error)?;
                    if let Some(reply) = active.reply {
                        let _ = reply.send(Err(GraphError::Reported {
                            cause: failed.cause,
                        }));
                    }
                }
            }
            return Ok(());
        }
        if let Some(reply) = active.reply {
            let result = if succeeded {
                Ok(())
            } else if let Some(failure) = &graph.observed().components[id].failure {
                Err(GraphError::Reported {
                    cause: failure.cause.clone(),
                })
            } else {
                Err(GraphError::Cancelled)
            };
            let _ = reply.send(result);
        }
        Ok(())
    }

    /// A stop took back a start whose hook was not called yet. That is no failure of the
    /// component and none of the stop (P9): the component is Stopped, and no hook is due.
    fn withdraw_start(&mut self, graph: &Graph, index: usize) {
        let id = &graph.components[index].id;
        self.pending_auto_start.remove(&index);
        super::publish_stopping_if_started(graph, id);
        let waiting = binding_waits(graph, id);
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.record_stopped(ComponentLifecycle::Stopped);
                node.waiting_for = waiting;
            }
        });
        let starting = self.starting.iter_mut();
        for group in starting.filter(|group| group.selected.contains(&index)) {
            group.outcomes.insert(id.clone(), taken_back(graph));
        }
        for group in &mut self.stopping {
            if group.pending.remove(&index) {
                group.outcomes.insert(id.clone(), StopOutcome::Stopped);
            }
        }
        self.finish_stop(graph);
    }

    // INVARIANT: component
    #[allow(clippy::expect_used)]
    pub(super) fn fail_operation(
        &mut self,
        graph: &Graph,
        index: usize,
        operation: Operation,
        error: GraphError,
    ) -> GraphResult<ComponentFailure> {
        self.quiescing.remove(&index);
        self.pending_auto_start.remove(&index);
        let slot = &graph.components[index];
        let id = &slot.id;
        let mut prior = graph.observed().components[id].failure.clone();
        let mut failure_stop_failed = false;
        if operation == Operation::Stop {
            self.stop_again.remove(&index);
            self.stop_failed.insert(index);
            if self.failure_stop.remove(&index) {
                if let Some(prior) = &prior {
                    self.failed_before_stop.insert(index, prior.clone());
                }
                failure_stop_failed = true;
            } else if let Some(before) = self.failed_before_stop.get(&index) {
                prior = Some(before.clone());
                failure_stop_failed = true;
            }
        }
        // The retry is of this hook, whatever the failure before it was (P8).
        let can_pass = error.failure_disposition();
        let error = if failure_stop_failed
            || operation == Operation::Dispose
                && matches!(
                    graph.observed().components[id].realization,
                    RealizationState::Creating | RealizationState::CreationFailed
                ) {
            GraphError::Cleanup {
                primary: prior.map(|prior| {
                    Box::new(GraphError::Reported {
                        cause: creation_failure(prior).cause,
                    })
                }),
                errors: vec![error],
            }
        } else {
            error
        };
        let mut failure = failure(slot.preserve_failure(error), operation.phase());
        if operation.is_cleanup() && !failure.cause.damages_generation() {
            failure.disposition = can_pass;
        }
        // A failure of a started component goes through Stopping
        // (`spec/component_state.qnt`): the graph calls its `stop` hook, and
        // the component is Failed when the hook has returned. `advance_stop`
        // launches that stop, as it does for a dependent that a failure stops.
        // One at rest whose object refuses a new setting is Failed directly (P3).
        if operation == Operation::Reconfigure {
            let observed = graph.observed();
            let node = &observed.components[id];
            let rests = matches!(
                node.state(),
                LifecycleState::Stopped | LifecycleState::Blocked
            );
            let has_stopped = rests || node.clean_up_failed();
            if has_stopped {
                // The way out is another definition (U4). A retry would start a component
                // that a person had stopped.
                failure.disposition = FailureDisposition::Terminal;
            }
            if let Ok(mut lease) = slot.take() {
                if let Some(update) = lease.pending_update.take() {
                    slot.refuses(update.operation_id, failure.clone());
                }
            }
            if has_stopped {
                // One whose `stop` has failed is Failed when a later call of that has returned:
                // the graph makes none for the refusal (P8).
                if rests {
                    publish_failed_at_rest(graph, id, failure.clone());
                }
                self.fails_in_a_stop(index, &failure);
                return Ok(failure);
            }
        }
        let started = matches!(
            operation,
            Operation::Start | Operation::Process | Operation::Reconfigure
        ) && {
            let node = &graph.observed().components[id];
            // Stopping: the failure came while a stop drained it.
            node.realization == RealizationState::Created
                && (super::is_started(node) || node.lifecycle == ComponentLifecycle::Stopping)
        };
        let stop_due = started
            && match slot.take() {
                Ok(lease) => lease.attempted,
                Err(GraphError::OperationInProgress) => true,
                Err(_) => false,
            };
        if started && !stop_due {
            // No hook is due: the component only passes through Stopping.
            update(graph, |state| {
                state.components.get_mut(id).expect("component").lifecycle =
                    ComponentLifecycle::Stopping;
            });
        }
        if stop_due {
            slot.stop_aborts
                .store(true, std::sync::atomic::Ordering::Release);
            self.failure_stop.insert(index);
        }
        // A `stop` that fails stays in Stopping (`spec/component_state.qnt`):
        // the failure is on record, and the hook is called again by the graph
        // itself (`reconcile::stop_again`) or at the next stop request, retry
        // or shutdown.
        let stop_failed = operation == Operation::Stop && {
            let node = &graph.observed().components[id];
            node.realization == RealizationState::Created
                && node.lifecycle == ComponentLifecycle::Stopping
        };
        update(graph, |state| {
            let node = state.components.get_mut(id).expect("component");
            node.lifecycle = if stop_due || stop_failed {
                ComponentLifecycle::Stopping
            } else {
                ComponentLifecycle::Failed
            };
            node.health = ComponentHealth::Unavailable;
            node.failure = Some(failure.clone());
            node.transition_time = Utc::now();
            outputs_are_unavailable(state, id);
        });
        if matches!(operation, Operation::Start | Operation::Process) {
            for group in self.starting.iter_mut().filter(|group| {
                group.selected.contains(&index)
                    && (operation == Operation::Start || group.reply.is_some())
            }) {
                group
                    .outcomes
                    .insert(id.clone(), StartOutcome::StartFailed(failure.clone()));
            }
        }
        if operation.is_cleanup() {
            self.failure_stop.remove(&index);
            for group in self
                .stopping
                .iter_mut()
                .filter(|group| group.selected.contains(&index))
            {
                group.pending.remove(&index);
                group
                    .outcomes
                    .insert(id.clone(), StopOutcome::StopFailed(failure.clone()));
            }
        } else {
            self.fails_in_a_stop(index, &failure);
        }
        Ok(failure)
    }

    /// A member of a stop has failed since the stop was asked for: the stop answers with
    /// the failure. Returns whether there is such a stop.
    fn fails_in_a_stop(&mut self, index: usize, failure: &ComponentFailure) -> bool {
        let mut stops = false;
        let draining = self.draining.iter_mut().filter_map(|group| {
            matches!(group.reply, DrainReply::Stop(_))
                .then_some((&group.selected, &mut group.failed))
        });
        let stopping = self.stopping.iter_mut();
        let stopping = stopping.map(|group| (&group.selected, &mut group.failed));
        for (selected, failed) in draining.chain(stopping) {
            if selected.contains(&index) {
                failed.insert(index, failure.clone());
                stops = true;
            }
        }
        stops
    }
}

/// Publishes that a component at rest, Stopped or Blocked, is Failed. It goes there directly,
/// in one publication and with no hook (P3), in two cases: its object refuses a new setting,
/// or its damaged object comes back when a change is put back. This is the one function that
/// publishes it, and nothing else may call it. The component waits for nothing any more, and its outputs are unavailable
/// as after every other failure.
pub(super) fn publish_failed_at_rest(graph: &Graph, id: &ComponentId, failure: ComponentFailure) {
    update(graph, |state| {
        if let Some(node) = state.components.get_mut(id) {
            node.realization = RealizationState::Created;
            node.waiting_for.clear();
            node.lifecycle = ComponentLifecycle::Failed;
            node.health = ComponentHealth::Unavailable;
            node.failure = Some(failure);
            node.transition_time = Utc::now();
        }
        outputs_are_unavailable(state, id);
    });
}

fn outputs_are_unavailable(state: &mut ObservedGraph, id: &ComponentId) {
    let edges = state.outgoing_relationships(id);
    let edges: Vec<_> = edges.map(|(edge, _)| edge.clone()).collect();
    for edge in edges {
        if let Some(relationship) = state.relationships.get_mut(&edge) {
            relationship.availability = DataAvailability::Unavailable;
        }
    }
}

fn report_creation(graph: &Graph, id: &ComponentId, outcome: CreationOutcome) {
    update(graph, |state| {
        let Some(report) = &mut state.deployment else {
            return;
        };
        let report = Arc::make_mut(report);
        report.components.insert(id.clone(), outcome);
        let mut outcomes = report.components.values();
        report.summary = if outcomes.all(|outcome| matches!(outcome, CreationOutcome::Created)) {
            OperationSummary::Completed
        } else {
            OperationSummary::CompletedWithFailures
        };
    });
}
