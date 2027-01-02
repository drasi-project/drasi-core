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

//! Realizing committed resources and components.

use super::*;

// INVARIANT: declared resource
#[allow(clippy::expect_used)]
pub(super) async fn realize_resources(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    prepared: &mut Prepared,
    report: &mut ReconciliationReport,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let mut constructors = std::mem::take(&mut prepared.resource_constructors);
    let order = crate::graph::engine::resources::construction_order(
        graph.snapshot.resources.values(),
        &graph.snapshot.resource_dependencies,
    )?;
    for id in order {
        let Some(constructor) = constructors.remove(&id) else {
            continue;
        };
        graph
            .resource_constructors
            .insert(id.clone(), constructor.clone());
        let specification = graph.snapshot.resources[&id].clone();
        if graph
            .snapshot
            .resource_dependencies
            .get(&id)
            .into_iter()
            .flat_map(|dependencies| dependencies.keys())
            .any(|dependency| !graph.resource_handles.contains_key(dependency))
        {
            continue;
        }
        let dependencies: GraphResult<BTreeMap<_, _>> = graph
            .snapshot
            .resource_dependencies
            .get(&id)
            .into_iter()
            .flat_map(|required| required.iter())
            .map(|(dependency, role)| {
                graph
                    .resource_handles
                    .get(dependency)
                    .filter(|handle| handle.purpose() == *role)
                    .cloned()
                    .map(|handle| (dependency.clone(), handle))
                    .ok_or_else(|| GraphError::ResourceCreation {
                        resource: id.clone(),
                        source: anyhow::anyhow!("required resource {dependency} is unavailable"),
                    })
            })
            .collect();
        let result = match dependencies {
            Err(error) => Err(error),
            Ok(dependencies) => {
                let job = crate::graph::engine::resource_tasks::construct(
                    graph,
                    &id,
                    constructor,
                    dependencies,
                    specification.purpose,
                )?;
                let result = drive_reconciliation(
                    graph,
                    operations,
                    cancel,
                    commands,
                    std::time::Duration::from_secs(30),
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
        let failed = match result {
            Ok(()) => None,
            Err(GraphError::Cancelled) => return Err(GraphError::Cancelled),
            Err(error) => {
                let failure = failure(error, FailurePhase::Creation);
                report.failures.push(failure.clone());
                Some(failure)
            }
        };
        update(graph, |state| {
            let resource = state.resources.get_mut(&id).expect("declared resource");
            resource.realization = if graph.pending_resource_cleanup.contains_key(&id) {
                ResourceRealization::CleanupRequired
            } else if failed.is_some() {
                ResourceRealization::Pending
            } else {
                ResourceRealization::Created
            };
            resource.failure = failed;
            resource.transition_time = Utc::now();
        });
    }
    // The first builds of a logged graph need its log, and its opening has a limit of its own.
    if let Some(opens) = log_opens(graph) {
        let opens = async {
            opens.await;
            Ok(())
        };
        let limit = std::time::Duration::MAX;
        drive_reconciliation(graph, operations, cancel, commands, limit, opens).await?;
        log_goes_on(graph, operations, cancel).await?;
    }
    Ok(())
}

/// Waits until nothing is under way for the component.
async fn operation_ends(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    let metadata_changes = graph.metadata_changes.clone();
    while operations.active.contains_key(&index)
        || operations.stop_after_abort.contains(&index)
        || operations
            .stopping
            .iter()
            .any(|group| group.pending.contains(&index))
        || operations
            .draining
            .iter()
            .any(|group| group.selected.contains(&index))
    {
        tokio::task::consume_budget().await;
        operations.advance_drains(graph)?;
        operations.advance_additions(graph)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        begin_handle_requests(graph, operations, cancel).await?;
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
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

/// Gives new settings to the object of a component that works (UF4), and says whether it
/// has them. When it has not, its work has ended: it has refused them, or the work ended
/// first.
async fn give_settings(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    update: &ComponentUpdateExecution,
    commands: &mut CommandReceiver,
) -> GraphResult<bool> {
    let implementation = &update.proposed.implementation;
    let component_type = graph.component_types.get(implementation).cloned();
    let component_type = component_type
        .ok_or_else(|| topology("the component type of an update is not registered"))?;
    let resources = graph.resource_handles.clone();
    let id = graph.nodes[index].descriptor.id();
    let link = graph.data_flow.link(id);
    let its_store = link.zip(super::super::build::configured(graph, index));
    let limit = graph.construction_timeout;
    let settings = async {
        let schema = &component_type.descriptor().configuration;
        let settings = schema.resolve_values(&update.proposed.configuration, &resources);
        let settings = settings.await.map_err(|error| error.source)?;
        if let Some((link, configured)) = &its_store {
            link.goes_on_with(configured)?;
            if let Some(store) = link.store() {
                crate::graph::component_type::tell_store(&store, configured, true).await?;
            }
        }
        anyhow::Ok(crate::graph::engine::specification::settings_value(
            &settings,
        ))
    };
    let settings = async { Ok(settings.await) };
    let settings =
        drive_reconciliation(graph, operations, cancel, commands, limit, settings).await?;
    let (reply, mut answered) = oneshot::channel();
    let request = NewSettings {
        update: update.clone(),
        settings,
        goes_on: operations.goes_on_after_a_refusal(&graph.nodes[index].descriptor.id().clone()),
        reply,
    };
    let active = operations.active.get_mut(&index);
    let active = active.filter(|active| active.settings.send(request).is_ok());
    if let Some(active) = active {
        active.given = Some(GivenSettings {
            update: update.operation_id.clone(),
            late: None,
        });
        let waited = async { Ok((&mut answered).await) };
        let waited = drive_reconciliation(graph, operations, cancel, commands, limit, waited).await;
        let given = operations.active.get_mut(&index).map(|it| &mut it.given);
        let answer = match (waited, given) {
            (Ok(answer), _) => answer,
            (Err(error), given) => {
                if let Some(Some(given)) = given {
                    given.late = Some(answered);
                }
                return Err(error);
            }
        };
        // The work can end without an answer.
        if let Ok(Some(refusal)) = answer {
            // The object goes on as it was.
            if operations.has_refused_in_place(graph, index, refusal) {
                return Ok(true);
            }
        }
    }
    let slot = graph.components[index].clone();
    if slot.has_taken(&update.operation_id) {
        #[cfg(feature = "test-support")]
        crate::test_support::reconciliation::note(&graph.execution_scope, || {
            crate::test_support::reconciliation::Step::Launched {
                component: slot.id.clone(),
                operation: crate::test_support::reconciliation::ComponentOperation::Reconfigure,
            }
        });
        return Ok(true);
    }
    // A refusal and an end of the work are on record when the work has completed.
    operation_ends(graph, operations, cancel, index, commands).await?;
    Ok(false)
}

/// Carries out an update in place. The state of the component decides now, because it can
/// have changed since the plan (`updateDue` and `needsNew` in `spec/unit_change.qnt`): one
/// that is Failed gets a new object that keeps the data, and any other gets the settings on
/// the object that it has, whether or not a part of it is absent.
async fn update_component(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    update: &ComponentUpdateExecution,
    commands: &mut CommandReceiver,
) -> GraphResult<CreationOutcome> {
    let id = graph.nodes[index].descriptor.id().clone();
    if graph.data_flow.has(&id) && operations.works(graph, &id) {
        // An earlier pass gave the object these settings, and they are not given twice.
        if operations.to_answer(graph, index) == Some(&update.operation_id) {
            return Ok(CreationOutcome::NotAttempted);
        }
        if give_settings(graph, operations, cancel, index, update, commands).await? {
            return Ok(CreationOutcome::Created);
        }
        if let Some(refused) = refusal(graph, index, update) {
            return Ok(refused);
        }
    }
    // The work can have failed first, also before this turn. The graph calls `stop` then, and
    // the component is Failed when that has returned.
    let member = BTreeSet::from([index]);
    settle_members(graph, operations, cancel, commands, &member).await?;
    let slot = graph.components[index].clone();
    let has_failed = graph.observed().components[&id].lifecycle == ComponentLifecycle::Failed;
    if has_failed || slot.damage().is_some() || slot.refusal().is_some() {
        let generation = ComponentGeneration(graph.next_generation);
        graph.next_generation = graph
            .next_generation
            .checked_add(1)
            .ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
        slot.goes_on_with(resources_of_settings(graph, &id, &update.current));
        // Its object has ended its work.
        operations.switch_to(graph, index, update.clone(), generation, false);
        return Ok(CreationOutcome::NotAttempted);
    }
    slot.take()?.pending_update = Some(update.clone());
    if let Err(error) = operations.launch(graph, index, Operation::Reconfigure) {
        let Some(error) = operations.refuses_in_place(graph, index, error) else {
            return Ok(CreationOutcome::NotAttempted);
        };
        let failed = operations.fail_operation(graph, index, Operation::Reconfigure, error)?;
        return Ok(CreationOutcome::CreationFailed(failed));
    }
    operation_ends(graph, operations, cancel, index, commands).await?;
    Ok(refusal(graph, index, update).unwrap_or(CreationOutcome::Created))
}

/// The outcome of this update when the object has refused it. A refusal of an earlier one is no
/// answer to it.
fn refusal(
    graph: &Graph,
    index: usize,
    update: &ComponentUpdateExecution,
) -> Option<CreationOutcome> {
    let slot = &graph.components[index];
    let refused = slot
        .refusal()
        .filter(|_| slot.has_refused(&update.operation_id));
    refused.map(CreationOutcome::CreationFailed)
}

// INVARIANT: declared component
#[allow(clippy::expect_used)]
pub(super) async fn realize_component(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    commands: &mut CommandReceiver,
) -> GraphResult<CreationOutcome> {
    let id = graph.nodes[index].descriptor.id().clone();
    let launched = if let Some(cause) = graph.components[index].damage() {
        Err(GraphError::Reported { cause })
    } else {
        let waiting = absent_for_build(graph, index);
        if !waiting.is_empty() {
            return Ok(operations.defer_creation(graph, index, Operation::Create, waiting));
        }
        operations.launch(graph, index, Operation::Create)
    };
    if let Err(error) = launched {
        super::super::publish_creating_if_pending(graph, &id);
        let failed = operations.fail_operation(graph, index, Operation::Create, error)?;
        update(graph, |state| {
            let node = state.components.get_mut(&id).expect("declared component");
            node.realization = RealizationState::CreationFailed;
            node.waiting_for.clear();
        });
        return Ok(CreationOutcome::CreationFailed(failed));
    }
    operation_ends(graph, operations, cancel, index, commands).await?;
    let observed = graph.observed();
    let node = &observed.components[&id];
    Ok(if let Some(failure) = &node.failure {
        CreationOutcome::CreationFailed(failure.clone())
    } else if node.realization == RealizationState::Created {
        CreationOutcome::Created
    } else if node.realization == RealizationState::Blocked || node.build_deferred() {
        CreationOutcome::Blocked {
            dependencies: node
                .waiting_for
                .iter()
                .filter_map(|wait| match wait {
                    DependencyWait::Component { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
            resources: node
                .waiting_for
                .iter()
                .filter_map(|wait| match wait {
                    DependencyWait::Resource { id } => Some(id.clone()),
                    _ => None,
                })
                .collect(),
        }
    } else {
        CreationOutcome::NotAttempted
    })
}

// INVARIANT: relationship; component
#[allow(clippy::expect_used)]
/// Clears the failure of each component with a refused connection when the data flow takes
/// all its connections again (a component at an end changed, or the connection went). Its
/// connections are Bound then.
pub(in crate::graph::engine::controller) fn clear_resolved_connections(
    graph: &mut Graph,
) -> GraphResult<()> {
    let failed: Vec<ComponentId> = graph
        .observed()
        .components
        .iter()
        .filter(|(_, observed)| {
            observed
                .failure
                .as_ref()
                .is_some_and(super::super::is_refused_connection)
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in failed {
        let mut compatible = true;
        let mut reopened = Vec::new();
        for edge in graph.snapshot.edges.iter() {
            if edge.definition.to.component != id {
                continue;
            }
            match super::super::check_connection(graph, edge) {
                // Its failure ends when the connection is made.
                Ok(false) => compatible = false,
                Ok(true) => {
                    if graph.observed().relationships[&edge.definition].binding
                        == BindingState::Failed
                    {
                        reopened.push(edge.definition.clone());
                    }
                }
                // Still refused, or an endpoint is busy: keep the
                // failure until a later reconciliation can compare them.
                Err(GraphError::ConnectionRefused { .. } | GraphError::OperationInProgress) => {
                    compatible = false
                }
                Err(error) => return Err(error),
            }
        }
        if !compatible {
            continue;
        }
        update(graph, |state| {
            for edge in &reopened {
                let observed = state.relationships.get_mut(edge).expect("relationship");
                observed.binding = BindingState::Bound;
                observed.availability = DataAvailability::Idle;
                observed.failure = None;
                observed.transition_time = Utc::now();
            }
            let observed = state.components.get_mut(&id).expect("component");
            observed.failure = None;
            observed.realization = RealizationState::Created;
            observed.transition_time = Utc::now();
        });
    }
    Ok(())
}

// INVARIANT: relationship; component
#[allow(clippy::expect_used)]
pub(super) async fn realize(
    graph: &mut Graph,
    operations: &mut Operations,
    cancel: &mut watch::Receiver<bool>,
    plan: &ReconciliationPreview,
    report: &mut ReconciliationReport,
    commands: &mut CommandReceiver,
    defer_creation: bool,
) -> GraphResult<()> {
    // Create (7.7), in data-dependency order: each component after its producers.
    let mut deferred = BTreeSet::new();
    for subscriber in graph.order.clone() {
        let id = graph.nodes[subscriber].descriptor.id().clone();
        if graph.waits_for_its_change(&id).is_some() {
            if plan.create.contains(&id) {
                let outcome = CreationOutcome::NotAttempted;
                report.creation.insert(id, outcome);
            }
            continue;
        }
        if plan.create.contains(&id) || plan.replace.contains(&id) || plan.update.contains(&id) {
            // A subscriber waits for a producer whose creation is deferred, so
            // that it is checked against the producer it reads.
            let producer_deferred = graph
                .snapshot
                .edges
                .iter()
                .map(|edge| {
                    (
                        &edge.definition.from.component,
                        &edge.definition.to.component,
                    )
                })
                .any(|(from, to)| to == &id && deferred.contains(from));
            if defer_creation
                && graph.components[subscriber].damage().is_none()
                && (plan.create.contains(&id) || plan.replace.contains(&id) && producer_deferred)
            {
                operations
                    .pending_creation
                    .insert(subscriber, Operation::Create);
                report
                    .creation
                    .insert(id.clone(), CreationOutcome::NotAttempted);
                deferred.insert(id);
            } else {
                let outcome = if plan.update.contains(&id) {
                    let update = plan.updates.get(&id);
                    let update =
                        update.ok_or_else(|| topology("component update has no accepted plan"))?;
                    let updated =
                        update_component(graph, operations, cancel, subscriber, update, commands)
                            .await;
                    // One that does not get there holds no other back (rule 19).
                    record_committed(report, FailurePhase::Creation, updated)?
                        .unwrap_or(CreationOutcome::NotAttempted)
                } else {
                    realize_component(graph, operations, cancel, subscriber, commands).await?
                };
                report.creation.insert(id, outcome);
            }
        }
    }
    for edge in graph.snapshot.edges.iter() {
        let to = &edge.definition.to.component;
        let observed = graph.observed();
        if !plan.rebind.contains(&edge.definition)
            || observed.relationships[&edge.definition].binding == BindingState::Bound
            || observed.components[to].realization != RealizationState::Created
            // It is made after the exchange.
            || graph.data_flow.waits_for_the_switch_of(&edge.definition).is_some()
            // It is made after the `stop` (`connects_after_a_stop`).
            || observed.components[to].clean_up_failed()
        {
            continue;
        }
        if let Err(error) = super::super::bind(graph, edge) {
            let failed = failure(error, FailurePhase::Binding);
            super::super::record_refused_connection(graph, &edge.definition, &failed);
            report.failures.push(failed);
        }
    }
    clear_resolved_connections(graph)?;
    let candidates: BTreeSet<_> = plan
        .pause
        .iter()
        .chain(&plan.create)
        .chain(&plan.replace)
        .chain(
            plan.rebind
                .iter()
                .flat_map(|edge| [&edge.from.component, &edge.to.component]),
        )
        .collect();
    for id in candidates {
        let Some(&index) = graph.ids.get(id) else {
            continue;
        };
        let observed = &graph.observed().components[id];
        if observed.failure.as_ref().is_some_and(|error| {
            matches!(
                error.phase,
                FailurePhase::Creation | FailurePhase::Validation
            ) || super::super::is_refused_connection(error)
        }) {
            continue;
        }
        if operations.active.contains_key(&index) {
            continue;
        }
        let lease = graph.components[index].take()?;
        if lease.initialized
            && !lease.disposal_started
            && !matches!(
                lease.component,
                NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
            )
            && binding_dependencies(graph, id).is_empty()
            && !awaits(graph, id)
        {
            update(graph, |state| {
                let component = state.components.get_mut(id).expect("component");
                component.realization = RealizationState::Created;
                component.waiting_for.clear();
            });
            if let Some(outcome) = report.creation.get_mut(id) {
                *outcome = CreationOutcome::Created;
            }
        }
    }
    // A built component at rest that waits for parts publishes what it
    // waits for now: a change can make it wait for another part (a
    // removed producer, `spec/graph_topology.qnt` T3) without touching
    // the component itself.
    let waiting: Vec<_> = graph.snapshot.awaiting.keys().cloned().collect();
    for id in waiting {
        let Some(&index) = graph.ids.get(&id) else {
            continue;
        };
        if operations.active.contains_key(&index) {
            continue;
        }
        let observed = &graph.observed().components[&id];
        let at_rest = observed.failure.is_none()
            && !observed.deferred
            && (observed.realization == RealizationState::Blocked
                || observed.realization == RealizationState::Created
                    && observed.lifecycle == ComponentLifecycle::Stopped);
        let now = binding_waits(graph, &id);
        if at_rest && observed.waiting_for != now {
            update(graph, |state| {
                let component = state.components.get_mut(&id).expect("component");
                component.waiting_for = now;
            });
        }
    }
    Ok(())
}
