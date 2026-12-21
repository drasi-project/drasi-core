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

/// The connections of the components a reconciliation removes or replaces,
/// unbound before those components are stopped and disposed (7.7). The
/// commit releases their pipe ends.
#[derive(Default)]
pub(in crate::graph::engine::controller) struct Unbound {
    edges: Vec<EdgeDefinition>,
    controls: Vec<Arc<dyn crate::graph::PipeControl>>,
    outputs: Vec<Outgoing>,
    inputs: Vec<Incoming>,
}

/// Unbinds the bound connections to and from the components `plan` removes
/// or replaces that it unbinds or binds again (a replaced subscriber's inputs
/// handed to its new object stay), before those components are stopped:
/// neither end sends or receives on them any more. Every lease is taken before the
/// first change, so an error changes nothing.
pub(super) fn unbind_retiring(
    graph: &mut Graph,
    controls: &mut PipeGuard,
    plan: &ReconciliationPreview,
) -> GraphResult<Unbound> {
    let retiring = |id: &ComponentId| plan.remove.contains(id) || plan.replace.contains(id);
    let edges: Vec<(usize, EdgeDefinition)> = graph
        .edges
        .iter()
        .filter(|(index, edge)| {
            controls.0.contains_key(index)
                && (plan.unbind.contains(&edge.definition)
                    || plan.rebind.contains(&edge.definition))
                && (retiring(&edge.definition.from.component)
                    || retiring(&edge.definition.to.component))
        })
        .map(|(index, edge)| (*index, edge.definition.clone()))
        .collect();
    let mut unbound = Unbound::default();
    if edges.is_empty() {
        return Ok(unbound);
    }
    let mut leases = BTreeMap::new();
    for (_, edge) in &edges {
        for endpoint in [&edge.from.component, &edge.to.component] {
            let index = *graph
                .ids
                .get(endpoint)
                .ok_or_else(|| GraphError::internal("edge endpoint is missing"))?;
            if let std::collections::btree_map::Entry::Vacant(entry) = leases.entry(index) {
                entry.insert(graph.components[index].take()?);
            }
        }
    }
    for (index, edge) in edges {
        let from = graph.ids[&edge.from.component];
        let to = graph.ids[&edge.to.component];
        if let Some(control) = controls.0.remove(&index) {
            unbound.controls.push(control);
        }
        graph.remove_edge_delivery(index, &edge.from.component);
        graph.forget_port_journal(index);
        for endpoint in [from, to] {
            if let Some(lease) = leases.get(&endpoint) {
                lease.bootstrap.remove_edge(index);
            }
        }
        if let Some(lease) = leases.get_mut(&from) {
            let (retired, kept) = std::mem::take(&mut lease.outputs)
                .into_iter()
                .partition(|output| output.edge == index);
            lease.outputs = kept;
            unbound.outputs.extend::<Vec<_>>(retired);
        }
        if let Some(lease) = leases.get_mut(&to) {
            let (retired, kept) = std::mem::take(&mut lease.inputs)
                .into_iter()
                .partition(|input| input.edge == index);
            lease.inputs = kept;
            unbound.inputs.extend::<Vec<_>>(retired);
        }
        #[cfg(feature = "test-support")]
        crate::test_support::reconciliation::note(&graph.execution_scope, || {
            crate::test_support::reconciliation::Step::Unbound(edge.clone())
        });
        unbound.edges.push(edge);
    }
    Ok(unbound)
}

/// Returns the connections [`unbind_retiring`] unbound to the declared
/// state when the reconciliation does not commit, so the dependency pass
/// binds again those whose endpoints remain usable.
pub(super) fn restore_unbound(graph: &Graph, unbound: Unbound) {
    for control in &unbound.controls {
        control.cancel();
    }
    if unbound.edges.is_empty() {
        return;
    }
    update(graph, |state| {
        for edge in &unbound.edges {
            if let Some(observed) = state.relationships.get_mut(edge) {
                observed.binding = BindingState::Declared;
                observed.availability = DataAvailability::Unavailable;
                observed.transition_time = Utc::now();
            }
        }
    });
}

pub(super) fn commit_desired(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    plan: &ReconciliationPreview,
    prepared: &mut Prepared,
) -> GraphResult<Vec<ComponentFailure>> {
    #[cfg(feature = "test-support")]
    let recorded = crate::test_support::reconciliation::recorded(&graph.execution_scope)
        .then(|| graph.snapshot.select(GraphSelection::All))
        .transpose()?;
    // What a verified drain retired, which this commit builds again.
    #[cfg(feature = "test-support")]
    let (drained, drained_resources): (BTreeSet<ComponentId>, BTreeSet<ResourceId>) = graph
        .retirement
        .as_ref()
        .filter(|state| state.retired())
        .map(|state| {
            (
                state.components.keys().cloned().collect(),
                state.resources.keys().cloned().collect(),
            )
        })
        .unwrap_or_default();
    let next_generation = graph
        .next_generation
        .checked_add(
            u64::try_from(prepared.components.len())
                .map_err(|_| GraphError::internal("too many component generations"))?,
        )
        .ok_or_else(|| GraphError::internal("construction generation exhausted"))?;
    let next_edge = graph
        .next_edge
        .checked_add(prepared.pipes.len())
        .ok_or_else(|| GraphError::internal("relationship generation exhausted"))?;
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
    let old_edges: Vec<_> = graph
        .edges
        .iter()
        .filter(|(_, edge)| {
            plan.rebind.contains(&edge.definition) || plan.unbind.contains(&edge.definition)
        })
        .map(|(index, _)| *index)
        .collect();
    #[cfg(feature = "test-support")]
    let unbound: Vec<_> = old_edges
        .iter()
        .filter(|index| controls.0.contains_key(index))
        .map(|index| graph.edges[index].definition.clone())
        .collect();
    let mut required = BTreeSet::new();
    for index in &old_edges {
        let edge = &graph.edges[index];
        for endpoint in [&edge.definition.from, &edge.definition.to] {
            required.insert(
                *graph
                    .ids
                    .get(&endpoint.component)
                    .ok_or_else(|| GraphError::internal("edge endpoint is missing"))?,
            );
        }
    }
    let mut retired_controls = Vec::new();
    required.extend(
        plan.update
            .iter()
            .filter_map(|id| graph.ids.get(id).copied()),
    );
    for id in plan.remove.iter().chain(prepared.components.keys()) {
        if let Some(&index) = graph.ids.get(id) {
            required.insert(index);
            if operations.peer_controls.contains_key(&index) {
                retired_controls.push((id.clone(), graph.components[index].generation));
            }
        } else if plan.remove.contains(id) {
            return Err(GraphError::StaleGeneration);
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
    let pairs = prepared
        .edges
        .iter()
        .map(|edge| {
            (
                edge.definition.from.component.clone(),
                edge.definition.to.component.clone(),
            )
        })
        .chain(plan.desired.control_connections.iter().cloned())
        .chain(plan.desired.subscriptions.iter().cloned())
        .collect();
    let rebound = plan
        .rebind
        .iter()
        .map(|edge| (edge.from.component.clone(), edge.to.component.clone()))
        .collect();
    let mut replacements = BTreeMap::new();
    for ((id, component), generation) in std::mem::take(&mut prepared.components)
        .into_iter()
        .zip(graph.next_generation..next_generation)
    {
        let slot = InstanceSlot::declared(
            id.clone(),
            component,
            ComponentGeneration(generation),
            graph.metadata_changes.clone(),
        );
        let mut lease = slot.take()?;
        lease.pending_update = plan.updates.get(&id).cloned();
        replacements.insert(id, (slot, lease));
    }
    let peers = graph.peers.clone();
    let peer_commit = peers.prepare_topology_commit(&retired_controls, pairs, &rebound)?;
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
    let Unbound {
        controls: mut cancelled_controls,
        outputs: mut retired_outputs,
        inputs: mut retired_inputs,
        ..
    } = std::mem::take(&mut prepared.unbound);
    let mut retired_instances = Vec::new();
    let mut retired_providers = Vec::new();
    let mut retired_handlers = Vec::new();
    // Removing an edge unsubscribes it: its durable read position is
    // retired and the history held for it released. A rebind, a replacement
    // or a removal of the subscriber with its data preserved keeps it.
    let mut unsubscribed = Vec::new();
    for index in old_edges {
        operations.invalidated_bindings.remove(&index);
        // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
        // component; prepared removal lease; prepared replacement lease; prepared retained update
        // lease; observed component
        #[allow(clippy::expect_used)]
        let edge = graph.edges.remove(&index).expect("edge");
        if let DesiredPipe::Qos(config) = &edge.pipe {
            let subscriber = &edge.definition.to.component;
            if plan.unbind.contains(&edge.definition)
                && (!plan.remove.contains(subscriber)
                    || plan.delete_owned_resources.contains(subscriber))
                && !plan.remove_resources.contains(&config.resource)
            {
                unsubscribed.push((config.resource.clone(), config.subscriber.clone()));
            }
        }
        graph.remove_edge_delivery(index, &edge.definition.from.component);
        graph.forget_port_journal(index);
        if let Some(control) = controls.0.remove(&index) {
            cancelled_controls.push(control);
        }
        if let Some(provider) = graph.providers.remove(&index) {
            retired_providers.push(provider);
        }
        let from = graph.ids[&edge.definition.from.component];
        let to = graph.ids[&edge.definition.to.component];
        for lease in [from, to] {
            // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
            // component; prepared removal lease; prepared replacement lease; prepared retained update
            // lease; observed component
            #[allow(clippy::expect_used)]
            leases
                .get(&lease)
                .expect("prepared edge lease")
                .bootstrap
                .remove_edge(index);
        }
        // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
        // component; prepared removal lease; prepared replacement lease; prepared retained update
        // lease; observed component
        #[allow(clippy::expect_used)]
        let outputs = &mut leases
            .get_mut(&from)
            .expect("prepared source lease")
            .outputs;
        for output in std::mem::take(outputs) {
            if output.edge == index {
                retired_outputs.push(output);
            } else {
                outputs.push(output);
            }
        }
        // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
        // component; prepared removal lease; prepared replacement lease; prepared retained update
        // lease; observed component
        #[allow(clippy::expect_used)]
        let inputs = &mut leases.get_mut(&to).expect("prepared receiver lease").inputs;
        for input in std::mem::take(inputs) {
            if input.edge == index {
                retired_inputs.push(input);
            } else {
                inputs.push(input);
            }
        }
    }
    for id in &plan.remove {
        // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
        // component; prepared removal lease; prepared replacement lease; prepared retained update
        // lease; observed component
        #[allow(clippy::expect_used)]
        let index = graph.ids.remove(id).expect("removed component");
        graph.deferred_activation.remove(id);
        graph.forget_subscriber(id);
        graph.reported_resources.remove(id);
        retired_handlers.push(index);
        // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
        // component; prepared removal lease; prepared replacement lease; prepared retained update
        // lease; observed component
        #[allow(clippy::expect_used)]
        let lease = leases.get_mut(&index).expect("prepared removal lease");
        if let Some(instance) = lease.value.take() {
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
        if let Some((slot, mut new)) = replacements.remove(&id) {
            if let Some(&index) = graph.ids.get(&id) {
                graph.reported_resources.remove(&id);
                retired_handlers.push(index);
                // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
                // component; prepared removal lease; prepared replacement lease; prepared retained update
                // lease; observed component
                #[allow(clippy::expect_used)]
                let old = leases.get_mut(&index).expect("prepared replacement lease");
                new.replacement = true;
                new.inputs = std::mem::take(&mut old.inputs);
                new.reaction_batch = old.reaction_batch.take();
                new.outputs = std::mem::take(&mut old.outputs);
                new.bootstrap = old.bootstrap.clone();
                // A component whose recovery domain a drain retired starts
                // its outputs again from its new, empty state; its
                // subscribers, in the same domain, are rebuilt with it.
                let retired = graph.component_retired(&id);
                new.rejoins_inputs = retired;
                new.sequences = std::mem::take(&mut old.sequences)
                    .into_iter()
                    .filter(|(port, _)| {
                        !retired
                            && node.output_streams.contains_key(port)
                            && graph.nodes[index].output_streams.get(port)
                                == node.output_streams.get(port)
                    })
                    .collect();
                if let Some(instance) = old.value.take() {
                    retired_instances.push((
                        old.slot.clone(),
                        graph.observed().components[&id].operation,
                        instance,
                    ));
                }
                drop(new);
                graph.components[index] = slot;
                operations.exhausted.remove(&index);
                operations.paused.remove(&index);
                graph.nodes[index] = node.clone();
            } else {
                drop(new);
                let index = graph.components.len();
                graph.ids.insert(id.clone(), index);
                graph.components.push(slot);
                graph.nodes.push(node.clone());
            }
        } else if let Some(&index) = graph.ids.get(&id) {
            graph.nodes[index] = node.clone();
            if let Some(update) = plan.updates.get(&id) {
                // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
                // component; prepared removal lease; prepared replacement lease; prepared retained update
                // lease; observed component
                #[allow(clippy::expect_used)]
                let lease = leases
                    .get_mut(&index)
                    .expect("prepared retained update lease");
                let mut update = update.clone();
                // A newer update replaces one the stopped component holds for
                // its next start, planned from the configuration its object
                // was built from (7.3).
                if let Some(held) = lease
                    .pending_update
                    .as_ref()
                    .filter(|held| lease.applied_update.as_ref() != Some(&held.operation_id))
                {
                    update.current = held.current.clone();
                }
                lease.pending_update = Some(update);
            }
        }
    }
    for edge in &prepared.edges {
        if let Some(provider) = prepared.pipes.remove(&edge.definition) {
            graph.edges.insert(graph.next_edge, edge.clone());
            graph.providers.insert(graph.next_edge, Arc::from(provider));
            graph.next_edge += 1;
        } else if let Some((_, existing)) = graph
            .edges
            .iter_mut()
            .find(|(_, old)| old.definition == edge.definition)
        {
            *existing = edge.clone();
        }
    }
    graph.order = order;
    if let Err(error) = graph.refresh_port_views() {
        log::error!("port views were not refreshed after reconciliation: {error}");
    }
    graph.next_generation = next_generation;
    graph.next_edge = next_edge;
    graph.next_binding_generation = next_binding;
    graph.next_resource_generation = next_resource;
    let retired_resources = std::mem::replace(
        &mut graph.resource_handles,
        std::mem::take(&mut prepared.resources),
    );
    let unsubscribed: Vec<_> = unsubscribed
        .into_iter()
        .filter_map(|(resource, subscriber)| {
            let channel = graph
                .resource_handles
                .get(&resource)?
                .get::<crate::graph::QosChannel>()
                .ok()?;
            Some((channel, subscriber))
        })
        .collect();
    let (retired_constructors, retained_constructors): (BTreeMap<_, _>, BTreeMap<_, _>) =
        std::mem::take(&mut graph.resource_constructors)
            .into_iter()
            .partition(|(id, _)| plan.remove_resources.contains(id) || plan.resources.contains(id));
    graph.resource_constructors = retained_constructors;
    graph.snapshot.resource_dependencies = plan.desired.resource_dependencies.clone();
    let retired_factories = std::mem::replace(
        &mut graph.factories,
        std::mem::take(&mut prepared.factories),
    );
    graph.snapshot.revision = plan.desired.revision;
    graph.snapshot.requirements = plan.desired.requirements.clone();
    graph.snapshot.recovery_requirements = plan.desired.recovery_requirements.clone();
    graph.snapshot.nodes = prepared.nodes.clone().into();
    graph.snapshot.edges = prepared.edges.clone().into();
    graph.snapshot.unbound_relationships = plan.desired.boundary_relationships.clone().into();
    graph.snapshot.control_connections = plan
        .desired
        .control_connections
        .iter()
        .filter(|(from, to)| graph.ids.contains_key(from) && graph.ids.contains_key(to))
        .cloned()
        .collect::<Vec<_>>()
        .into();
    graph.snapshot.subscriptions = plan
        .desired
        .subscriptions
        .iter()
        .filter(|(_, to)| graph.ids.contains_key(to))
        .cloned()
        .collect::<Vec<_>>()
        .into();
    graph.snapshot.readiness_required = plan
        .desired
        .readiness_required
        .iter()
        .filter(|id| graph.ids.contains_key(*id))
        .cloned()
        .collect();
    graph.snapshot.component_resources = plan
        .desired
        .component_resources
        .iter()
        .filter(|(id, _)| graph.ids.contains_key(*id))
        .map(|(id, resources)| (id.clone(), resources.clone()))
        .collect();
    graph.snapshot.awaiting = plan
        .desired
        .awaiting
        .iter()
        .filter(|(id, parts)| graph.ids.contains_key(*id) && !parts.is_empty())
        .map(|(id, parts)| (id.clone(), parts.clone()))
        .collect();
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
    graph.observation_resources = plan.observation_resources.clone();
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
    peer_commit.commit();
    for index in retired_handlers {
        operations.forget_control(index);
    }
    drop(leases);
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
    update(graph, |state| {
        state.revision = plan.desired.revision;
        for id in &plan.remove {
            state.components.remove(id);
        }
        for id in plan.create.iter().chain(&plan.replace) {
            let stopped_requested = plan.replace.contains(id)
                && graph.deferred_activation.contains(id)
                && state.components.get(id).is_some_and(|component| {
                    component.lifecycle_requested
                        && component.lifecycle == ComponentLifecycle::Stopped
                });
            state.components.insert(
                id.clone(),
                ObservedComponent {
                    generation: graph.components[graph.ids[id]].generation,
                    operation: OperationEpoch(0),
                    read_epoch: OperationEpoch(0),
                    revision: state.revision,
                    realization: RealizationState::Pending,
                    lifecycle: ComponentLifecycle::Stopped,
                    health: ComponentHealth::Unknown,
                    failure: None,
                    waiting_for: Vec::new(),
                    deferred: false,
                    exhausted: false,
                    started: false,
                    lifecycle_requested: stopped_requested,
                    skipped_inputs: 0,
                    retries: plan.retried.get(id).copied().unwrap_or(0),
                    transition_time: Utc::now(),
                },
            );
        }
        for id in state.components.keys().cloned().collect::<Vec<_>>() {
            // INVARIANT: edge; prepared edge lease; prepared source lease; prepared receiver lease; removed
            // component; prepared removal lease; prepared replacement lease; prepared retained update
            // lease; observed component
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
        for id in plan.restart.iter().chain(&plan.reactivate) {
            if let Some(component) = state.components.get_mut(id) {
                component.exhausted = false;
                if plan.reactivate.contains(id)
                    && !plan.restart.contains(id)
                    && component.lifecycle == ComponentLifecycle::Running
                {
                    component.lifecycle = ComponentLifecycle::Quiesced;
                }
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
                    binding: BindingState::Declared,
                    availability: DataAvailability::Unavailable,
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
    for id in plan.restart.iter().chain(&plan.reactivate) {
        if let Some(&index) = graph.ids.get(id) {
            operations.exhausted.remove(&index);
            if plan.reactivate.contains(id) && !plan.restart.contains(id) {
                operations.paused.insert(index);
            }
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
                    for control in cancelled_controls {
                        if let Err(error) = identity.call(|| {
                            control.cancel();
                            drop(control);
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
                    for (channel, subscriber) in unsubscribed {
                        if let Err(error) = channel.unsubscribe(&subscriber).await {
                            if !matches!(error, crate::graph::PipeError::Closed) {
                                errors.push(GraphError::Cleanup {
                                    primary: None,
                                    errors: vec![GraphError::internal_cause(
                                        format!("QoS subscriber {subscriber} was not retired"),
                                        error,
                                    )],
                                });
                            }
                        }
                    }
                    retire!(retired_providers);
                    retire!(retired_resources);
                    retire!(retired_factories);
                    retire!(retired_constructors);
                    retire!(retired_outputs);
                    retire!(retired_inputs);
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
            update: plan.update.clone(),
            remove: plan.remove.clone(),
            erase: plan.delete_owned_resources.clone(),
            restart: plan.restart.clone(),
            rebind: plan.rebind.clone(),
            unbind: plan.unbind.clone(),
            resources: plan.resources.clone(),
            remove_resources: plan.remove_resources.clone(),
            retired: drained,
            retired_resources: drained_resources,
            ..CommittedPlan::default()
        };
        committed.compare(&old, &plan.desired);
        for edge in unbound {
            note(&graph.execution_scope, || Step::Unbound(edge));
        }
        note(&graph.execution_scope, || {
            Step::Committed(Box::new(committed))
        });
    }
    Ok(failures)
}
