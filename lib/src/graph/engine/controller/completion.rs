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

impl Operations {
    // INVARIANT: validated active operation; component; added component; outgoing relationship;
    // creation handled above
    #[allow(clippy::expect_used, clippy::unreachable)]
    pub(super) fn complete(
        &mut self,
        graph: &Graph,
        completion: Completion,
        controls: &PipeGuard,
    ) -> GraphResult<()> {
        let Some(active) = self.active.get(&completion.index) else {
            log::debug!("Ignoring completion for an operation that is no longer active");
            return Ok(());
        };
        let slot = &graph.components[completion.index];
        if active.epoch != completion.epoch || slot.generation != completion.generation {
            log::debug!("Ignoring completion for an obsolete component generation or operation");
            return Ok(());
        }
        let active = self
            .active
            .remove(&completion.index)
            .expect("validated active operation");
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
                let stop_follows = self.propagated_stop.contains(&completion.index)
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
            if completion.operation == Operation::Create
                || completion.operation == Operation::Reconfigure
                    && graph.observed().components[&slot.id].realization
                        != RealizationState::Created
            {
                update(graph, |state| {
                    let node = state.components.get_mut(&slot.id).expect("component");
                    node.realization = RealizationState::CreationFailed;
                    if slot.damage().is_none() {
                        node.failure = Some(failure(GraphError::Cancelled, FailurePhase::Creation));
                        node.lifecycle = ComponentLifecycle::Stopped;
                    }
                });
            }
            return Ok(());
        }
        let mut result = completion.result.map_err(|_| GraphError::Cancelled)?;
        if completion.operation != Operation::Process {
            self.dependencies_changed();
        }
        if !completion.operation.is_cleanup() && result.is_ok() {
            if let Some(cause) = slot.damage() {
                result = Err(GraphError::Reported { cause });
            }
        }
        let id = &slot.id;
        if matches!(
            completion.operation,
            Operation::Create | Operation::Reconfigure
        ) && result.is_ok()
        {
            if let Some(failure) = &graph.observed().components[id].failure {
                result = Err(GraphError::Reported {
                    cause: failure.cause.clone(),
                });
            }
        }
        if completion.operation == Operation::Process
            && graph.observed().components[id].lifecycle == ComponentLifecycle::Starting
        {
            if graph.peers.is_ready(id, slot.generation) {
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.started = true;
                    node.lifecycle = ComponentLifecycle::Running;
                });
            } else if result.is_ok() {
                result = Err(GraphError::StartupIncomplete);
            }
        }
        if matches!(
            completion.operation,
            Operation::Create | Operation::Reconfigure
        ) {
            let retire_failed_creation = completion.operation == Operation::Create
                && result.is_err()
                && slot
                    .take()
                    .is_ok_and(|lease| lease.component.is_constructed() && !lease.disposed);
            let outcome = match result {
                Ok(()) => {
                    if let Err(error) = self.attach_control(graph, completion.index) {
                        let failed = self.fail_operation(
                            graph,
                            completion.index,
                            completion.operation,
                            error,
                        )?;
                        update(graph, |state| {
                            let node = state.components.get_mut(id).expect("component");
                            node.realization = RealizationState::CreationFailed;
                            node.failure = Some(failed);
                        });
                        if completion.operation == Operation::Create {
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
                    if connected {
                        CreationOutcome::Created
                    } else {
                        CreationOutcome::Blocked {
                            dependencies: Vec::new(),
                            resources: Vec::new(),
                        }
                    }
                }
                // The graph cannot reach the desired state of a built
                // component whose update fails: that is the failure of a
                // started component (`spec/component_state.qnt`). The
                // failure is on record, the graph calls `stop`, and the
                // component is Failed when the hook has returned. A retry
                // builds a new object from the new configuration.
                Err(error)
                    if completion.operation == Operation::Reconfigure
                        && graph.observed().components[id].realization
                            == RealizationState::Created =>
                {
                    CreationOutcome::CreationFailed(self.fail_operation(
                        graph,
                        completion.index,
                        Operation::Reconfigure,
                        error,
                    )?)
                }
                Err(error) => {
                    let phase = super::super::addition::creation_phase(&error);
                    let failure = failure(error, phase);
                    self.notify_availability(
                        completion.index,
                        crate::graph::ControlNotification::Unavailable {
                            reason: failure.cause.to_string(),
                        },
                    );
                    update(graph, |state| {
                        let node = state.components.get_mut(id).expect("added component");
                        // A declaration mismatch with a bound resource blocks
                        // the node until either side changes.
                        node.realization = if failure.phase == FailurePhase::Binding {
                            RealizationState::Blocked
                        } else {
                            RealizationState::CreationFailed
                        };
                        if completion.operation == Operation::Reconfigure {
                            node.lifecycle = ComponentLifecycle::Failed;
                        }
                        node.health = ComponentHealth::Unavailable;
                        node.failure = Some(failure.clone());
                        node.transition_time = Utc::now();
                    });
                    CreationOutcome::CreationFailed(failure)
                }
            };
            update(graph, |state| {
                if let Some(report) = &mut state.deployment {
                    let report = Arc::make_mut(report);
                    report.components.insert(id.clone(), outcome);
                    report.summary = if report
                        .components
                        .values()
                        .all(|outcome| matches!(outcome, CreationOutcome::Created))
                    {
                        OperationSummary::Completed
                    } else {
                        OperationSummary::CompletedWithFailures
                    };
                }
            });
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
        match (completion.operation, result) {
            (Operation::Start, Ok(())) => {
                let awaiting_confirmation = slot.awaiting_update_confirmation();
                let automatically_ready = !slot
                    .requires_readiness
                    .load(std::sync::atomic::Ordering::Acquire)
                    && slot
                        .processing_ready
                        .load(std::sync::atomic::Ordering::Acquire);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.lifecycle_requested = true;
                    node.lifecycle = if awaiting_confirmation {
                        ComponentLifecycle::Quiesced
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
                if automatically_ready && !awaiting_confirmation {
                    if let Some(control) = self.peer_controls.get(&completion.index) {
                        if let Err(error) = control.ready() {
                            log::warn!("Readiness notification failed for {id}: {error}");
                        }
                    }
                    self.notify_availability(
                        completion.index,
                        crate::graph::ControlNotification::Available,
                    );
                }
                if awaiting_confirmation
                    || self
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
                for (edge, _) in &active.outputs {
                    if let Some(control) = controls.0.get(edge) {
                        control.close();
                    }
                }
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
                if let Some(control) = self.peer_controls.get(&completion.index) {
                    if let Err(error) = control.publish_not_ready() {
                        log::warn!("Readiness notification failed for {id}: {error}");
                    }
                }
                graph.switch_subscriber(id, false);
                let propagated = self.propagated_stop.remove(&completion.index);
                // The stop of a component that failed itself: its outputs stay
                // unavailable, as they are after a failure.
                let failed_itself = self.failure_stop.remove(&completion.index);
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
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
                    node.record_stopped(if propagated {
                        ComponentLifecycle::Failed
                    } else {
                        ComponentLifecycle::Stopped
                    });
                    if creation_failure.is_some() {
                        node.failure = creation_failure;
                    }
                    node.health = if propagated || slot.damage().is_some() {
                        ComponentHealth::Unavailable
                    } else {
                        ComponentHealth::Unknown
                    };
                    let edges = state
                        .outgoing_relationships(id)
                        .filter(|(_, observed)| {
                            !failed_itself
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
                    group.outcomes.insert(id.clone(), StopOutcome::Stopped);
                }
            }
            (operation, Err(error)) => {
                self.fail_operation(graph, completion.index, operation, error)?;
            }
            (Operation::Create | Operation::Reconfigure, Ok(())) => {
                unreachable!("creation handled above")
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

    // INVARIANT: component; outgoing relationship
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
        let failure_stop_failed = operation == Operation::Stop && self.failure_stop.remove(&index);
        let error = if failure_stop_failed
            || operation == Operation::Dispose
                && graph.observed().components[id].realization == RealizationState::CreationFailed
        {
            GraphError::Cleanup {
                primary: graph.observed().components[id]
                    .failure
                    .as_ref()
                    .map(|prior| {
                        Box::new(GraphError::Reported {
                            cause: prior.cause.clone(),
                        })
                    }),
                errors: vec![error],
            }
        } else {
            error
        };
        let failure = failure(slot.preserve_failure(error), operation.phase());
        if let Some(admission) = slot.recovery_contract()?.source_admission {
            admission.activation_failed(failure.cause.clone());
        }
        if failure.cause.damages_generation() {
            if let Some(abort) = self.control_aborts.get(&index) {
                abort.abort();
            }
        }
        self.notify_availability(
            index,
            crate::graph::ControlNotification::Unavailable {
                reason: failure.cause.to_string(),
            },
        );
        if let Some(control) = self.peer_controls.get(&index) {
            if let Err(error) = control.publish_not_ready() {
                log::warn!("Readiness notification failed for {id}: {error}");
            }
        }
        graph.release_failed_subscriber(id);
        graph.switch_subscriber(id, false);
        // A failure of a started component goes through Stopping
        // (`spec/component_state.qnt`): the graph calls its `stop` hook, and
        // the component is Failed when the hook has returned. `advance_stop`
        // launches that stop, as it does for a dependent that a failure stops.
        // A failed update of a component at rest is the failure of the
        // start that the update is the first part of.
        if operation == Operation::Reconfigure {
            let node = &graph.observed().components[id];
            if node.realization == RealizationState::Created
                && node.lifecycle == ComponentLifecycle::Stopped
            {
                update(graph, |state| {
                    let node = state.components.get_mut(id).expect("component");
                    node.waiting_for.clear();
                    node.lifecycle = ComponentLifecycle::Starting;
                });
            }
        }
        let started = matches!(
            operation,
            Operation::Start | Operation::Process | Operation::Reconfigure
        ) && {
            let node = &graph.observed().components[id];
            node.realization == RealizationState::Created
                && matches!(
                    node.lifecycle,
                    ComponentLifecycle::Starting
                        | ComponentLifecycle::Running
                        | ComponentLifecycle::Quiescing
                        | ComponentLifecycle::Quiesced
                )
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
            self.propagated_stop.insert(index);
            self.failure_stop.insert(index);
        }
        // A `stop` that fails stays in Stopping (`spec/component_state.qnt`):
        // the failure is on record, and the hook is called again at the next
        // stop request, retry or shutdown.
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
            let edges = state
                .outgoing_relationships(id)
                .map(|(edge, _)| edge.clone())
                .collect::<Vec<_>>();
            for edge in edges {
                state
                    .relationships
                    .get_mut(&edge)
                    .expect("outgoing relationship")
                    .availability = DataAvailability::Unavailable;
            }
        });
        if operation == Operation::Start {
            for group in self
                .starting
                .iter_mut()
                .filter(|group| group.selected.contains(&index))
            {
                group
                    .outcomes
                    .insert(id.clone(), StartOutcome::StartFailed(failure.clone()));
            }
        }
        if operation.is_cleanup() {
            self.propagated_stop.remove(&index);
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
            self.propagate(graph, index)?;
        }
        Ok(failure)
    }
}
