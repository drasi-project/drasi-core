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

//! Executing a previewed reconciliation under its reservation, and settling the result.

use super::*;

/// Applies a previewed topology change.
///
/// Before `commit_desired`, an error leaves the previous desired topology in
/// place. After it, the change is observable, so the only error is
/// [`GraphError::Cancelled`]; everything else is recorded on the returned
/// report (see [`ReconciliationReport`]).
pub(in crate::graph::engine::controller) async fn execute(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    supplied: ReconciliationPreview,
    bindings: TopologyBindings,
    commands: &mut CommandReceiver,
) -> GraphResult<ReconciliationReport> {
    if operations.reconciliation.is_some() {
        return Err(GraphError::OperationInProgress);
    }
    operations.reconciliation = Some(ReconciliationReservation {
        components: supplied
            .pause
            .iter()
            .chain(&supplied.create)
            .chain(&supplied.replace)
            .chain(&supplied.update)
            .chain(&supplied.remove)
            .chain(&supplied.restart)
            .cloned()
            .collect(),
        committed: false,
    });
    operations.leaving.extend(supplied.remove.iter().cloned());
    // Also one that an earlier change could not remove, and that is not in `supplied`.
    graph.data_flow.begin_to_leave(&operations.leaving);
    let lose_a_sender = operations.who_loses_a_sender(graph);
    let result = execute_reserved(graph, operations, cancel, supplied, bindings, commands).await;
    operations.reconciliation = None;
    operations.leaving.retain(|id| graph.ids.contains_key(id));
    operations.publish_who_lost_a_sender(graph, lose_a_sender);
    operations.dependencies_changed();
    let metadata = flush_metadata(graph, operations, cancel, commands).await;
    match result {
        Ok(mut report) => {
            record_committed(&mut report, FailurePhase::Control, metadata)?;
            if !report.failures.is_empty() {
                report.summary = OperationSummary::CompletedWithFailures;
            }
            Ok(report)
        }
        Err(primary) => match metadata {
            Ok(()) => Err(primary),
            Err(error) => Err(GraphError::Cleanup {
                primary: Some(Box::new(primary)),
                errors: vec![error],
            }),
        },
    }
}

// INVARIANT: component; resource user; resource; relationship; reserved reconciliation;
// committed node
#[allow(clippy::expect_used)]
pub(super) async fn execute_reserved(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    supplied: ReconciliationPreview,
    bindings: TopologyBindings,
    commands: &mut CommandReceiver,
) -> GraphResult<ReconciliationReport> {
    check_revision(graph, supplied.revision)?;
    if supplied.desired.graph_id != graph.snapshot.id.as_ref() {
        return Err(topology("preview belongs to another graph"));
    }
    let affected: BTreeSet<_> = supplied
        .pause
        .iter()
        .chain(&supplied.update)
        .filter_map(|id| graph.ids.get(id).copied())
        .collect();
    if operations.conflicts(&affected, true) || !operations.failure_stop.is_disjoint(&affected) {
        return Err(GraphError::OperationInProgress);
    }
    for (id, (generation, epoch)) in &supplied.epochs {
        let observed = graph.observed();
        let current = observed
            .components
            .get(id)
            .ok_or(GraphError::StaleGeneration)?;
        if &current.generation != generation || &current.operation != epoch {
            return Err(GraphError::StaleGeneration);
        }
    }
    let mut plan = preview_with_updates(graph, supplied.changes.clone(), supplied.updates.clone())?;
    if !supplied.same_impact(&plan) {
        return Err(GraphError::StalePreview {
            revision: supplied.revision,
        });
    }
    if !supplied.delete_owned_resources.is_subset(&plan.remove) {
        return Err(topology(
            "state cleanup must only target removed components",
        ));
    }
    plan.takes_over(supplied);
    if plan
        .resources
        .iter()
        .chain(&plan.remove_resources)
        .any(|id| graph.tasks.resources.contains(id))
    {
        return Err(GraphError::OperationInProgress);
    }
    let defer_activation = bindings.defer_activation;
    let defer_creation = bindings.deferred_management_validation;
    let (mut prepared, supplied_resources) =
        prepare_owned(graph, operations, cancel, commands, &plan, bindings).await?;
    let metadata_changes = graph.metadata_changes.clone();
    for id in plan.remove.iter().chain(&plan.replace) {
        let Some(&index) = graph.ids.get(id) else {
            continue;
        };
        if let Some(active) = operations
            .active
            .get(&index)
            .filter(|active| active.operation == Operation::Create)
        {
            active.abort.abort();
            operations.stop_after_abort.insert(index);
            let deadline = tokio::time::sleep(graph.cleanup_timeout);
            tokio::pin!(deadline);
            while operations.active.contains_key(&index) {
                operations.advance_drains(graph)?;
                operations.advance_start(graph)?;
                operations.advance_stop(graph)?;
                begin_handle_requests(graph, operations, cancel).await?;
                tokio::select! {
                    biased;
                    _ = cancelled(cancel) => return Err(GraphError::Cancelled),
                    _ = &mut deadline => return Err(GraphError::ReconciliationTimeout),
                    completion = operations.futures.next() => {
                        if let Some(completion) = completion { operations.complete(graph, completion)?; }
                    }
                    command = commands.recv() => {
                        handle_command(graph, operations, cancel,
                            command.ok_or(GraphError::ControllerClosed)?, commands).await?;
                    }
                    _ = metadata_changes.notified() => super::super::publish_changes(graph),
                }
            }
        }
    }
    // The start of a Blocked component waits on with the object that replaces its own.
    let waiting_starts: Vec<_> = plan
        .replace
        .iter()
        .filter_map(|id| {
            let start = operations.pending_auto_start.get(graph.ids.get(id)?)?;
            Some((id.clone(), start.clone()))
        })
        .collect();
    // Initial wiring must not cancel an initializer that may need those ports.
    let retained_creations = plan.retained_initial_creations(graph, operations);
    let activate_blocked: BTreeSet<_> = plan
        .pause
        .iter()
        .filter(|id| {
            !retained_creations.contains(*id)
                && graph.observed().components[*id].realization != RealizationState::Created
        })
        .cloned()
        .collect();
    let mut report = ReconciliationReport {
        revision: plan.revision,
        summary: OperationSummary::Completed,
        committed: false,
        creation: BTreeMap::new(),
        startup: None,
        removed: BTreeSet::new(),
        failures: Vec::new(),
        clean_up_failed: BTreeSet::new(),
        goes_on_without_them: false,
        waiting: BTreeSet::new(),
        brings_them_next: false,
        has: None,
    };
    let stop: BTreeSet<_> = plan
        .replace
        .iter()
        .chain(&plan.remove)
        .chain(&plan.restart)
        .chain(&activate_blocked)
        .cloned()
        .collect();
    let at_once = indices(graph, plan.cut(&stop).iter());
    let boundary = async {
        // What stops at once waits for nobody's work, and for no other stop.
        cut_work(graph, operations, &at_once);
        let (first, then): (Vec<usize>, Vec<usize>) = { graph.order.iter().copied() }
            .filter(|index| {
                let id = graph.nodes[*index].descriptor.id();
                plan.pause.contains(id) && !retained_creations.contains(id)
            })
            .partition(|index| at_once.contains(index));
        for index in first.into_iter().chain(then) {
            let ask = match stop.contains(graph.nodes[index].descriptor.id()) {
                true if at_once.contains(&index) => Ask::Stop(StopMode::Abort),
                true => Ask::Stop(StopMode::Drain),
                false => Ask::Pause,
            };
            pause_reconciliation(graph, operations, cancel, commands, index, ask).await?;
        }
        Ok::<_, GraphError>(())
    }
    .await;
    if let Err(error) = boundary {
        if matches!(error, GraphError::Cancelled) {
            return Err(error);
        }
        report.failures.push(failure(error, FailurePhase::Removal));
        report.summary = OperationSummary::CompletedWithFailures;
        operations.resume_quiescing(&at_once);
        let resumed = resume(graph, operations, &plan.pause);
        record_committed(&mut report, FailurePhase::Activation, resumed)?;
        return Ok(report);
    }
    // One that only stops holds nothing back: when its `stop` fails, the change goes on. Its
    // object gets new settings whatever that `stop` came to.
    let only_stops = |id: &ComponentId| {
        plan.restart.contains(id) && !plan.replace.contains(id) && !plan.remove.contains(id)
    };
    let mut still_stopping = Vec::new();
    // Subscribers are stopped and disposed before their producers (7.7).
    for index in graph.order.clone().into_iter().rev() {
        let id = graph.nodes[index].descriptor.id().clone();
        if stop.contains(&id) {
            if kept::is_stalled(graph, &id) {
                // Only a request calls the hook again (P8).
                let failure = graph.observed().components[&id].failure.clone();
                if !only_stops(&id) {
                    report.failures.extend(failure);
                    report.clean_up_failed.insert(id);
                }
                continue;
            }
            if let Err(error) = stop_instance(
                graph,
                operations,
                cancel,
                index,
                if plan.remove.contains(&id) {
                    Some(super::super::Retirement {
                        reason: crate::graph::DisposeReason::Removal,
                        intent: if plan.delete_owned_resources.contains(&id) {
                            crate::graph::StateIntent::Erase
                        } else {
                            crate::graph::StateIntent::Preserve
                        },
                        loses_data: false,
                    })
                } else if plan.replace.contains(&id) {
                    // Only a removal erases (P10): when the next object begins again, the
                    // graph empties what it keeps for the component (G6).
                    Some(super::super::Retirement {
                        loses_data: loses_data(&plan, &id)
                            || operations.loses_data_at_switch(index),
                        ..super::super::Retirement::preserve(
                            crate::graph::DisposeReason::Replacement,
                        )
                    })
                } else {
                    None
                },
                plan.retried.contains_key(&id),
                commands,
            )
            .await
            {
                if matches!(error, GraphError::Cancelled) {
                    return Err(error);
                }
                let phase = match graph.observed().components[&id].realization {
                    RealizationState::Created => FailurePhase::Stop,
                    _ => FailurePhase::Removal,
                };
                let failure = failure(error, phase);
                update(graph, |state| {
                    state.components.get_mut(&id).expect("component").failure =
                        Some(failure.clone())
                });
                if only_stops(&id) {
                    still_stopping.push(failure);
                } else {
                    report.failures.push(failure);
                    report.clean_up_failed.insert(id);
                }
            }
        }
    }
    // A second object goes before its resources, while the active one goes on.
    let released: BTreeSet<_> = plan
        .resources
        .iter()
        .chain(&plan.remove_resources)
        .cloned()
        .collect();
    for index in graph.order.clone() {
        let slot = &graph.components[index];
        if stop.contains(&slot.id) || !slot.stages_one_of(&released) {
            continue;
        }
        let id = slot.id.clone();
        let retirement =
            super::super::Retirement::preserve(crate::graph::DisposeReason::Replacement);
        let discarded =
            discard_staged(graph, operations, cancel, index, Some(retirement), commands).await;
        match discarded {
            Ok(()) => {}
            Err(GraphError::Cancelled) => return Err(GraphError::Cancelled),
            Err(error) => {
                log::error!("The second object of component {id} could not be disposed: {error}");
                report.failures.push(failure(error, FailurePhase::Removal));
            }
        }
    }
    let mut cleanup_touched = BTreeSet::new();
    if report.failures.is_empty() {
        let cleanup_order = crate::graph::engine::resources::cleanup_order(
            graph.snapshot.resources.values(),
            &graph.snapshot.resource_dependencies,
        )?;
        for id in cleanup_order
            .iter()
            .filter(|id| plan.resources.contains(*id) || plan.remove_resources.contains(*id))
        {
            let Some(spec) = graph.snapshot.resources.get(id) else {
                continue;
            };
            if !graph.resource_handles.contains_key(id)
                && !graph.pending_resource_cleanup.contains_key(id)
                && !graph.tasks.resources.contains(id)
            {
                continue;
            }
            if spec.ownership == ResourceOwnership::Graph {
                cleanup_touched.insert(id.clone());
                update(graph, |state| {
                    state.resources.get_mut(id).expect("resource").realization =
                        ResourceRealization::CleanupRequired
                });
                let result =
                    match crate::graph::engine::resources::ensure_released_dependents(graph, id) {
                        Err(error) => Err(error),
                        Ok(()) => {
                            let job = crate::graph::engine::resource_tasks::shutdown(graph, id)?;
                            let result = drive_reconciliation(
                                graph,
                                operations,
                                cancel,
                                commands,
                                graph.cleanup_timeout,
                                job.wait(),
                            )
                            .await;
                            if job.joined() {
                                crate::graph::engine::resource_tasks::complete(graph, &job)
                            } else {
                                result
                            }
                        }
                    };
                if let Err(error) = result {
                    if matches!(error, GraphError::Cancelled) {
                        return Err(error);
                    }
                    let failure = failure(error, FailurePhase::Removal);
                    update(graph, |state| {
                        state.resources.get_mut(id).expect("resource").failure =
                            Some(failure.clone())
                    });
                    report.failures.push(failure);
                } else {
                    debug_assert!(!graph.tasks.resources.contains(id));
                }
            }
        }
    }
    if !report.failures.is_empty() {
        let failed = &report.clean_up_failed;
        report.goes_on_without_them = report.waits_for_a_clean_up()
            && failed.iter().all(|id| kept::is_stalled(graph, id))
            && !failed.is_disjoint(&plan.remove);
        report.summary = OperationSummary::CompletedWithFailures;
        let resumed = resume(
            graph,
            operations,
            &plan.pause.difference(&stop).cloned().collect(),
        );
        record_committed(&mut report, FailurePhase::Activation, resumed)?;
        return Ok(report);
    }
    // A component that is to get settings can have failed since the look at the plan. It is
    // Failed when its `stop` has returned, and gets a new object then (`needsNew` in
    // `spec/unit_change.qnt`).
    let updated = indices(graph, plan.update.iter());
    let settled = settle_members(graph, operations, cancel, commands, &updated).await;
    let beginnings = graph.snapshot.beginnings.clone();
    let committed = match settled {
        Err(GraphError::Cancelled) => return Err(GraphError::Cancelled),
        settled => settled.and_then(|()| commit_desired(graph, operations, &plan, &mut prepared)),
    };
    let retirement_failures = match committed {
        Ok(failures) => failures,
        Err(error) => {
            report.failures.push(failure(error, FailurePhase::Binding));
            report.summary = OperationSummary::CompletedWithFailures;
            let resumed = resume(
                graph,
                operations,
                &plan.pause.difference(&stop).cloned().collect(),
            );
            record_committed(&mut report, FailurePhase::Activation, resumed)?;
            return Ok(report);
        }
    };
    for (id, start) in waiting_starts {
        if let Some(&index) = graph.ids.get(&id) {
            operations.pending_auto_start.insert(index, start);
        }
    }
    report.revision = graph.snapshot.revision;
    report.committed = true;
    if let Some(resources) = supplied_resources {
        resources.adopted(&graph.resource_handles).await;
        graph
            .rejected_resources
            .retain(|resources| !resources.complete());
    }
    operations
        .reconciliation
        .as_mut()
        .expect("reserved reconciliation")
        .committed = true;
    stays_with_its_data(graph, operations, cancel, commands, &plan, &beginnings).await?;
    let mut retirement_failed = !retirement_failures.is_empty();
    report.failures.extend(retirement_failures);
    report.removed = plan.remove.clone();
    for result in settle_retirements(graph, operations, cancel, commands).await {
        retirement_failed |= result.is_err();
        record_committed(&mut report, FailurePhase::Removal, result)?;
    }
    if retirement_failed || !plan.remove.is_empty() || !plan.replace.is_empty() {
        update(graph, |state| {
            state.retirement_failures = report.failures.clone();
        });
    }
    report.failures.extend(still_stopping);
    if retirement_failed {
        report.summary = OperationSummary::CompletedWithFailures;
        return Ok(report);
    }
    // The desired topology is now published and observable, so the caller must
    // receive this report: from here on only controller cancellation aborts, and
    // every other failure is recorded against the committed revision.
    let resources = realize_resources(
        graph,
        operations,
        cancel,
        &mut prepared,
        &mut report,
        commands,
    )
    .await;
    let mut realized = record_committed(&mut report, FailurePhase::Creation, resources)?.is_some();
    if realized {
        let components = realize(
            graph,
            operations,
            cancel,
            &plan,
            &mut report,
            commands,
            defer_creation,
        )
        .await;
        realized = record_committed(&mut report, FailurePhase::Creation, components)?.is_some();
    }
    failed_ones_wait(graph);
    let affected: BTreeSet<_> = plan
        .pause
        .iter()
        .chain(&plan.create)
        .chain(&plan.replace)
        .chain(&plan.restart)
        .chain(&activate_blocked)
        .filter_map(|id| graph.ids.get(id).copied())
        // Its exchange comes after this change, and the new object starts then.
        .filter(|index| !operations.holds_starts(*index))
        .collect();
    let settled = settle(graph, operations, cancel, &affected, commands).await;
    let settled = record_committed(&mut report, FailurePhase::Activation, settled)?.is_some();
    // Producers paused for the commit are resumed even when the graph did not
    // settle; leaving them paused would silently stall every downstream subscriber.
    let resumed = resume(graph, operations, &plan.pause);
    record_committed(&mut report, FailurePhase::Activation, resumed)?;
    let mut start: BTreeSet<_> = plan
        .create
        .iter()
        .chain(&plan.replace)
        .chain(&plan.restart)
        .chain(&activate_blocked)
        .filter(|id| graph.waits_for_its_change(id).is_none())
        // One that is Failed stays so, and one whose `stop` failed is not at rest.
        .filter(|id| !only_stops(id) || graph.observed().components[*id].failure.is_none())
        .filter_map(|id| graph.ids.get(id).copied())
        .collect();
    if !start.is_empty() && realized && !defer_activation {
        if defer_creation {
            // Nothing starts while a connection near it is still to be made
            // by the creations deferred here (7.7, Start).
            let held = connecting(graph, operations);
            let later: BTreeSet<_> = start
                .iter()
                .copied()
                .filter(|index| held.contains(graph.nodes[*index].descriptor.id()))
                .collect();
            start.retain(|index| !later.contains(index));
            defer_startup(graph, operations, later);
        }
        // An update is confirmed after this change, so its start comes later too, also
        // when the new object is not built yet. So does the start after an exchange, and after a
        // store that is behind.
        let (later, now): (BTreeSet<_>, BTreeSet<_>) = start.into_iter().partition(|index| {
            graph.components[*index].awaiting_update_confirmation()
                || operations.holds_starts(*index)
                || graph.data_flow.has_no_room(&graph.components[*index].id)
        });
        start = now;
        for index in later {
            let id = graph.nodes[index].descriptor.id();
            if starts_by_itself(graph, id) && graph.observed().components[id].failure.is_none() {
                operations
                    .pending_auto_start
                    .insert(index, Default::default());
            }
        }
        if settled && !start.is_empty() {
            let (reply, receiver) = oneshot::channel();
            operations.begin_start(graph, start, Some(reply), StartedBy::Graph);
            let startup = drive_reconciliation(
                graph,
                operations,
                cancel,
                commands,
                graph.cleanup_timeout,
                async { receiver.await.map_err(|_| GraphError::ControllerClosed)? },
            )
            .await;
            if let Some(startup) = record_committed(&mut report, FailurePhase::Activation, startup)?
            {
                report.startup = Some(startup);
            }
        } else if !settled {
            // A conflicting lifecycle group is still active. Preserve its
            // report and start these members when their own domain is free.
            defer_startup(graph, operations, start);
        }
    }
    if !report.failures.is_empty()
        || report
            .creation
            .values()
            .any(|outcome| !matches!(outcome, CreationOutcome::Created))
        || report
            .startup
            .as_ref()
            .is_some_and(|report| report.summary != OperationSummary::Completed)
    {
        report.summary = OperationSummary::CompletedWithFailures;
    }
    Ok(report)
}

/// A component that a change was to remove is in the configuration again, with another beginning
/// than it had `before`, and its object and its data have stayed (P5). Its store hears of that
/// now: the component can be at rest until the process ends, and the next one compares the two
/// (P10, LG3).
async fn stays_with_its_data(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
    plan: &ReconciliationPreview,
    before: &BTreeMap<ComponentId, crate::graph::made_with::Beginning>,
) -> GraphResult<()> {
    let observed = graph.observed();
    let has_object = |id: &ComponentId| {
        let node = observed.components.get(id);
        node.is_some_and(|node| node.realization == RealizationState::Created)
    };
    let now = graph.snapshot.beginnings.iter();
    let stayed = now
        .filter(|(id, now)| {
            before.get(*id) != Some(*now) && has_object(id) && !loses_data(plan, id)
        })
        .filter_map(|(id, _)| {
            let index = *graph.ids.get(id)?;
            let stays = !operations.loses_data_at_switch(index);
            let link = graph.data_flow.link(id).filter(|_| stays)?;
            Some((link, super::super::build::configured(graph, index)?))
        });
    for (link, configured) in stayed.collect::<Vec<_>>() {
        let limit = graph.cleanup_timeout;
        let hears = async {
            link.goes_on_with(&configured)?;
            if let Some(store) = link.store() {
                let told = crate::graph::component_type::tell_store(&store, &configured, true);
                told.await
                    .map_err(|error| GraphError::internal_cause("keep the data", error.source))?;
            }
            Ok(())
        };
        match drive_reconciliation(graph, operations, cancel, commands, limit, hears).await {
            Err(GraphError::Cancelled) => return Err(GraphError::Cancelled),
            // It hears of it again when the component starts.
            Err(error) => log::warn!(
                "The store of `{}` does not know yet that the component has stayed: {error}",
                configured.name
            ),
            Ok(()) => {}
        }
    }
    Ok(())
}

/// What a Failed component waits for changes with the graph, as it does for one at rest. It
/// stays Failed, and the graph tries it again only when all is there (`canRetryStart` in
/// `spec/component_state.qnt`).
fn failed_ones_wait(graph: &Graph) {
    let observed = graph.observed();
    for (id, node) in &observed.components {
        if node.state() != crate::graph::LifecycleState::Failed {
            continue;
        }
        let now = binding_waits(graph, id);
        if node.waiting_for != now {
            update(graph, |state| {
                if let Some(node) = state.components.get_mut(id) {
                    node.waiting_for = now;
                }
            });
        }
    }
}

/// Whether the component begins again with its next object (G6).
fn loses_data(plan: &ReconciliationPreview, id: &ComponentId) -> bool {
    let update = plan.updates.get(id);
    plan.begins_again.contains(id)
        || update.is_some_and(|update| update.plan.loses == drasi_contracts::contract::Loss::Data)
}

/// Records a post-commit step's failure on the committed report.
///
/// Returns the step's value, or `None` once its failure is recorded. Only
/// [`GraphError::Cancelled`] propagates: it means the controller is shutting
/// down, and the caller replies with it before tearing the graph down.
pub(super) fn record_committed<T>(
    report: &mut ReconciliationReport,
    phase: FailurePhase,
    result: GraphResult<T>,
) -> GraphResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(GraphError::Cancelled) => Err(GraphError::Cancelled),
        Err(error) => {
            report.failures.push(failure(error, phase));
            Ok(None)
        }
    }
}

/// Waits, within the cleanup deadline, for lifecycle groups that began while
/// this reconciliation was realizing components.
pub(super) async fn settle(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    selected: &BTreeSet<usize>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let deadline = tokio::time::sleep(graph.cleanup_timeout);
    tokio::pin!(deadline);
    let metadata_changes = graph.metadata_changes.clone();
    while operations.conflicts(selected, true) {
        operations.advance_drains(graph)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        begin_handle_requests(graph, operations, cancel).await?;
        if !operations.conflicts(selected, true) {
            break;
        }
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            _ = &mut deadline => return Err(GraphError::ReconciliationTimeout),
            completion = operations.futures.next(), if !operations.futures.is_empty() => {
                if let Some(completion) = completion { operations.complete(graph, completion)?; }
            }
            command = commands.recv() => {
                handle_command(graph, operations, cancel,
                    command.ok_or(GraphError::ControllerClosed)?, commands).await?;
            }
            _ = metadata_changes.notified() => super::super::publish_changes(graph),
        }
    }
    Ok(())
}

/// Queues the components that a reconciliation would have started, applying
/// the same eligibility as an immediate startup, so they start automatically
/// once the in-flight lifecycle group completes.
pub(super) fn defer_startup(graph: &Graph, operations: &mut Operations, start: BTreeSet<usize>) {
    let observed = graph.observed();
    for index in start {
        let id = graph.nodes[index].descriptor.id();
        if starts_by_itself(graph, id)
            && observed.components[id].realization == RealizationState::Created
        {
            operations
                .pending_auto_start
                .insert(index, Default::default());
        }
    }
}
