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

//! Committing the desired topology to the running graph.

use super::*;

pub(super) fn commit_desired(
    graph: &mut Graph,
    operations: &mut Operations,
    plan: &ReconciliationPreview,
    prepared: &mut Prepared,
) -> GraphResult<Vec<ComponentFailure>> {
    #[cfg(feature = "test-support")]
    let recorded = crate::test_support::reconciliation::recorded(&graph.execution_scope)
        .then(|| graph.snapshot.select(GraphSelection::All))
        .transpose()?;
    let next_generation = graph
        .next_generation
        .checked_add(
            u64::try_from(prepared.components.len() + plan.replace.len() + plan.beside.len())
                .map_err(|_| GraphError::internal("too many component generations"))?,
        )
        .ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
    let next_binding = graph
        .next_binding_generation
        .checked_add(
            u64::try_from(plan.rebind.len())
                .map_err(|_| GraphError::internal("too many binding generations"))?,
        )
        .ok_or_else(|| GraphError::internal("binding generation exhausted"))?;
    let next_resource = graph
        .next_resource_generation
        .checked_add(
            u64::try_from(plan.resources.len())
                .map_err(|_| GraphError::internal("too many resource generations"))?,
        )
        .ok_or_else(|| GraphError::internal("resource generation exhausted"))?;
    #[cfg(feature = "test-support")]
    let unbound: Vec<_> = graph
        .snapshot
        .edges
        .iter()
        .map(|edge| &edge.definition)
        .filter(|edge| plan.rebind.contains(edge) || plan.unbind.contains(edge))
        .cloned()
        .collect();
    let mut required = BTreeSet::new();
    // An object that works gets its settings while it works (UF4).
    required.extend(
        plan.update
            .iter()
            .filter(|id| !(graph.data_flow.has(id) && operations.works(graph, id)))
            .filter_map(|id| graph.ids.get(id).copied()),
    );
    for id in plan.remove.iter().chain(&plan.replace) {
        let &index = graph.ids.get(id).ok_or(GraphError::StaleGeneration)?;
        // An object is dropped only after its `dispose`.
        if graph.components[index].staged.is_taken() {
            return Err(GraphError::OperationInProgress);
        }
        required.insert(index);
    }
    // The objects that go on have the resources of the settings before this change.
    let go_on_with: BTreeMap<_, _> = plan
        .beside
        .iter()
        .map(|id| (id.clone(), resources_of(graph, id)))
        .collect();
    // The declarations of the components whose object is gone.
    let mut declarations = BTreeMap::new();
    for node in &plan.desired.components {
        let id = node.descriptor.id();
        if plan.replace.contains(id) {
            declarations.insert(id.clone(), declaration(node, &prepared.component_types)?);
        }
    }
    let mut leases = BTreeMap::new();
    for index in required.iter().copied() {
        leases.insert(index, graph.components[index].take()?);
    }
    let mut future_ids = graph.ids.clone();
    for id in &plan.remove {
        future_ids.remove(id);
    }
    let mut next_index = graph.components.len();
    for node in &prepared.nodes {
        let id = node.descriptor.id();
        if !future_ids.contains_key(id) {
            if !prepared.components.contains_key(id) {
                return Err(GraphError::internal(
                    "new component has no prepared instance",
                ));
            }
            future_ids.insert(id.clone(), next_index);
            next_index = next_index
                .checked_add(1)
                .ok_or_else(|| GraphError::internal("component index exhausted"))?;
        }
    }
    let order = prepared
        .order
        .iter()
        .map(|index| {
            prepared
                .nodes
                .get(*index)
                .and_then(|node| future_ids.get(node.descriptor.id()))
                .copied()
                .ok_or_else(|| {
                    GraphError::internal("prepared ordering references a missing component")
                })
        })
        .collect::<GraphResult<Vec<_>>>()?;
    let mut generations = (graph.next_generation..next_generation).map(ComponentGeneration);
    let mut next_object = || {
        let next = generations.next();
        next.ok_or_else(|| GraphError::internal("construction generation exhausted"))
    };
    let mut replaced_objects = BTreeMap::new();
    for id in plan.replace.iter().chain(&plan.beside) {
        replaced_objects.insert(id.clone(), next_object()?);
    }
    let mut additions = BTreeMap::new();
    for (id, component) in std::mem::take(&mut prepared.components) {
        let slot = InstanceSlot::declared(
            id.clone(),
            component,
            next_object()?,
            graph.metadata_changes.clone(),
        );
        let mut lease = slot.take()?;
        lease.pending_update = plan.updates.get(&id).cloned();
        additions.insert(id, (slot, lease));
    }
    let binding_generations: BTreeMap<_, _> = plan
        .rebind
        .iter()
        .cloned()
        .zip(graph.next_binding_generation..next_binding)
        .collect();
    let resource_generations: BTreeMap<_, _> = plan
        .resources
        .iter()
        .cloned()
        .zip(graph.next_resource_generation..next_resource)
        .collect();
    // Every fallible ownership/counter check precedes the first mutation.
    let mut retired_instances = Vec::new();
    let mut retired_indices = Vec::new();
    for id in &plan.remove {
        // INVARIANT: removed component; prepared removal lease; observed component
        #[allow(clippy::expect_used)]
        let index = graph.ids.remove(id).expect("removed component");
        retired_indices.push(index);
        // INVARIANT: removed component; prepared removal lease; observed component
        #[allow(clippy::expect_used)]
        let lease = leases.get_mut(&index).expect("prepared removal lease");
        if let Some(instance) = lease.value.take() {
            if lease.slot.leaves_data(&instance) {
                graph.left_data.lock_recover().insert(id.clone());
            }
            retired_instances.push((
                lease.slot.clone(),
                graph.observed().components[id].operation,
                instance,
            ));
        }
        operations.paused.remove(&index);
        operations.exhausted.remove(&index);
    }
    for node in &prepared.nodes {
        let id = node.descriptor.id().clone();
        if let Some((slot, new)) = additions.remove(&id) {
            drop(new);
            if graph.left_data.lock_recover().remove(&id) {
                slot.has_data_from_before();
            }
            let index = graph.components.len();
            graph.ids.insert(id.clone(), index);
            graph.components.push(slot);
            graph.nodes.push(node.clone());
        } else if let Some(&index) = graph.ids.get(&id) {
            graph.nodes[index] = node.clone();
            if let (Some(declared), Some(lease)) =
                (declarations.remove(&id), leases.get_mut(&index))
            {
                // Its object is disposed, and the next one is built in the same slot.
                retired_indices.push(index);
                let kept = lease.kept;
                let gone = std::mem::replace(
                    &mut **lease,
                    Instance {
                        kept,
                        pending_update: plan.updates.get(&id).cloned(),
                        ..Instance::new(declared)
                    },
                );
                destroys(&id, gone);
                lease.publish_built();
                if let Some(generation) = replaced_objects.get(&id) {
                    lease.slot.has_another_object(*generation);
                }
            } else if let (Some(update), Some(lease)) =
                (plan.updates.get(&id), leases.get_mut(&index))
            {
                lease.pending_update = Some(update.clone());
            }
        }
    }
    graph.order = order;
    graph.next_generation = next_generation;
    graph.next_binding_generation = next_binding;
    graph.next_resource_generation = next_resource;
    let retired_resources = std::mem::replace(
        &mut graph.resource_handles,
        std::mem::take(&mut prepared.resources),
    );
    let (retired_constructors, retained_constructors): (BTreeMap<_, _>, BTreeMap<_, _>) =
        std::mem::take(&mut graph.resource_constructors)
            .into_iter()
            .partition(|(id, _)| plan.remove_resources.contains(id) || plan.resources.contains(id));
    graph.resource_constructors = retained_constructors;
    graph.snapshot.resource_dependencies = plan.desired.resource_dependencies.clone();
    let retired_types = std::mem::replace(
        &mut graph.component_types,
        std::mem::take(&mut prepared.component_types),
    );
    graph.snapshot.revision = plan.desired.revision;
    graph.snapshot.nodes = prepared.nodes.clone().into();
    graph.snapshot.edges = prepared.edges.clone().into();
    graph.snapshot.unbound_relationships = plan.desired.boundary_relationships.clone().into();
    graph.snapshot.component_resources = plan
        .desired
        .component_resources
        .iter()
        .filter(|(id, _)| graph.ids.contains_key(*id))
        .map(|(id, resources)| (id.clone(), resources.clone()))
        .collect();
    graph.snapshot.log = plan.desired.log.clone();
    graph.snapshot.awaiting = plan
        .desired
        .awaiting
        .iter()
        .filter(|(id, parts)| graph.ids.contains_key(*id) && !parts.is_empty())
        .map(|(id, parts)| (id.clone(), parts.clone()))
        .collect();
    graph.snapshot.beginnings = plan.desired.beginnings.clone();
    graph.snapshot.component_plugins = plan
        .desired
        .component_plugins
        .iter()
        .filter(|(id, _)| graph.ids.contains_key(*id) && !plan.replace.contains(*id))
        .map(|(id, plugin)| (id.clone(), plugin.clone()))
        .collect();
    graph.snapshot.resources = plan
        .desired
        .resources
        .iter()
        .map(|spec| (spec.id.clone(), spec.clone()))
        .collect();
    graph.snapshot.resource_configurations = plan
        .desired
        .resource_configurations
        .iter()
        .filter(|(id, _)| {
            graph.snapshot.resources.contains_key(*id)
                && (!plan.resources.contains(*id)
                    || plan
                        .changes
                        .iter()
                        .any(|change| matches!(change, DesiredMutation::SetTopology(_))))
        })
        .map(|(id, configuration)| (id.clone(), configuration.clone()))
        .collect();
    graph.snapshot.lifecycle_policies = plan
        .desired
        .components
        .iter()
        .map(|node| (node.descriptor.id().clone(), node.lifecycle.clone()))
        .collect();
    graph.snapshot.specifications.clear();
    graph.snapshot.external_bindings.clear();
    for node in &plan.desired.components {
        match &node.construction {
            ComponentConstruction::Factory(spec) => {
                graph
                    .snapshot
                    .specifications
                    .insert(node.descriptor.id().clone(), spec.clone());
            }
            ComponentConstruction::External { binding } => {
                graph
                    .snapshot
                    .external_bindings
                    .insert(node.descriptor.id().clone(), binding.clone());
            }
        }
    }
    for index in retired_indices {
        operations.forget(index);
        operations.forget_switch(graph, index);
    }
    drop(leases);
    for id in &plan.update {
        if let Some((&index, update)) = graph.ids.get(id).zip(plan.updates.get(id)) {
            graph.components[index].owes(update);
        }
    }
    for id in &plan.beside {
        let (Some(&index), Some(update), Some(generation)) = (
            graph.ids.get(id),
            plan.updates.get(id),
            replaced_objects.get(id),
        ) else {
            continue;
        };
        if let Some(resources) = go_on_with.get(id) {
            graph.components[index].goes_on_with(resources.clone());
        }
        operations.switch_to(graph, index, update.clone(), *generation);
    }
    let released = operations.the_change_commits(graph);
    // Who reads the new definition sees with it that these objects are due.
    graph.new_objects = operations.new_objects(graph);
    follow_graph(graph);
    for id in plan.stay() {
        // What it was to get with the change is no more.
        graph.data_flow.has_switched(id);
    }
    graph.publish_desired();
    // A retry the graph made by itself is timed, so that a failure long
    // after it starts the count again; a retry that was asked for is not.
    for (id, retries) in &plan.retried {
        graph.retry_requests.lock_recover().remove(id);
        if *retries == 0 {
            graph.retry_times.remove(id);
        } else {
            graph.retry_times.insert(id.clone(), Utc::now());
        }
    }
    for id in &plan.remove {
        graph.retry_requests.lock_recover().remove(id);
        graph.retry_times.remove(id);
    }
    // What does not fit is recorded at its reader, when that is built (T2).
    let fits: BTreeSet<_> = graph
        .snapshot
        .edges
        .iter()
        .filter(|edge| matches!(check_connection(graph, edge), Ok(true)))
        .map(|edge| edge.definition.clone())
        .collect();
    update(graph, |state| {
        state.revision = plan.desired.revision;
        for id in &plan.remove {
            state.components.remove(id);
        }
        for id in &plan.replace {
            // The node is built anew from Disposing (`spec/component_state.qnt`).
            if let Some(component) = state.components.get_mut(id) {
                component.generation = graph.components[graph.ids[id]].generation();
                component.realization = RealizationState::Pending;
                component.lifecycle = ComponentLifecycle::Stopped;
                component.health = ComponentHealth::Unknown;
                component.failure = None;
                component.waiting_for.clear();
                component.deferred = false;
                component.exhausted = false;
                component.started = false;
                component.skipped_inputs = 0;
                component.retries = 0;
                component.transition_time = Utc::now();
            }
        }
        // The change of these is applied, and they are built (`release` in
        // `spec/unit_change.qnt`).
        for id in &released {
            if let Some(component) = state.components.get_mut(id) {
                component.deferred = false;
                component.waiting_for.clear();
                component.transition_time = Utc::now();
            }
        }
        for id in &plan.create {
            let its_change = graph.waits_for_its_change(id);
            state.components.insert(
                id.clone(),
                ObservedComponent {
                    generation: graph.components[graph.ids[id]].generation(),
                    operation: OperationEpoch(0),
                    read_epoch: OperationEpoch(0),
                    revision: state.revision,
                    realization: RealizationState::Pending,
                    lifecycle: ComponentLifecycle::Stopped,
                    health: ComponentHealth::Unknown,
                    failure: None,
                    waiting_for: its_change
                        .map(|revision| DependencyWait::ItsChange { revision })
                        .into_iter()
                        .collect(),
                    deferred: its_change.is_some(),
                    exhausted: false,
                    started: false,
                    to_run: starts_automatically(&graph.snapshot, id),
                    skipped_inputs: 0,
                    retries: 0,
                    transition_time: Utc::now(),
                },
            );
        }
        for id in state.components.keys().cloned().collect::<Vec<_>>() {
            // INVARIANT: removed component; prepared removal lease; observed component
            #[allow(clippy::expect_used)]
            let component = state.components.get_mut(&id).expect("observed component");
            component.revision = state.revision;
        }
        // A retry that starts the same object again keeps its record: the
        // count of the graph's own retries is written here.
        for (id, retries) in &plan.retried {
            if let Some(component) = state.components.get_mut(id) {
                component.retries = *retries;
            }
        }
        for id in &plan.restart {
            if let Some(component) = state.components.get_mut(id) {
                component.exhausted = false;
            }
        }
        let retained: BTreeSet<_> = plan
            .desired
            .relationships
            .iter()
            .chain(&plan.desired.boundary_relationships)
            .map(|relationship| &relationship.definition)
            .collect();
        let removed: Vec<_> = state
            .relationships
            .keys()
            .filter(|edge| !retained.contains(edge))
            .cloned()
            .collect();
        for edge in removed {
            state.relationships.remove(&edge);
        }
        for edge in plan.rebind.iter().chain(
            plan.desired
                .boundary_relationships
                .iter()
                .map(|edge| &edge.definition),
        ) {
            let generation = binding_generations.get(edge).copied().unwrap_or(0);
            state.relationships.insert(
                edge.clone(),
                ObservedRelationship {
                    binding: if fits.contains(edge) {
                        BindingState::Bound
                    } else {
                        BindingState::Declared
                    },
                    availability: if fits.contains(edge) {
                        DataAvailability::Idle
                    } else {
                        DataAvailability::Unavailable
                    },
                    generation,
                    revision: state.revision,
                    failure: None,
                    transition_time: Utc::now(),
                },
            );
        }
        for id in &plan.remove_resources {
            state.resources.remove(id);
        }
        for id in &plan.resources {
            let generation = resource_generations[id];
            state.resources.insert(
                id.clone(),
                ObservedResource {
                    realization: if graph.resource_handles.contains_key(id) {
                        ResourceRealization::Created
                    } else {
                        ResourceRealization::Pending
                    },
                    generation,
                    revision: state.revision,
                    transition_time: Utc::now(),
                    failure: None,
                },
            );
        }
    });
    for id in &plan.restart {
        if let Some(index) = graph.ids.get(id) {
            operations.exhausted.remove(index);
        }
    }
    let mut failures = Vec::new();
    let identity = crate::graph::engine::execution::GraphIdentity {
        graph: graph.snapshot.id.clone(),
        run_epoch: graph.observed().run_epoch,
        phase: FailurePhase::Removal,
    };
    operations.retiring.extend(required);
    let retirement_targets: BTreeMap<_, _> = operations
        .retiring
        .iter()
        .filter_map(|index| {
            let slot = &graph.components[*index];
            graph
                .ids
                .get(&slot.id)
                .filter(|current| *current == index)?;
            Some((slot.id.clone(), slot.clone()))
        })
        .collect();
    let (abort, _registration) = AbortHandle::new_pair();
    let joined = graph
        .tasks
        .retirements
        .spawn(identity.clone(), abort, async move {
            identity
                .run(async {
                    let mut errors = Vec::new();
                    for (slot, epoch, instance) in retired_instances {
                        let target = retirement_targets.get(&slot.id);
                        let component = crate::graph::engine::execution::Identity {
                            slot,
                            place: Place::Active,
                            epoch,
                            phase: FailurePhase::Removal,
                            action: "destroy retired component",
                        };
                        if let Err(error) = component.call(|| {
                            drop(instance);
                            Ok(())
                        }) {
                            let cause = Arc::new(error);
                            if let Some(target) = target {
                                target.quarantine(GraphError::Reported {
                                    cause: cause.clone(),
                                });
                            }
                            errors.push(GraphError::Reported { cause });
                        }
                    }
                    macro_rules! retire {
                        ($values:expr) => {
                            for value in $values {
                                if let Err(error) = identity.call(|| {
                                    drop(value);
                                    Ok(())
                                }) {
                                    let cause = Arc::new(error);
                                    for target in retirement_targets.values() {
                                        target.quarantine(GraphError::Reported {
                                            cause: cause.clone(),
                                        });
                                    }
                                    errors.push(GraphError::Reported { cause });
                                }
                            }
                        };
                    }
                    retire!(retired_resources);
                    retire!(retired_types);
                    retire!(retired_constructors);
                    if errors.is_empty() {
                        Ok(())
                    } else {
                        Err(GraphError::Cleanup {
                            primary: None,
                            errors,
                        })
                    }
                })
                .await
        });
    match joined {
        Ok(joined) => operations.retirements.push(
            async move {
                RetirementCompletion {
                    slot: None,
                    result: joined.await.and_then(|result| result),
                }
            }
            .boxed(),
        ),
        Err(error) => {
            operations.retiring.clear();
            failures.push(failure(error, FailurePhase::Removal));
        }
    }
    #[cfg(feature = "test-support")]
    if let Some(old) = recorded {
        use crate::test_support::reconciliation::{note, CommittedPlan, Step};
        let mut committed = CommittedPlan {
            revision: plan.desired.revision.0,
            create: plan.create.clone(),
            replace: plan.replace.clone(),
            beside: plan.beside.clone(),
            update: plan.update.clone(),
            remove: plan.remove.clone(),
            erase: plan.delete_owned_resources.clone(),
            restart: plan.restart.clone(),
            rebind: plan.rebind.clone(),
            unbind: plan.unbind.clone(),
            resources: plan.resources.clone(),
            remove_resources: plan.remove_resources.clone(),
            ..CommittedPlan::default()
        };
        committed.compare(&old, &plan.desired);
        for edge in unbound {
            note(&graph.execution_scope, || Step::Unbound(edge));
        }
        note(&graph.execution_scope, || {
            Step::Committed(Box::new(committed))
        });
        for edge in plan.rebind.intersection(&fits).cloned() {
            note(&graph.execution_scope, || Step::Bound(edge));
        }
    }
    Ok(failures)
}
