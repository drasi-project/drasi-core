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
    controls: &mut PipeGuard,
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
                    controls,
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
    Ok(())
}

// INVARIANT: declared component
#[allow(clippy::expect_used)]
pub(super) async fn realize_component(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    index: usize,
    operation: Operation,
    commands: &mut CommandReceiver,
) -> GraphResult<CreationOutcome> {
    let id = graph.nodes[index].descriptor.id().clone();
    let launched = if let Some(cause) = graph.components[index].damage() {
        Err(GraphError::Reported { cause })
    } else {
        let waiting = creation_dependencies(graph, index);
        if !waiting.is_empty() {
            return Ok(operations.defer_creation(graph, index, operation, waiting));
        }
        operations
            .attach_control(graph, index)
            .and_then(|_| operations.launch(graph, index, operation))
    };
    if let Err(error) = launched {
        super::super::publish_creating_if_pending(graph, &id);
        let failed = operations.fail_operation(graph, index, operation, error)?;
        update(graph, |state| {
            let node = state.components.get_mut(&id).expect("declared component");
            node.realization = RealizationState::CreationFailed;
            node.waiting_for.clear();
        });
        return Ok(CreationOutcome::CreationFailed(failed));
    }
    let mut peers = graph.peers.subscribe();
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
        operations.advance_drains(graph, controls)?;
        operations.advance_additions(graph)?;
        operations.advance_start(graph)?;
        operations.advance_stop(graph)?;
        begin_handle_requests(graph, operations, controls, cancel).await?;
        tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            completion = operations.drain_futures.next(), if !operations.drain_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_drain(graph, completion); }
            }
            completion = operations.control_futures.next(), if !operations.control_futures.is_empty() => {
                if let Some(completion) = completion { operations.complete_control(graph, completion); }
            }
            changed = peers.changed() => { changed.map_err(|_| GraphError::ControllerClosed)?; }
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
/// Clear the edge-incompatibility failure of every component whose current
/// edges are all compatible again (an endpoint changed or the edge was
/// removed). Its incompatible edges that are now compatible return to
/// Declared so the dependency-binding pass binds them.
pub(super) fn clear_resolved_incompatibilities(graph: &mut Graph) -> GraphResult<()> {
    let failed: Vec<ComponentId> = graph
        .observed()
        .components
        .iter()
        .filter(|(_, observed)| {
            observed
                .failure
                .as_ref()
                .is_some_and(super::super::is_edge_incompatibility)
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in failed {
        let mut compatible = true;
        let mut reopened = Vec::new();
        for edge in graph.edges.values() {
            if edge.definition.to.component != id {
                continue;
            }
            match super::super::check_edge_compatibility(graph, edge) {
                Ok(()) => {
                    if graph.observed().relationships[&edge.definition].binding
                        == BindingState::Failed
                    {
                        reopened.push(edge.definition.clone());
                    }
                }
                // Still incompatible, or an endpoint is busy: keep the
                // failure until a later reconciliation can compare them.
                Err(GraphError::Incompatible { .. } | GraphError::OperationInProgress) => {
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
                observed.binding = BindingState::Declared;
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
#[allow(clippy::too_many_arguments)]
pub(super) async fn realize(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    plan: &ReconciliationPreview,
    retained_creations: &BTreeSet<ComponentId>,
    report: &mut ReconciliationReport,
    commands: &mut CommandReceiver,
    defer_creation: bool,
) -> GraphResult<()> {
    // Create and Connect (7.7), in data-dependency order: each component
    // after its producers, and each subscriber's planned input connections as
    // soon as it and its producers exist, upstream connections first.
    let position: BTreeMap<usize, usize> = graph
        .order
        .iter()
        .enumerate()
        .map(|(position, index)| (*index, position))
        .collect();
    let mut inputs: BTreeMap<usize, Vec<(usize, EdgeSnapshot)>> = BTreeMap::new();
    for (index, edge) in &graph.edges {
        if plan.rebind.contains(&edge.definition) {
            inputs
                .entry(graph.ids[&edge.definition.to.component])
                .or_default()
                .push((*index, edge.clone()));
        }
    }
    for edges in inputs.values_mut() {
        edges.sort_by_key(|(index, edge)| {
            (
                position[&graph.ids[&edge.definition.from.component]],
                *index,
            )
        });
    }
    let mut deferred = BTreeSet::new();
    for subscriber in graph.order.clone() {
        let id = graph.nodes[subscriber].descriptor.id().clone();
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
                .chain(
                    graph
                        .snapshot
                        .subscriptions
                        .iter()
                        .map(|(from, to)| (from, to)),
                )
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
                let operation = if plan.update.contains(&id) {
                    Operation::Reconfigure
                } else {
                    Operation::Create
                };
                let outcome = realize_component(
                    graph, operations, controls, cancel, subscriber, operation, commands,
                )
                .await?;
                report.creation.insert(id, outcome);
            }
        }
        for (index, edge) in inputs.remove(&subscriber).unwrap_or_default() {
            if edge
                .resources
                .keys()
                .any(|id| !graph.resource_handles.contains_key(id))
            {
                continue;
            }
            let from = graph.ids[&edge.definition.from.component];
            let to = graph.ids[&edge.definition.to.component];
            if [&edge.definition.from.component, &edge.definition.to.component]
                .into_iter()
                .any(|id| deferred.contains(id) || defer_creation && plan.create.contains(id))
            {
                continue;
            }
            // Neither end failed to build, and the producer's own inputs
            // bound: a subscriber of a producer whose inputs failed to bind
            // is not connected.
            if [from, to].iter().any(|index| {
                graph.observed().components[graph.nodes[*index].descriptor.id()]
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.phase == FailurePhase::Creation)
            }) || graph.observed().components[&edge.definition.from.component]
                .failure
                .as_ref()
                .is_some_and(|failure| failure.phase == FailurePhase::Binding)
            {
                continue;
            }
            if [from, to].iter().any(|index| {
                retained_creations.contains(graph.nodes[*index].descriptor.id())
                    && operations
                        .active
                        .get(index)
                        .is_some_and(|active| active.operation == Operation::Create)
            }) {
                // The existing dependency-binding pass owns this declared edge.
                continue;
            }
            if matches!(
                graph.components[from].take()?.component,
                NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
            ) || matches!(
                graph.components[to].take()?.component,
                NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
            ) {
                continue;
            }
            if let Err(error) = super::super::check_edge_compatibility(graph, &edge) {
                if !matches!(error, GraphError::Incompatible { .. }) {
                    return Err(error);
                }
                let failed = failure(error, FailurePhase::Binding);
                super::super::record_incompatible_edge(graph, &edge.definition, &failed);
                report.failures.push(failed);
                continue;
            }
            update(graph, |state| {
                state
                    .relationships
                    .get_mut(&edge.definition)
                    .expect("relationship")
                    .binding = BindingState::Binding
            });
            let constructed = construct_pipe(graph, index, &edge)?;
            let result = drive_reconciliation(
                graph,
                operations,
                controls,
                cancel,
                commands,
                graph.cleanup_timeout,
                constructed,
            )
            .await
            .and_then(|provided| install_pipe(graph, controls, index, &edge, provided));
            match result {
                Ok(()) => update(graph, |state| {
                    let observed = state
                        .relationships
                        .get_mut(&edge.definition)
                        .expect("relationship");
                    observed.binding = BindingState::Bound;
                    observed.availability = DataAvailability::Idle;
                    observed.failure = None;
                }),
                Err(error) => {
                    if let Some(control) = controls.0.get(&index) {
                        control.cancel();
                    }
                    let failure = failure(error, FailurePhase::Binding);
                    update(graph, |state| {
                        let observed = state
                            .relationships
                            .get_mut(&edge.definition)
                            .expect("relationship");
                        observed.binding = BindingState::Failed;
                        observed.availability = DataAvailability::Unavailable;
                        observed.failure = Some(failure.clone());
                    });
                    report.failures.push(failure);
                }
            }
        }
    }
    clear_resolved_incompatibilities(graph)?;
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
            ) || super::super::is_edge_incompatibility(error)
        }) {
            continue;
        }
        if operations.active.contains_key(&index) {
            continue;
        }
        let lease = graph.components[index].take()?;
        if lease.initialized
            && !lease.disposed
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
