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

pub(super) async fn drive_reconciliation<T>(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    deadline: std::time::Duration,
    operation: impl Future<Output = GraphResult<T>>,
) -> GraphResult<T> {
    let operation = tokio::time::timeout(deadline, operation);
    tokio::pin!(operation);
    loop {
        advance(graph, operations, cancel).await?;
        let ended = takes_an_event(graph, operations, cancel, commands, &mut operation).await?;
        if let Some(result) = ended {
            return result.map_err(|_| GraphError::ReconciliationTimeout)?;
        }
    }
}

/// Takes each step that the operations have now.
async fn advance(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
) -> GraphResult<()> {
    tokio::task::consume_budget().await;
    operations.advance_additions(graph)?;
    operations.advance_drains(graph)?;
    operations.advance_start(graph)?;
    operations.advance_stop(graph)?;
    operations.advance_switches(graph)?;
    begin_handle_requests(graph, operations, cancel).await?;
    Ok(())
}

/// Waits for the next event of the graph and takes it. Returns what `other` gives when that
/// comes first.
async fn takes_an_event<T>(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    other: impl Future<Output = T>,
) -> GraphResult<Option<T>> {
    let metadata_changes = graph.metadata_changes.clone();
    let drain_timeout = operations.next_deadline();
    tokio::select! {
        _ = cancelled(cancel) => return Err(GraphError::Cancelled),
        job = graph.tasks.resources.next(), if !graph.tasks.resources.is_empty() => {
            if let Err(error) = crate::graph::engine::resource_tasks::complete(graph, &job) {
                log::debug!("Resource callback completed with a retained failure: {error}");
            }
            operations.dependencies_changed();
        }
        _ = drain_deadline(drain_timeout) => {},
        result = other => return Ok(Some(result)),
        completion = operations.futures.next(), if !operations.futures.is_empty() => {
            if let Some(completion) = completion { operations.complete(graph, completion)?; }
        }
        result = operations.retirements.next(), if !operations.retirements.is_empty() => {
            if let Some(result) = result {
                let completed = operations.complete_retirement(graph, result);
                if operations.retirements.is_empty() { operations.retiring.clear(); }
                completed?;
            }
        }
        command = commands.recv() => {
            handle_command(graph, operations, cancel,
                command.ok_or(GraphError::ControllerClosed)?, commands).await?;
        }
        _ = metadata_changes.notified() => super::super::publish_changes(graph),
    }
    Ok(None)
}

/// Waits for the stops that a failure of the affected components leads to. They finish on
/// their own, so a change requested while one is still releasing resources waits instead of
/// being rejected.
pub(in crate::graph::engine::controller) async fn settle_failure_stops(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    affected: &BTreeSet<usize>,
) -> GraphResult<()> {
    let limit = limit_of_an_operation(graph);
    settle_stops(
        graph,
        operations,
        cancel,
        commands,
        limit,
        |_, operations| {
            !operations.failure_stop.is_disjoint(affected)
                || !operations.stop_again.is_disjoint(affected)
        },
    )
    .await
}

/// Waits for each operation that a change with this `preview` meets: a hook that runs, a stop,
/// an exchange that has begun, and the task of a resource of the change. A step of the model
/// is whole, so what is requested in such a step comes after it (`requestRemove` and
/// `updateDue` in `spec/unit_change.qnt`). Returns whether there was one: the graph can be
/// another one then.
///
/// The change cuts the build of a component that it removes or replaces. A component that gets
/// a newer object beside the one that it has waits for nothing.
pub(in crate::graph::engine::controller) async fn settle_operations(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    preview: &ReconciliationPreview,
) -> GraphResult<bool> {
    let goes_on = |graph: &Graph, operations: &Operations| {
        let touched = [
            &preview.pause,
            &preview.replace,
            &preview.update,
            &preview.remove,
            &preview.restart,
        ];
        let touched = indices(graph, touched.into_iter().flatten());
        let kept = preview.retained_initial_creations(graph, operations);
        let builds_on = [&preview.replace, &preview.remove, &kept];
        let builds_on = indices(graph, builds_on.into_iter().flatten());
        let mut resources = preview.resources.iter().chain(&preview.remove_resources);
        operations.conflicts(&touched, true)
            || is_under_way(operations, &touched, &builds_on)
            || resources.any(|id| graph.tasks.resources.contains(id))
    };
    if !goes_on(graph, operations) {
        return Ok(false);
    }
    let limit = limit_of_an_operation(graph);
    settle_stops(graph, operations, cancel, commands, limit, goes_on).await?;
    Ok(true)
}

/// Waits until no hook runs or is due for the components `members` of the change that is
/// carried out. One can have failed since [`settle_operations`], and its `stop` comes then.
pub(super) async fn settle_members(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    members: &BTreeSet<usize>,
) -> GraphResult<()> {
    let limit = limit_of_an_operation(graph);
    settle_stops(
        graph,
        operations,
        cancel,
        commands,
        limit,
        |_, operations| {
            operations.conflicts_with_groups(members)
                || is_under_way(operations, members, &BTreeSet::new())
        },
    )
    .await
}

pub(super) fn indices<'a>(
    graph: &Graph,
    ids: impl Iterator<Item = &'a ComponentId>,
) -> BTreeSet<usize> {
    ids.filter_map(|id| graph.ids.get(id).copied()).collect()
}

/// Whether a hook runs or is due for one of `members`, apart from the build of those in
/// `builds_on`. A `stop` that failed and that nobody calls again is not due.
fn is_under_way(
    operations: &Operations,
    members: &BTreeSet<usize>,
    builds_on: &BTreeSet<usize>,
) -> bool {
    !operations.failure_stop.is_disjoint(members)
        || !operations.stop_again.is_disjoint(members)
        || members.iter().any(|index| {
            let active = operations.active.get(index);
            active.is_some_and(|active| match active.operation {
                Operation::Process => false,
                Operation::Create => !builds_on.contains(index),
                _ => true,
            })
        })
}

/// Each hook has its own limit. The longest way of a component is a build or a start that
/// fails and a drain, and the `stop` after it.
fn limit_of_an_operation(graph: &Graph) -> std::time::Duration {
    let begins = graph
        .activation_timeout
        .max(graph.construction_timeout)
        .max(graph.resource_construction_timeout);
    begins.saturating_add(graph.cleanup_timeout.saturating_mul(2))
}

async fn settle_stops(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    limit: std::time::Duration,
    goes_on: impl Fn(&Graph, &Operations) -> bool,
) -> GraphResult<()> {
    let limit = tokio::time::sleep(limit);
    tokio::pin!(limit);
    while goes_on(graph, operations) {
        advance(graph, operations, cancel).await?;
        if !goes_on(graph, operations) {
            break;
        }
        let ended = takes_an_event(graph, operations, cancel, commands, &mut limit).await?;
        if ended.is_some() {
            return Err(GraphError::ReconciliationTimeout);
        }
    }
    Ok(())
}

/// Calls the `stop` hook again of each component of `desired` whose last call failed and can
/// pass, or for which a retry was requested, and waits for it. The graph's own calls count
/// against the same limit as its other retries (`spec/component_state.qnt`, P8). Returns
/// those components.
pub(in crate::graph::engine::controller) async fn stop_again(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    desired: &DesiredTopology,
) -> GraphResult<BTreeSet<ComponentId>> {
    let observed = graph.observed();
    let mut due = BTreeMap::new();
    for component in &desired.components {
        let id = component.descriptor.id();
        let Some(node) = observed.components.get(id).filter(|node| {
            node.state() == crate::graph::LifecycleState::Stopping && node.clean_up_failed()
        }) else {
            continue;
        };
        let asked = graph.retry_requests.lock_recover().remove(id);
        if asked || observed.retries_by_itself(node) {
            due.insert(id.clone(), if asked { 0 } else { node.retries + 1 });
        }
    }
    if due.is_empty() {
        // A stop request can have been the next call of a `stop` that had failed.
        after_the_stops(graph, desired);
        return Ok(BTreeSet::new());
    }
    let affected: BTreeSet<_> = due
        .keys()
        .filter_map(|id| graph.ids.get(id).copied())
        .collect();
    for (id, retries) in &due {
        if let Some(&index) = graph.ids.get(id) {
            operations.retries_the_start(graph, index);
            operations.calls_the_clean_up_again(graph, index, *retries);
        }
        graph.retry_times.insert(id.clone(), Utc::now());
    }
    operations.stop_again.extend(&affected);
    settle_failure_stops(graph, operations, cancel, commands, &affected).await?;
    after_the_stops(graph, desired);
    Ok(due.into_keys().collect())
}

/// The graph can have changed while the `stop` of a component had failed.
fn after_the_stops(graph: &mut Graph, desired: &DesiredTopology) {
    kept::connects_after_a_stop(graph);
    for component in &desired.components {
        blocks_at_rest(graph, component.descriptor.id());
    }
}

/// A component whose `stop` returned is Blocked when a part that it needs has left the graph
/// meanwhile (P5).
fn blocks_at_rest(graph: &Graph, id: &ComponentId) {
    let observed = graph.observed();
    let rests = observed.components.get(id).is_some_and(|node| {
        node.state() == crate::graph::LifecycleState::Stopped && node.failure.is_none()
    });
    if !rests {
        return;
    }
    let waits = binding_waits(graph, id);
    if !waits.is_empty() {
        update(graph, |state| {
            if let Some(node) = state.components.get_mut(id) {
                node.waiting_for = waits;
            }
        });
    }
}

pub(super) async fn settle_retirements(
    graph: &mut Graph,
    operations: &mut Operations,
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

/// Waits until the component has paused, or has failed instead.
fn pause_ends(graph: &Graph, id: &ComponentId) -> impl Future<Output = GraphResult<()>> {
    let id = id.clone();
    let mut observed = graph.observed.subscribe();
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
    }
}

/// Asks the work of each of `members` to end at once. One that stops already keeps its way.
/// Returns whom it asked.
pub(super) fn cut_work(
    graph: &Graph,
    operations: &mut Operations,
    members: &BTreeSet<usize>,
) -> BTreeSet<ComponentId> {
    let mut asked = BTreeSet::new();
    for &index in members {
        let works = { operations.active.get(&index) }
            .is_some_and(|active| active.operation == Operation::Process);
        let is_asked = operations.quiescing.contains(&index)
            && !operations.resume_after_quiesce.contains(&index);
        if works && !is_asked && !operations.drains_for_a_stop(index) {
            operations.pause_for_drain(graph, index, Ask::Stop(StopMode::Abort));
            let id = graph.nodes[index].descriptor.id();
            component_log::ends_at_once(graph, id);
            asked.insert(id.clone());
        }
    }
    asked
}

/// What stops at once does not wait for the rest of the pass, for example for a `start` that
/// goes on. So before the plan these are asked: each component that leaves with a change that
/// says so, and each reader of it that stays as it is. Every other one comes with the plan.
/// Returns whom it asked, for [`goes_on`].
pub(in crate::graph::engine::controller) fn cut_before_the_plan(
    graph: &Graph,
    operations: &mut Operations,
    desired: &DesiredTopology,
    at_once: &BTreeSet<ComponentId>,
    updates: &BTreeMap<ComponentId, ComponentUpdateExecution>,
) -> BTreeSet<ComponentId> {
    let leaves = |id: &ComponentId| at_once.contains(id) && !desired.has_component(id);
    let now = crate::graph::engine::GraphOfChange {
        topology: desired,
        awaiting: &desired.awaiting,
    };
    let loses_its_sender = |edge: &EdgeDefinition| {
        let (sender, reader) = (&edge.from.component, &edge.to.component);
        let node = { graph.ids.get(sender) }.and_then(|index| graph.nodes.get(*index));
        let names_it = || {
            let port = Some(edge.from.port.as_str());
            node.is_some_and(|node| now.waits_for(reader, node.name.as_str(), port))
        };
        let stays_as_it_is = || !updates.contains_key(reader) && names_it();
        leaves(sender) && (!desired.has_component(reader) || stays_as_it_is())
    };
    let edges = graph.snapshot.edges.iter().map(|edge| &edge.definition);
    let readers = { edges.filter(|edge| loses_its_sender(edge)) }.map(|edge| &edge.to.component);
    let leaving = graph.ids.keys().filter(|id| leaves(id));
    let members = indices(graph, leaving.chain(readers));
    cut_work(graph, operations, &members)
}

/// The pass has ended. Those of `asked` that it did not stop work again.
pub(in crate::graph::engine::controller) fn goes_on(
    graph: &Graph,
    operations: &mut Operations,
    asked: &BTreeSet<ComponentId>,
) {
    operations.resume_quiescing(&indices(graph, asked.iter()));
    if let Err(error) = resume(graph, operations, asked) {
        // The component has the failure. It is no answer to the change.
        log::error!("A component does not go on after a change: {error}");
    }
}

pub(super) async fn pause_reconciliation(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    index: usize,
    ask: Ask,
) -> GraphResult<()> {
    // It can have failed since the change began, or a start of the graph's own goes on.
    let member = BTreeSet::from([index]);
    settle_members(graph, operations, cancel, commands, &member).await?;
    if !operations.active.contains_key(&index) {
        return Ok(());
    }
    match ask {
        Ask::Stop(StopMode::Abort) => drop(cut_work(graph, operations, &member)),
        _ => operations.pause_for_drain(graph, index, ask),
    }
    let id = graph.nodes[index].descriptor.id().clone();
    let limit = graph.cleanup_timeout;
    let ended = pause_ends(graph, &id);
    let mut result = drive_reconciliation(graph, operations, cancel, commands, limit, ended).await;
    if matches!(result, Err(GraphError::ReconciliationTimeout))
        && ask == Ask::Stop(StopMode::Drain)
        && graph.data_flow.has(&id)
    {
        // A drain that reaches its limit ends with an abort, and the change goes on. The
        // step that was cut comes again when the next object goes on with the data.
        operations.pause_for_drain(graph, index, Ask::Stop(StopMode::Abort));
        let ended = pause_ends(graph, &id);
        result = drive_reconciliation(graph, operations, cancel, commands, limit, ended).await;
    }
    if matches!(result, Err(GraphError::Reported { .. })) {
        // It failed instead. When its `stop` has returned it rests, and the change goes on.
        return settle_members(graph, operations, cancel, commands, &member).await;
    }
    if result.is_err() {
        operations.resume_quiescing(&member);
    }
    result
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
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    retirement: Option<super::super::Retirement>,
    is_retried: bool,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let delete_owned_resources =
        retirement.is_some_and(|retirement| retirement.intent == crate::graph::StateIntent::Erase);
    let dispose = retirement.is_some();
    let slot = graph.components[index].clone();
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
            // An object that is gone left the data for the next one, which begins again.
            let kept = retirement.loses_data.then(|| slot.take());
            let kept = kept.transpose()?.and_then(|mut lease| lease.kept.take());
            let link = graph.data_flow.link(&slot.id);
            if let Some(link) = link.filter(|_| retirement.loses_data) {
                link.loses_its_data(kept).await?;
            }
            let built =
                graph.observed().components[&slot.id].realization != RealizationState::Pending;
            if built || retirement.reason == crate::graph::DisposeReason::Removal {
                super::super::publish_disposing(graph, &slot.id);
            }
        } else if failed && is_retried {
            // The component failed and its stop ran then: the retry only
            // acknowledges the failure, so that the object can start again. Without a
            // retry it stays Failed (`settle` in `spec/component_state.qnt`).
            operations.retries_the_start(graph, index);
            super::super::stop::acknowledge_stop(graph, &slot.id);
        }
        return discard_staged(graph, operations, cancel, index, retirement, commands).await;
    }
    count_clean_up(graph, operations, index);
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
        cancel,
        commands,
        graph.cleanup_timeout,
        async { response.await.map_err(|_| GraphError::ControllerClosed)? },
    )
    .await?;
    if retirement.is_some_and(|it| it.reason == crate::graph::DisposeReason::Removal) {
        // The clean-up of a failed creation was still to be done: the
        // component leaves the graph from Disposing, as every other.
        super::super::publish_disposing(graph, &slot.id);
    }
    discard_staged(graph, operations, cancel, index, retirement, commands).await
}

/// Disposes the staged object of a component that leaves its node, after the active one,
/// which has the data, and ends the build that waits for its place (T3). A component that only
/// stops keeps both.
pub(super) async fn discard_staged(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    retirement: Option<super::super::Retirement>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let Some(retirement) = retirement.filter(|_| operations.uses_the_second_place(graph, index))
    else {
        return Ok(());
    };
    let answered = operations.discard(graph, index, retirement.reason);
    let limit = graph.cleanup_timeout;
    let discarded = async { answered.await.map_err(|_| GraphError::ControllerClosed)? };
    drive_reconciliation(graph, operations, cancel, commands, limit, discarded).await
}

/// Counts another call of a `stop` or a `dispose` that failed: the graph's own retries have a limit, and a
/// request starts the count again (`spec/component_state.qnt`, P8).
fn count_clean_up(graph: &Graph, operations: &Operations, index: usize) {
    let id = graph.nodes[index].descriptor.id();
    let observed = graph.observed();
    if let Some(node) = observed
        .components
        .get(id)
        .filter(|it| it.clean_up_failed())
    {
        let asked = graph.retry_requests.lock_recover().remove(id);
        let retries = if asked { 0 } else { node.retries + 1 };
        operations.calls_the_clean_up_again(graph, index, retries);
    }
}
