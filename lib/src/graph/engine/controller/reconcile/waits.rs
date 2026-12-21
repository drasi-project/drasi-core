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

//! Reconciliation waits: driving the controller while pausing, quiescing and resuming members.

use super::*;

pub(in crate::graph::engine::controller) async fn drive<T>(
    graph: &Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    operation: impl Future<Output = GraphResult<T>>,
) -> GraphResult<T> {
    drive_with_deadline(
        graph,
        operations,
        controls,
        cancel,
        graph.cleanup_timeout,
        operation,
    )
    .await
}

pub(super) async fn drive_with_deadline<T>(
    graph: &Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    deadline: std::time::Duration,
    operation: impl Future<Output = GraphResult<T>>,
) -> GraphResult<T> {
    let operation = tokio::time::timeout(deadline, operation);
    tokio::pin!(operation);
    let metadata_changes = graph.metadata_changes.clone();
    loop {
        operations.advance_drains(graph, controls)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        let drain_timeout = operations.next_drain_deadline();
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            _ = drain_deadline(drain_timeout) => {},
            completion = operations.drain_futures.next(), if !operations.drain_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_drain(graph, completion); }
            }
            completion = operations.control_futures.next(), if !operations.control_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_control(graph, completion); }
            }
            result = &mut operation => return result.map_err(|_| GraphError::ReconciliationTimeout)?,
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion { operations.complete(graph, completion, controls)?; }
            }
            _ = metadata_changes.notified() => crate::graph::engine::reaction_delivery::publish(graph),
        }
    }
}

pub(super) async fn drive_reconciliation<T>(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    deadline: std::time::Duration,
    operation: impl Future<Output = GraphResult<T>>,
) -> GraphResult<T> {
    let operation = tokio::time::timeout(deadline, operation);
    tokio::pin!(operation);
    let mut peers = graph.peers.subscribe();
    let metadata_changes = graph.metadata_changes.clone();
    loop {
        tokio::task::consume_budget().await;
        operations.advance_additions(graph)?;
        operations.advance_drains(graph, controls)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        begin_handle_requests(graph, operations, controls, cancel).await?;
        let drain_timeout = operations.next_drain_deadline();
        tokio::select! {
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            job = graph.tasks.resources.next(), if !graph.tasks.resources.is_empty() => {
                if let Err(error) = crate::graph::engine::resource_tasks::complete(graph, &job) {
                    log::debug!("Resource callback completed with a retained failure: {error}");
                }
                operations.dependencies_changed();
            }
            changed = peers.changed() => {
                changed.map_err(|_| GraphError::ControllerClosed)?;
            }
            _ = drain_deadline(drain_timeout) => {},
            completion = operations.drain_futures.next(), if !operations.drain_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_drain(graph, completion); }
            }
            completion = operations.control_futures.next(), if !operations.control_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_control(graph, completion); }
            }
            result = &mut operation => return result.map_err(|_| GraphError::ReconciliationTimeout)?,
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion { operations.complete(graph, completion, controls)?; }
            }
            result = operations.retirements.next(), if !operations.retirements.is_empty() => {
                if let Some(result) = result {
                    let completed = operations.complete_retirement(graph, result);
                    if operations.retirements.is_empty() { operations.retiring.clear(); }
                    completed?;
                }
            }
            command = commands.recv() => {
                handle_command(graph, operations, controls, cancel,
                    command.ok_or(GraphError::ControllerClosed)?, commands).await?;
            }
            _ = metadata_changes.notified() => crate::graph::engine::reaction_delivery::publish(graph),
        }
    }
}

/// Waits for stops that failure propagation started on the affected
/// components. They finish on their own, so a change requested while one
/// is still releasing resources waits instead of being rejected.
pub(in crate::graph::engine::controller) async fn settle_propagated_stops(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    affected: &BTreeSet<usize>,
) -> GraphResult<()> {
    let deadline = tokio::time::Instant::now() + graph.cleanup_timeout;
    let mut observed = graph.observed.subscribe();
    while !operations.propagated_stop.is_disjoint(affected) {
        observed.borrow_and_update();
        drive_reconciliation(
            graph,
            operations,
            controls,
            cancel,
            commands,
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            async {
                observed
                    .changed()
                    .await
                    .map_err(|_| GraphError::ControllerClosed)
            },
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn settle_retirements(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> Vec<GraphResult<()>> {
    let deadline = tokio::time::Instant::now() + graph.cleanup_timeout;
    let mut pending = std::mem::take(&mut operations.retirements);
    let mut outcomes = Vec::new();
    while !pending.is_empty() {
        let result = drive_reconciliation(
            graph,
            operations,
            controls,
            cancel,
            commands,
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            async { pending.next().await.ok_or(GraphError::ControllerClosed) },
        )
        .await;
        let interrupted = result.is_err();
        outcomes.push(match result {
            Ok(completion) => operations.complete_retirement(graph, completion),
            Err(error) => Err(error),
        });
        pending.extend(std::mem::take(&mut operations.retirements));
        if interrupted {
            break;
        }
    }
    operations.retirements.extend(pending);
    if operations.retirements.is_empty() {
        if graph.tasks.retirements.is_empty() {
            operations.retiring.clear();
        } else {
            outcomes.push(Err(GraphError::OperationInProgress));
        }
    }
    outcomes
}

pub(super) async fn pause_reconciliation(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    index: usize,
    temporary: bool,
) -> GraphResult<()> {
    let Some(active) = operations.active.get(&index) else {
        return Ok(());
    };
    if active.operation != Operation::Process {
        return Err(GraphError::OperationInProgress);
    }
    operations.pause_for_drain(graph, index, temporary);
    let id = graph.nodes[index].descriptor.id().clone();
    let mut observed = graph.observed.subscribe();
    let result = drive_reconciliation(
        graph,
        operations,
        controls,
        cancel,
        commands,
        graph.cleanup_timeout,
        async move {
            let state = observed
                .wait_for(|state| state.components[&id].lifecycle != ComponentLifecycle::Quiescing)
                .await
                .map_err(|_| GraphError::ControllerClosed)?;
            match &state.components[&id].failure {
                Some(failure) => Err(GraphError::Reported {
                    cause: failure.cause.clone(),
                }),
                None => Ok(()),
            }
        },
    )
    .await;
    if result.is_err() {
        operations.resume_quiescing(graph, &BTreeSet::from([index]));
    }
    result
}

#[cfg(test)]
pub(in crate::graph::engine::controller) async fn quiesce(
    graph: &Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    selected: BTreeSet<usize>,
) -> GraphResult<Vec<ComponentId>> {
    if operations.conflicts(&selected, false)
        || selected.iter().any(|index| {
            operations
                .active
                .get(index)
                .is_some_and(|active| active.operation != Operation::Process)
        })
    {
        return Err(GraphError::OperationInProgress);
    }
    let ids: BTreeSet<_> = selected
        .iter()
        .map(|index| graph.nodes[*index].descriptor.id().clone())
        .collect();
    let result = async {
        for &index in &graph.order {
            if !selected.contains(&index) {
                continue;
            }
            for (&edge_index, edge) in &graph.edges {
                let from = graph.ids[&edge.definition.from.component];
                if &edge.definition.to.component != graph.nodes[index].descriptor.id()
                    || !selected.contains(&from)
                    || operations.invalidated_bindings.contains(&edge_index)
                {
                    continue;
                }
                let progress = graph.components[from]
                    .take()?
                    .outputs
                    .iter()
                    .find(|output| output.edge == edge_index)
                    .map(|output| output.progress.clone());
                if let Some(progress) = progress {
                    let control =
                        controls.0.get(&edge_index).cloned().ok_or_else(|| {
                            GraphError::internal("bound edge has no drain control")
                        })?;
                    drive(graph, operations, controls, cancel, async {
                        progress.drained(edge_index, control.as_ref()).await
                    })
                    .await?;
                }
            }
            pause(graph, operations, controls, cancel, index).await?;
        }
        Ok::<_, GraphError>(())
    }
    .await;
    if let Err(error) = result {
        if !matches!(error, GraphError::Cancelled) {
            if let Err(resume_error) = resume(graph, operations, &ids) {
                return Err(GraphError::Cleanup {
                    primary: Some(Box::new(error)),
                    errors: vec![resume_error],
                });
            }
        }
        return Err(error);
    }
    Ok(ids.into_iter().collect())
}

#[cfg(test)]
pub(super) async fn pause(
    graph: &Graph,
    operations: &mut Operations,
    controls: &PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
) -> GraphResult<()> {
    if let Some(active) = operations.active.get(&index) {
        if active.operation != Operation::Process {
            return Err(GraphError::OperationInProgress);
        }
        operations.quiescing.insert(index);
        active.quiesce.send_replace(true);
        update(graph, |state| {
            state
                .components
                .get_mut(graph.nodes[index].descriptor.id())
                .expect("component")
                .lifecycle = ComponentLifecycle::Quiescing
        });
        let deadline = tokio::time::sleep(graph.cleanup_timeout);
        tokio::pin!(deadline);
        let metadata_changes = graph.metadata_changes.clone();
        while operations.active.contains_key(&index) {
            tokio::select! {
                biased;
                _ = cancelled(cancel) => return Err(GraphError::Cancelled),
                completion = operations.control_futures.next(), if !operations.control_futures.is_empty() => {
                    if let Some(completion) = completion { operations.complete_control(graph, completion); }
                }
                _ = &mut deadline => {
                    operations.resume_quiescing(graph, &BTreeSet::from([index]));
                    return Err(GraphError::ReconciliationTimeout);
                }
                completion = operations.futures.next() => {
                    if let Some(completion) = completion { operations.complete(graph, completion, controls)?; }
                }
                _ = metadata_changes.notified() => crate::graph::engine::reaction_delivery::publish(graph),
            }
        }
    }
    Ok(())
}

pub(in crate::graph::engine::controller) fn resume(
    graph: &Graph,
    operations: &mut Operations,
    ids: &BTreeSet<ComponentId>,
) -> GraphResult<()> {
    let mut errors = Vec::new();
    for id in ids {
        let Some(&index) = graph.ids.get(id) else {
            continue;
        };
        if graph.components[index].awaiting_update_confirmation() {
            continue;
        }
        if operations.paused.contains(&index)
            && matches!(
                graph.observed().components[id].lifecycle,
                ComponentLifecycle::Running | ComponentLifecycle::Quiesced
            )
            && binding_dependencies(graph, id).is_empty()
            && !awaits(graph, id)
            && !operations.invalidated_bindings.iter().any(|edge| {
                graph.edges.get(edge).is_some_and(|edge| {
                    &edge.definition.from.component == id || &edge.definition.to.component == id
                })
            })
            && !operations.exhausted.contains(&index)
        {
            operations.paused.remove(&index);
            update(graph, |state| {
                // INVARIANT: the observed state has an entry for every node of this graph.
                #[allow(clippy::expect_used)]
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
            if let Err(error) = operations.launch(graph, index, Operation::Process) {
                operations.paused.insert(index);
                let failed = failure(
                    GraphError::Component {
                        component: id.clone(),
                        operation: "resume processing",
                        source: error.into(),
                    },
                    FailurePhase::Activation,
                );
                update(graph, |state| {
                    // INVARIANT: the observed state has an entry for every node of this graph.
                    #[allow(clippy::expect_used)]
                    let node = state.components.get_mut(id).expect("component");
                    node.lifecycle = ComponentLifecycle::Quiesced;
                    node.health = ComponentHealth::Unavailable;
                    node.failure = Some(failed.clone());
                });
                errors.push(GraphError::Reported {
                    cause: failed.cause,
                });
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(GraphError::Cleanup {
            primary: None,
            errors,
        })
    }
}

// INVARIANT: owned stop task
#[allow(clippy::expect_used)]
pub(super) async fn stop_instance(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    retirement: Option<super::super::Retirement>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let delete_owned_resources =
        retirement.is_some_and(|retirement| retirement.intent == crate::graph::StateIntent::Erase);
    let dispose = retirement.is_some();
    let slot = graph.components[index].clone();
    if operations
        .peer_controls
        .get(&index)
        .is_some_and(|control| control.generation() == slot.generation)
    {
        graph.peers.reset_ready(&slot.id, slot.generation)?;
    }
    let needs_disposal = {
        let lease = slot.take()?;
        dispose && lease.component.is_constructed() && !lease.disposed
    };
    if !slot.take()?.attempted && !delete_owned_resources && !needs_disposal {
        // A removed component with no object to dispose has no hook to run:
        // it is Disposing from here until the change deletes its node. So is
        // a replaced one whose object is already disposed.
        let failed = {
            let node = &graph.observed().components[&slot.id];
            node.realization == RealizationState::Created
                && node.lifecycle == ComponentLifecycle::Failed
        };
        if let Some(retirement) = retirement {
            let built =
                graph.observed().components[&slot.id].realization != RealizationState::Pending;
            if built || retirement.reason == crate::graph::DisposeReason::Removal {
                super::super::publish_disposing(graph, &slot.id);
            }
        } else if failed {
            // The component failed and its stop ran then: this stop only
            // acknowledges the failure, as a stop request does, so that a
            // restart can start the object again.
            super::super::stop::acknowledge_stop(graph, &slot.id);
        }
        return Ok(());
    }
    if delete_owned_resources {
        if let Some(cause) = slot.damage() {
            return Err(GraphError::Reported { cause });
        }
    }
    operations.launch_cleanup(
        graph,
        index,
        if dispose {
            Operation::Dispose
        } else {
            Operation::Stop
        },
        retirement,
    )?;
    let (reply, response) = oneshot::channel();
    operations
        .active
        .get_mut(&index)
        .expect("owned stop task")
        .reply = Some(reply);
    drive_reconciliation(
        graph,
        operations,
        controls,
        cancel,
        commands,
        graph.cleanup_timeout,
        async { response.await.map_err(|_| GraphError::ControllerClosed)? },
    )
    .await
}

pub(super) async fn pause_control(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    operations.control_quiescing.insert(index);
    if let Some(abort) = operations.control_aborts.get(&index) {
        abort.abort();
    }
    let deadline = tokio::time::sleep(graph.cleanup_timeout);
    tokio::pin!(deadline);
    let metadata_changes = graph.metadata_changes.clone();
    while operations.control_aborts.contains_key(&index) {
        operations.advance_drains(graph, controls)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        begin_handle_requests(graph, operations, controls, cancel).await?;
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            _ = &mut deadline => return Err(GraphError::ReconciliationTimeout),
            completion = operations.control_futures.next(), if !operations.control_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_control(graph, completion); }
            }
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion { operations.complete(graph, completion, controls)?; }
            }
            command = commands.recv() => {
                handle_command(graph, operations, controls, cancel,
                    command.ok_or(GraphError::ControllerClosed)?, commands).await?;
            }
            _ = metadata_changes.notified() => crate::graph::engine::reaction_delivery::publish(graph),
        }
    }
    Ok(())
}
