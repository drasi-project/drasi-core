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

//! Final cleanup and disposal of a graph's members and resources.

use super::*;

// INVARIANT: component; observed relationship; observed component
#[allow(clippy::expect_used)]
pub(in crate::graph::engine) async fn cleanup(graph: &mut Graph, dispose: bool) -> Vec<GraphError> {
    // Whatever it had begun, the graph has no step of it to take any more.
    graph.open_change = None;
    mark_cleanup_required(&graph.observed);
    // Publish the marks on their own: each started component is seen to pass
    // through Stopping, whatever the clean-up publishes for it next.
    update(graph, |_| {});
    graph.tasks.cancel();
    let mut errors = Vec::new();
    let mut joined_stops = BTreeSet::new();
    let mut joined_discards = BTreeSet::new();
    let mut disposal = Operations::default();
    for command in std::mem::take(&mut graph.pending_exclusive_commands) {
        if let Some(resources) = command.rejected_resources() {
            graph.rejected_resources.push(resources);
        }
        if let Err(error) = retire_callback(graph, &mut disposal, None, move |_| {
            command.reject(GraphError::Cancelled);
            Ok(())
        }) {
            errors.push(error);
        }
    }
    for (_, command) in std::mem::take(&mut graph.pending_metadata) {
        if let Err(error) = retire_metadata(graph, &mut disposal, command) {
            errors.push(error);
        }
    }
    for result in graph.tasks.preparations.settle(graph.cleanup_timeout).await {
        match result {
            Ok(Ok(prepared)) => {
                if let Err(error) = retire_callback(graph, &mut disposal, None, move |_| {
                    drop(prepared);
                    Ok(())
                }) {
                    errors.push(error);
                }
            }
            Ok(Err(error)) | Err(error)
                if !matches!(error.underlying(), GraphError::Cancelled)
                    || error.damages_generation() =>
            {
                errors.push(error)
            }
            Ok(Err(_)) | Err(_) => {}
        }
    }
    for result in graph.tasks.retirements.settle(graph.cleanup_timeout).await {
        if let Err(error) = result.and_then(|result| result) {
            errors.push(error);
        }
    }
    for result in graph.tasks.nodes.settle(graph.cleanup_timeout).await {
        match result {
            // The staged object, which is no part of the state of its component. The one of
            // a build that was cut is in its place, and is disposed below.
            Ok(completion) if completion.operation.place() == Place::Staged => {
                if completion.operation == Operation::Discard {
                    if let Ok(Err(error)) = completion.result {
                        joined_discards.insert(completion.index);
                        errors.push(error);
                    }
                }
            }
            Ok(completion) => {
                // The stop of the old object has returned, and what was cut after it is the
                // exchange: the new object is disposed below as every other.
                let slot = &graph.components[completion.index];
                if slot.exchanged.lock_recover().take().is_some() {
                    continue;
                }
                if completion.operation == Operation::Dispose
                    || completion.operation == Operation::Stop
                        && !matches!(&completion.result, Ok(Ok(())))
                {
                    joined_stops.insert(completion.index);
                }
                if let Ok(Err(error)) = completion.result {
                    if !matches!(error, GraphError::Cancelled) {
                        let error = graph.components[completion.index].preserve_failure(error);
                        let failure = failure(error, completion.operation.phase());
                        // The shutdown stops a started component next, and it
                        // has marked it Stopping (`mark_cleanup_required`): a
                        // start or processing that fails now leaves it there
                        // (`spec/component_state.qnt`). A `stop` that fails
                        // or times out also stays in Stopping, with the
                        // failure on record: the hook is called again at the
                        // next shutdown.
                        update(graph, |state| {
                            if let Some(node) = state
                                .components
                                .get_mut(graph.nodes[completion.index].descriptor.id())
                            {
                                if node.generation == completion.generation {
                                    if !(node.realization == RealizationState::Created
                                        && node.lifecycle == ComponentLifecycle::Stopping)
                                    {
                                        node.lifecycle = ComponentLifecycle::Failed;
                                    }
                                    node.failure = Some(failure.clone());
                                }
                            }
                        });
                        if completion.operation.is_cleanup() || failure.cause.damages_generation() {
                            errors.push(GraphError::Reported {
                                cause: failure.cause,
                            });
                        }
                    }
                }
            }
            Err(error) => errors.push(error),
        }
    }
    let callbacks = graph.tasks.resources.settle(graph.cleanup_timeout).await;
    for (job, result) in callbacks {
        let result = if job.joined() {
            super::super::resource_tasks::complete(graph, &job)
        } else {
            result
        };
        if let Err(error) = result {
            if !matches!(error.underlying(), GraphError::Cancelled) {
                errors.push(error);
            }
        }
    }

    let mut operations = Operations::default();
    let mut pending = BTreeSet::new();
    for index in graph.order.iter().copied() {
        let slot = &graph.components[index];
        if let Some(cause) = slot.damage() {
            // The shutdown stops a started component next, and it has marked
            // it Stopping (`mark_cleanup_required`): it stays there until that
            // stop returns (`spec/component_state.qnt`).
            update(graph, |state| {
                let node = state.components.get_mut(&slot.id).expect("component");
                if !node
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.cause.damages_generation())
                {
                    node.failure = Some(failure(
                        GraphError::Reported { cause },
                        FailurePhase::Processing,
                    ));
                }
                if node.realization != RealizationState::Created
                    || node.lifecycle != ComponentLifecycle::Stopping
                {
                    node.lifecycle = ComponentLifecycle::Failed;
                }
                node.health = ComponentHealth::Unavailable;
            });
        }
        let lease = match slot.take() {
            Ok(lease) => lease,
            Err(error) => {
                errors.push(error);
                continue;
            }
        };
        if (lease.attempted || lease.component.is_constructed() && !lease.disposed)
            && !joined_stops.contains(&index)
        {
            pending.insert(index);
        }
    }
    // In the order of the connections (P14).
    for index in graph.order.iter().copied() {
        if !pending.contains(&index) {
            continue;
        }
        let operation = if dispose {
            Operation::Dispose
        } else {
            Operation::Stop
        };
        // A `dispose` that failed is called again as it was asked for at first. One that has not
        // begun, because the `stop` of a removal failed, still erases (decision 111).
        let slot = &graph.components[index];
        let begun = slot.take().ok().and_then(|lease| lease.retirement);
        let retirement = dispose.then(|| match begun {
            Some(begun) => begun,
            None if graph.to_erase.contains(&slot.id) => Retirement {
                intent: crate::graph::StateIntent::Erase,
                ..Retirement::preserve(crate::graph::DisposeReason::Removal)
            },
            None => Retirement::preserve(crate::graph::DisposeReason::Shutdown),
        });
        if let Err(error) = operations.launch_cleanup(graph, index, operation, retirement) {
            errors.push(error);
        }
    }
    let mut discards = Vec::new();
    for index in graph.order.iter().copied().filter(|_| dispose) {
        let slot = &graph.components[index];
        if slot.staged.is_taken() && !joined_discards.contains(&index) {
            let reason = crate::graph::DisposeReason::Shutdown;
            let answered = operations.discard(graph, index, reason);
            discards.push((slot.id.clone(), answered));
        }
    }
    let join_budget = graph
        .cleanup_timeout
        .saturating_add(std::time::Duration::from_millis(10));
    let deadline = tokio::time::Instant::now() + join_budget;
    while !operations.futures.is_empty() {
        let completion = match tokio::time::timeout_at(deadline, operations.futures.next()).await {
            Ok(completion) => completion,
            Err(_) => {
                graph.tasks.cancel();
                errors.extend(
                    operations
                        .active
                        .keys()
                        .map(|index| GraphError::StopTimeout {
                            component: graph.nodes[*index].descriptor.id().clone(),
                        }),
                );
                break;
            }
        };
        let Some(completion) = completion else {
            break;
        };
        let index = completion.index;
        let place = completion.operation.place();
        if let Err(error) = operations.complete(graph, completion) {
            errors.push(error);
        }
        if place == Place::Staged {
            continue;
        }
        if let Some(failure) = graph.observed().components[graph.nodes[index].descriptor.id()]
            .failure
            .as_ref()
            .filter(|failure| matches!(failure.phase, FailurePhase::Stop | FailurePhase::Removal))
        {
            errors.push(GraphError::Reported {
                cause: failure.cause.clone(),
            });
        }
    }
    for (component, mut answered) in discards {
        match answered.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => errors.push(error),
            Err(_) => errors.push(GraphError::StopTimeout { component }),
        }
    }
    for &index in &graph.order {
        let slot = &graph.components[index];
        let Ok(lease) = slot.take() else {
            continue;
        };
        if !lease.attempted && (!dispose || !lease.component.is_constructed() || lease.disposed) {
            // A start that was cancelled before its hook ran is still
            // published as started.
            super::publish_stopping_if_started(graph, &slot.id);
            update(graph, |state| {
                if let Some(observed) = state.components.get_mut(&slot.id) {
                    observed.record_stopped(ComponentLifecycle::Stopped);
                }
            });
        }
    }
    // The components that still have an object that is not disposed.
    let live: BTreeSet<ComponentId> = graph
        .order
        .iter()
        .filter(|index| {
            graph.components[**index].take().map_or(true, |lease| {
                lease.component.is_constructed() && !lease.disposed
            })
        })
        .map(|index| graph.components[*index].id.clone())
        .collect();
    update(graph, |state| {
        for id in state.relationships.keys().cloned().collect::<Vec<_>>() {
            let edge = state
                .relationships
                .get_mut(&id)
                .expect("observed relationship");
            if matches!(edge.binding, BindingState::Bound | BindingState::Draining) {
                edge.binding = BindingState::Declared;
                edge.availability = DataAvailability::Unavailable;
                edge.transition_time = Utc::now();
            }
        }
        for id in state.components.keys().cloned().collect::<Vec<_>>() {
            let node = state.components.get_mut(&id).expect("observed component");
            // The graph publishes only what is true when it is taken down.
            // A disposed object leaves Disposing for Pending, and an object
            // whose dispose did not complete stays in Disposing. An object
            // that is kept stays as it is: it is built, and a later run of
            // the graph does not build it again. A construction that the
            // take-down interrupted is a failed creation.
            if node.realization == RealizationState::Disposing && !live.contains(&id) {
                node.realization = RealizationState::Pending;
                node.deferred = false;
            } else if node.realization == RealizationState::Creating
                && !(live.contains(&id) && node.clean_up_failed())
            {
                node.realization = RealizationState::CreationFailed;
                node.deferred = false;
                if node.failure.is_none() {
                    node.failure = Some(failure(GraphError::Cancelled, FailurePhase::Creation));
                }
            }
        }
    });
    if errors.is_empty() && !graph.tasks.is_empty() {
        errors.push(GraphError::OperationInProgress);
    }
    errors
}

pub(in crate::graph::engine) fn needs_cleanup(graph: &Graph) -> GraphResult<bool> {
    if !graph.tasks.is_empty()
        || !graph.pending_exclusive_commands.is_empty()
        || !graph.pending_metadata.is_empty()
    {
        return Ok(true);
    }
    for &index in graph.ids.values() {
        let slot = &graph.components[index];
        if slot.staged.is_taken() {
            return Ok(true);
        }
        let lease = slot.take()?;
        if lease.attempted || lease.component.is_constructed() && !lease.disposed {
            return Ok(true);
        }
    }
    Ok(false)
}

// INVARIANT: resource
#[allow(clippy::expect_used)]
pub(in crate::graph::engine) async fn dispose_resources(graph: &mut Graph) -> GraphResult<()> {
    let mut failures = Vec::new();
    let order = super::super::resources::cleanup_order(
        graph.snapshot.resources.values(),
        &graph.snapshot.resource_dependencies,
    )?;
    for id in &order {
        let specification = &graph.snapshot.resources[id];
        if specification.ownership == ResourceOwnership::Borrowed {
            continue;
        }
        if !graph.resource_handles.contains_key(id)
            && !graph.pending_resource_cleanup.contains_key(id)
            && !graph.tasks.resources.contains(id)
        {
            continue;
        }
        update(graph, |state| {
            state.resources.get_mut(id).expect("resource").realization =
                ResourceRealization::CleanupRequired;
        });
        let result = match super::super::resources::ensure_released_dependents(graph, id) {
            Ok(()) => match super::super::resource_tasks::shutdown(graph, id) {
                Ok(job) => {
                    let result = tokio::time::timeout(
                        graph
                            .cleanup_timeout
                            .saturating_add(std::time::Duration::from_millis(10)),
                        job.wait(),
                    )
                    .await
                    .map_err(|error| GraphError::ResourceCleanup {
                        resource: id.clone(),
                        source: error.into(),
                    })
                    .and_then(|result| result);
                    if job.joined() {
                        super::super::resource_tasks::complete(graph, &job)
                    } else {
                        result
                    }
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {}
            Err(error) => {
                let failure = failure(error, FailurePhase::Removal);
                update(graph, |state| {
                    state.resources.get_mut(id).expect("resource").failure = Some(failure.clone());
                });
                failures.push(GraphError::Reported {
                    cause: failure.cause,
                });
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(GraphError::Cleanup {
            primary: None,
            errors: failures,
        })
    }
}
