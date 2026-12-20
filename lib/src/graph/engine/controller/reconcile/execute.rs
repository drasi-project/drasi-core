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
    controls: &mut PipeGuard,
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
        resources: supplied
            .resources
            .union(&supplied.remove_resources)
            .cloned()
            .collect(),
        resource_instances: graph
            .resource_handles
            .iter()
            .chain(graph.pending_resource_cleanup.iter())
            .filter(|(id, _)| {
                supplied.resources.contains(*id) || supplied.remove_resources.contains(*id)
            })
            .map(|(_, handle)| handle.scope_identity())
            .collect(),
        committed: false,
    });
    // A component restarted or replaced here keeps its volatile inputs on,
    // so nothing its producers send while it is stopped is lost.
    let held: BTreeSet<ComponentId> = supplied
        .restart
        .iter()
        .chain(&supplied.replace)
        .filter(|id| !supplied.remove.contains(*id))
        .cloned()
        .collect();
    graph.hold_subscribers(held.iter().cloned());
    let result = execute_reserved(
        graph, operations, controls, cancel, supplied, bindings, commands,
    )
    .await;
    graph.release_subscribers(&held, |id| {
        graph.observed().components.get(id).is_some_and(|node| {
            matches!(
                node.lifecycle,
                ComponentLifecycle::Starting | ComponentLifecycle::Running
            )
        })
    });
    operations.reconciliation = None;
    operations.dependencies_changed();
    let metadata = flush_metadata(graph, operations, controls, cancel, commands).await;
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
    controls: &mut PipeGuard,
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
        .filter_map(|id| graph.ids.get(id).copied())
        .collect();
    if operations.conflicts(&affected, true) || !operations.propagated_stop.is_disjoint(&affected) {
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
    plan.delete_owned_resources = supplied.delete_owned_resources;
    plan.retried = supplied.retried;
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
    let (mut prepared, supplied_resources) = prepare_owned(
        graph, operations, controls, cancel, commands, &plan, bindings,
    )
    .await?;
    validate_output_bindings(graph, &prepared)?;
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
                    completion = operations.futures.next() => {
                        if let Some(completion) = completion { operations.complete(graph, completion, controls)?; }
                    }
                    command = commands.recv() => {
                        handle_command(graph, operations, controls, cancel,
                            command.ok_or(GraphError::ControllerClosed)?, commands).await?;
                    }
                    _ = metadata_changes.notified() => crate::graph::engine::reaction_delivery::publish(graph),
                }
            }
        }
    }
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
    };
    let changing_edges: BTreeSet<_> = plan.rebind.union(&plan.unbind).cloned().collect();
    let boundary = async {
        for index in graph.order.clone() {
            let subscriber = graph.nodes[index].descriptor.id().clone();
            // Drain incoming work while this subscriber is still active, then
            // park it before advancing to its downstream subscribers.
            for edge in changing_edges
                .iter()
                .filter(|edge| edge.to.component == subscriber)
            {
                // Retirement already proved drain and fenced these exact owners.
                // Asking their now-closed journal to drain would block cleanup.
                if graph.component_retired(&edge.from.component)
                    && graph.component_retired(&edge.to.component)
                {
                    continue;
                }
                let Some((&edge_index, _)) =
                    graph.edges.iter().find(|(_, old)| &old.definition == edge)
                else {
                    continue;
                };
                if operations.invalidated_bindings.contains(&edge_index) {
                    continue;
                }
                let from = graph.ids[&edge.from.component];
                let progress = graph.components[from]
                    .take()?
                    .outputs
                    .iter()
                    .find(|output| output.edge == edge_index)
                    .map(|output| output.progress.clone());
                // A running subscriber reads what its producer published
                // before the connection changes; one that is not processing
                // does not hold the change back, and what it has not read on
                // a deleted connection is erased with it (7.2).
                let processing = operations
                    .active
                    .get(&index)
                    .is_some_and(|active| active.operation == Operation::Process);
                if let Some(progress) = progress.filter(|_| processing) {
                    let control =
                        controls.0.get(&edge_index).cloned().ok_or_else(|| {
                            GraphError::internal("bound edge has no drain control")
                        })?;
                    drive_reconciliation(
                        graph,
                        operations,
                        controls,
                        cancel,
                        commands,
                        graph.cleanup_timeout,
                        async { progress.drained(edge_index, control.as_ref()).await },
                    )
                    .await?;
                }
            }
            if plan.pause.contains(graph.nodes[index].descriptor.id())
                && !retained_creations.contains(graph.nodes[index].descriptor.id())
            {
                let id = graph.nodes[index].descriptor.id();
                let temporary = !plan.replace.contains(id)
                    && !plan.remove.contains(id)
                    && !plan.restart.contains(id)
                    && !activate_blocked.contains(id);
                pause_reconciliation(
                    graph, operations, controls, cancel, commands, index, temporary,
                )
                .await?;
            }
        }
        // A producer can commit between preflight and quiescence. Recheck before
        // stopping/replacing anything or releasing the original pipe bindings.
        validate_output_bindings(graph, &prepared)?;
        Ok::<_, GraphError>(())
    }
    .await;
    if let Err(error) = boundary {
        if matches!(error, GraphError::Cancelled) {
            return Err(error);
        }
        report.failures.push(failure(error, FailurePhase::Removal));
        report.summary = OperationSummary::CompletedWithFailures;
        let resumed = resume(graph, operations, &plan.pause);
        record_committed(&mut report, FailurePhase::Activation, resumed)?;
        return Ok(report);
    }
    let stop: BTreeSet<_> = plan
        .replace
        .iter()
        .chain(&plan.remove)
        .chain(&plan.restart)
        .chain(&activate_blocked)
        .cloned()
        .collect();
    for id in plan.remove.iter().chain(&plan.replace) {
        if let Some(&index) = graph.ids.get(id) {
            if let Err(error) =
                pause_control(graph, operations, controls, cancel, index, commands).await
            {
                if matches!(error, GraphError::Cancelled) {
                    return Err(error);
                }
                report.failures.push(failure(error, FailurePhase::Control));
                report.summary = OperationSummary::CompletedWithFailures;
                let resumed = resume(graph, operations, &plan.pause);
                record_committed(&mut report, FailurePhase::Activation, resumed)?;
                return Ok(report);
            }
        }
    }
    let resource_replacement_users: BTreeSet<_> = plan
        .resources
        .iter()
        .flat_map(|resource| resource_users(&plan.desired, resource))
        .collect();
    // Remove (7.7): the connections of the components retired here are
    // unbound first, then those components are stopped and disposed subscribers
    // before their producers.
    match unbind_retiring(graph, controls, &plan) {
        Ok(unbound) => prepared.unbound = unbound,
        Err(error) => {
            report.failures.push(failure(error, FailurePhase::Removal));
            report.summary = OperationSummary::CompletedWithFailures;
            let resumed = resume(graph, operations, &plan.pause);
            record_committed(&mut report, FailurePhase::Activation, resumed)?;
            return Ok(report);
        }
    }
    for index in graph.order.clone().into_iter().rev() {
        let id = graph.nodes[index].descriptor.id().clone();
        if stop.contains(&id) {
            if let Err(error) = stop_instance(
                graph,
                operations,
                controls,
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
                    })
                } else if plan.replace.contains(&id) {
                    // A reset of a kind that cannot rebuild its state
                    // erases what the component owns; the graph keeps its
                    // input positions, output numbering and source
                    // progress (7.3).
                    Some(super::super::Retirement {
                        reason: crate::graph::DisposeReason::Replacement,
                        intent: replaced_state(graph, &plan, &id),
                    })
                } else {
                    None
                },
                commands,
            )
            .await
            {
                if matches!(error, GraphError::Cancelled) {
                    return Err(error);
                }
                let failure = failure(error, FailurePhase::Stop);
                update(graph, |state| {
                    state.components.get_mut(&id).expect("component").failure =
                        Some(failure.clone())
                });
                report.failures.push(failure);
            }
            if resource_replacement_users.contains(&id) && !graph.deferred_activation.contains(&id)
            {
                // An owner-update drain is not a requested stop. Keep retry
                // eligibility without overriding a stop admitted while draining.
                update(graph, |state| {
                    state
                        .components
                        .get_mut(&id)
                        .expect("resource user")
                        .lifecycle_requested = false;
                });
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
                                controls,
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
        restore_unbound(graph, std::mem::take(&mut prepared.unbound));
        for (&index, edge) in &graph.edges {
            if edge.resources.keys().any(|id| cleanup_touched.contains(id)) {
                if let Some(control) = controls.0.get(&index) {
                    control.cancel();
                }
                operations.invalidated_bindings.insert(index);
                update(graph, |state| {
                    let observed = state
                        .relationships
                        .get_mut(&edge.definition)
                        .expect("relationship");
                    observed.binding = BindingState::Failed;
                    observed.availability = DataAvailability::Unavailable;
                    observed.failure = Some(report.failures[0].clone());
                    observed.transition_time = Utc::now();
                });
            }
        }
        report.summary = OperationSummary::CompletedWithFailures;
        let resumed = resume(
            graph,
            operations,
            &plan.pause.difference(&stop).cloned().collect(),
        );
        record_committed(&mut report, FailurePhase::Activation, resumed)?;
        return Ok(report);
    }
    let retirement_failures =
        match commit_desired(graph, operations, controls, &plan, &mut prepared) {
            Ok(failures) => failures,
            Err(error) => {
                restore_unbound(graph, std::mem::take(&mut prepared.unbound));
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
    if defer_activation {
        graph.deferred_activation.extend(
            plan.create
                .iter()
                .chain(&plan.replace)
                .chain(&plan.restart)
                .cloned(),
        );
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
    #[cfg(test)]
    if operations
        .source_schema_capture_test_gate
        .as_ref()
        .is_some_and(|(id, _, _)| plan.create.contains(id))
    {
        let (_, entered, release) = operations
            .source_schema_capture_test_gate
            .take()
            .expect("selected source schema test gate");
        entered.notify_one();
        tokio::select! {
            _ = release.notified() => {},
            _ = cancelled(cancel) => {},
        }
    }
    let mut retirement_failed = !retirement_failures.is_empty();
    report.failures.extend(retirement_failures);
    report.removed = plan.remove.clone();
    for result in settle_retirements(graph, operations, controls, cancel, commands).await {
        retirement_failed |= result.is_err();
        record_committed(&mut report, FailurePhase::Removal, result)?;
    }
    if retirement_failed {
        report.summary = OperationSummary::CompletedWithFailures;
        return Ok(report);
    }
    for index in graph.order.clone() {
        if !operations.active.contains_key(&index) {
            if let Err(error) = operations.attach_control(graph, index) {
                let failed = failure(error, FailurePhase::Binding);
                update(graph, |state| {
                    let node = state
                        .components
                        .get_mut(graph.nodes[index].descriptor.id())
                        .expect("committed node");
                    node.failure = Some(failed.clone());
                    node.health = ComponentHealth::Unavailable;
                });
                report.failures.push(failed);
            }
        }
    }
    let connections = operations.refresh_connections(graph);
    record_committed(&mut report, FailurePhase::Binding, connections)?;
    // The desired topology is now published and observable, so the caller must
    // receive this report: from here on only controller cancellation aborts, and
    // every other failure is recorded against the committed revision.
    let resources = realize_resources(
        graph,
        operations,
        controls,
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
            controls,
            cancel,
            &plan,
            &retained_creations,
            &mut report,
            commands,
            defer_creation,
        )
        .await;
        realized = record_committed(&mut report, FailurePhase::Creation, components)?.is_some();
    }
    verify_recovery(graph, &plan, &mut report);
    let affected: BTreeSet<_> = plan
        .pause
        .iter()
        .chain(&plan.create)
        .chain(&plan.replace)
        .chain(&plan.restart)
        .chain(&activate_blocked)
        .filter_map(|id| graph.ids.get(id).copied())
        .collect();
    let settled = settle(graph, operations, controls, cancel, &affected, commands).await;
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
        .filter_map(|id| graph.ids.get(id).copied())
        .collect();
    if !start.is_empty() && realized {
        let continuing: BTreeSet<_> = plan
            .first_input_starts
            .iter()
            .filter_map(|id| graph.ids.get(id).copied())
            .collect();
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
            defer_startup(graph, operations, later, &continuing);
        }
        if settled && !start.is_empty() {
            let (reply, receiver) = oneshot::channel();
            operations.begin_selected_start(graph, start, Some(reply), continuing, None);
            let startup = drive_reconciliation(
                graph,
                operations,
                controls,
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
            defer_startup(graph, operations, start, &continuing);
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

/// What the object `plan` replaces for `id` does with the state it owns
/// ([`crate::graph::engine::replaced_state`]).
fn replaced_state(
    graph: &Graph,
    plan: &ReconciliationPreview,
    id: &ComponentId,
) -> crate::graph::StateIntent {
    let update = plan.updates.get(id);
    match update.and_then(|update| graph.factories.get(&update.proposed.implementation)) {
        Some(factory) => crate::graph::engine::replaced_state(
            update.map(|update| &update.plan),
            factory.as_ref(),
        ),
        None => crate::graph::StateIntent::Preserve,
    }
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

/// Records every recovery requirement that this reconciliation touched and that
/// the committed topology no longer satisfies.
pub(super) fn verify_recovery(
    graph: &Graph,
    plan: &ReconciliationPreview,
    report: &mut ReconciliationReport,
) {
    for requirement in &graph.snapshot.recovery_requirements {
        let participants =
            recovery::participants(&requirement.subscriber, graph.snapshot.data_connections());
        if participants.is_disjoint(&plan.pause)
            && participants.is_disjoint(&plan.create)
            && participants.is_disjoint(&plan.replace)
        {
            continue;
        }
        let verified = graph
            .recovery_report(requirement)
            .and_then(|assessment| assessment.validate().map_err(GraphError::Recovery));
        if let Err(error) = verified {
            report
                .failures
                .push(failure(error, FailurePhase::Validation));
        }
    }
}

/// Waits, within the cleanup deadline, for lifecycle groups that began while
/// this reconciliation was realizing components.
pub(super) async fn settle(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    selected: &BTreeSet<usize>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let deadline = tokio::time::sleep(graph.cleanup_timeout);
    tokio::pin!(deadline);
    let metadata_changes = graph.metadata_changes.clone();
    while operations.conflicts(selected, true) {
        operations.advance_drains(graph, controls)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        begin_handle_requests(graph, operations, controls, cancel).await?;
        if !operations.conflicts(selected, true) {
            break;
        }
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            _ = &mut deadline => return Err(GraphError::ReconciliationTimeout),
            completion = operations.drain_futures.next(), if !operations.drain_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_drain(graph, completion); }
            }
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

/// Queues the components that a reconciliation would have started, applying
/// the same eligibility as an immediate startup, so they start automatically
/// once the in-flight lifecycle group completes.
pub(super) fn defer_startup(
    graph: &Graph,
    operations: &mut Operations,
    start: BTreeSet<usize>,
    continuing: &BTreeSet<usize>,
) {
    let observed = graph.observed();
    for index in start {
        let id = graph.nodes[index].descriptor.id();
        let force = continuing.contains(&index);
        if (force
            || (graph.snapshot.lifecycle_policies[id].auto_start
                && !graph.deferred_activation.contains(id)))
            && observed.components[id].realization == RealizationState::Created
        {
            operations.pending_auto_start.insert(index, force.into());
        }
    }
}
