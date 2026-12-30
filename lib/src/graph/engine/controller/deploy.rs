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

//! Initial deployment: constructing and wiring the members of a new graph run.

use super::*;

// INVARIANT: observed resource; owned creation task; relationship; declared relationship;
// component
#[allow(clippy::expect_used)]
pub(super) async fn deploy(
    graph: &mut Graph,
    cancel: &mut watch::Receiver<bool>,
    operations: &mut Operations,
) -> GraphResult<PipeGuard> {
    update(graph, |state| {
        for id in &state.resources.keys().cloned().collect::<Vec<_>>() {
            let resource = state.resources.get_mut(id).expect("observed resource");
            resource.realization = if graph.resource_handles.contains_key(id) {
                ResourceRealization::Created
            } else {
                ResourceRealization::Pending
            };
            resource.transition_time = Utc::now();
        }
    });
    let mut unavailable = BTreeSet::new();
    let mut creation_failures = BTreeMap::new();
    let mut creation_blocks = BTreeMap::new();
    let mut pending: BTreeSet<_> = graph.order.iter().copied().collect();
    let empty_controls = PipeGuard(BTreeMap::new());
    while !pending.is_empty() || !operations.active.is_empty() {
        for &index in &graph.order {
            if !pending.contains(&index) {
                continue;
            }
            let slot = &graph.components[index];
            let required: Vec<_> = graph
                .snapshot
                .edges
                .iter()
                .filter(|edge| {
                    edge.policy.required_for_creation && edge.definition.to.component == slot.id
                })
                .map(|edge| graph.ids[&edge.definition.from.component])
                .collect();
            if required.iter().any(|dependency| {
                pending.contains(dependency) || operations.active.contains_key(dependency)
            }) {
                continue;
            }
            pending.remove(&index);
            if required
                .iter()
                .any(|dependency| unavailable.contains(dependency))
            {
                unavailable.insert(index);
                let waiting = creation_dependencies(graph, index);
                let blocked = operations.defer_creation(graph, index, Operation::Create, waiting);
                creation_blocks.insert(index, blocked);
                continue;
            }
            if let Some(cause) = slot.damage() {
                unavailable.insert(index);
                creation_failures.insert(
                    index,
                    failure(GraphError::Reported { cause }, FailurePhase::Creation),
                );
                continue;
            }
            if let Some(failure) = graph.observed().components[&slot.id]
                .failure
                .as_ref()
                .filter(|failure| {
                    matches!(
                        failure.phase,
                        FailurePhase::Creation | FailurePhase::Validation
                    )
                })
            {
                unavailable.insert(index);
                creation_failures.insert(index, failure.clone());
                continue;
            }
            let waiting = creation_dependencies(graph, index);
            if !waiting.is_empty() {
                unavailable.insert(index);
                let blocked = operations.defer_creation(graph, index, Operation::Create, waiting);
                creation_blocks.insert(index, blocked);
                continue;
            }
            if let Err(error) = operations.launch(graph, index, Operation::Create) {
                unavailable.insert(index);
                creation_failures.insert(index, failure(error, FailurePhase::Creation));
            }
        }
        if operations.futures.is_empty() {
            if pending.is_empty() {
                break;
            }
            return Err(topology(
                "component construction dependencies could not advance",
            ));
        }
        let completion = tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            completion = operations.futures.next() => completion.expect("owned creation task"),
        };
        let index = completion.index;
        operations.complete(graph, completion, &empty_controls)?;
        if let Some(failure) = graph.observed().components[graph.nodes[index].descriptor.id()]
            .failure
            .as_ref()
        {
            unavailable.insert(index);
            creation_failures.insert(index, failure.clone());
        }
    }
    let mut controls = PipeGuard(BTreeMap::new());
    let unconstructed = unavailable.clone();
    let mut binding_failures = BTreeMap::new();
    // Connections are made in data order (7.7), so that a producer's inputs
    // are bound before its outputs, and a subscriber of a producer whose own
    // inputs failed to bind is not connected.
    let position: BTreeMap<usize, usize> = graph
        .order
        .iter()
        .enumerate()
        .map(|(position, index)| (*index, position))
        .collect();
    let mut edges: Vec<(usize, EdgeSnapshot)> = graph
        .edges
        .iter()
        .map(|(index, edge)| (*index, edge.clone()))
        .collect();
    edges.sort_by_key(|(index, edge)| {
        (
            position[&graph.ids[&edge.definition.from.component]],
            position[&graph.ids[&edge.definition.to.component]],
            *index,
        )
    });
    for (edge_index, edge) in &edges {
        let edge_index = *edge_index;
        let from = graph.ids[&edge.definition.from.component];
        let to = graph.ids[&edge.definition.to.component];
        if unconstructed.contains(&from)
            || unconstructed.contains(&to)
            || binding_failures.contains_key(&from)
            || edge
                .resources
                .keys()
                .any(|id| !graph.resource_handles.contains_key(id))
        {
            update(graph, |state| {
                let observed = state
                    .relationships
                    .get_mut(&edge.definition)
                    .expect("relationship");
                observed.binding = BindingState::Declared;
                observed.availability = DataAvailability::Unavailable;
            });
            if edge.policy.required_for_binding {
                unavailable.insert(to);
                // A subscriber that is not built does not hold its
                // producer (`ObservedGraph::subscriber_holds_producer`).
                if !unconstructed.contains(&to)
                    && graph.observed().subscriber_holds_producer(&edge.definition)
                {
                    unavailable.insert(from);
                }
            }
            continue;
        }
        if let Err(error) = check_edge_compatibility(graph, edge) {
            if !matches!(error, GraphError::Incompatible { .. }) {
                return Err(error);
            }
            let failed = failure(error, FailurePhase::Binding);
            record_incompatible_edge(graph, &edge.definition, &failed);
            unavailable.insert(to);
            binding_failures.entry(to).or_insert(failed);
            continue;
        }
        let binding_generation = graph.next_binding_generation;
        graph.next_binding_generation = binding_generation
            .checked_add(1)
            .ok_or_else(|| GraphError::internal("binding generation exhausted"))?;
        update(graph, |state| {
            let observed = state
                .relationships
                .get_mut(&edge.definition)
                .expect("declared relationship");
            observed.binding = BindingState::Binding;
            observed.generation = binding_generation;
            observed.failure = None;
            observed.transition_time = Utc::now();
        });
        let constructed = construct_pipe(graph, edge_index, edge)?;
        let provided = reconcile::drive(graph, operations, &controls, cancel, constructed)
            .await
            .and_then(|provided| install_pipe(graph, &mut controls, edge_index, edge, provided));
        match provided {
            Ok(()) => update(graph, |state| {
                let observed = state
                    .relationships
                    .get_mut(&edge.definition)
                    .expect("relationship");
                observed.binding = BindingState::Bound;
                observed.availability = DataAvailability::Idle;
            }),
            Err(error) => {
                if let Some(control) = controls.0.get(&edge_index) {
                    control.cancel();
                }
                if edge.policy.required_for_binding {
                    unavailable.insert(graph.ids[&edge.definition.from.component]);
                    unavailable.insert(graph.ids[&edge.definition.to.component]);
                }
                let failure = failure(error, FailurePhase::Binding);
                update(graph, |state| {
                    let observed = state
                        .relationships
                        .get_mut(&edge.definition)
                        .expect("relationship");
                    observed.binding = BindingState::Failed;
                    observed.availability = DataAvailability::Unavailable;
                    observed.failure = Some(failure);
                });
            }
        }
    }
    loop {
        let before = unavailable.len();
        for edge in graph.snapshot.edges.iter() {
            if edge.policy.required_for_creation
                && unavailable.contains(&graph.ids[&edge.definition.from.component])
            {
                unavailable.insert(graph.ids[&edge.definition.to.component]);
            }
        }
        if unavailable.len() == before {
            break;
        }
    }
    let mut outcomes = im::OrdMap::new();
    for &index in &graph.order {
        let node = &graph.nodes[index];
        let id = node.descriptor.id();
        let waiting = binding_waits(graph, id);
        let blocked = unavailable.contains(&index) || !waiting.is_empty();
        let creation_failure = creation_failures.get(&index);
        let binding_failure = binding_failures.get(&index);
        update(graph, |state| {
            let observed = state.components.get_mut(id).expect("component");
            observed.realization =
                if creation_failure.is_some_and(|failure| failure.phase != FailurePhase::Binding) {
                    RealizationState::CreationFailed
                } else if creation_blocks.contains_key(&index) {
                    // A deferred build keeps what `defer_creation` published:
                    // Pending while the component has no object.
                    observed.realization
                } else if blocked {
                    RealizationState::Blocked
                } else {
                    RealizationState::Created
                };
            observed.lifecycle = ComponentLifecycle::Stopped;
            observed.health = ComponentHealth::Unknown;
            observed.failure = creation_failure.or(binding_failure).cloned();
            if !creation_blocks.contains_key(&index) {
                observed.waiting_for = waiting;
            }
            observed.exhausted = false;
            observed.transition_time = Utc::now();
        });
        outcomes.insert(
            id.clone(),
            if let Some(failure) = creation_failure {
                CreationOutcome::CreationFailed(failure.clone())
            } else if let Some(blocked) = creation_blocks.get(&index) {
                blocked.clone()
            } else if blocked {
                CreationOutcome::Blocked {
                    dependencies: graph
                        .snapshot
                        .edges
                        .iter()
                        .filter_map(|edge| {
                            if edge.policy.required_for_creation
                                && edge.definition.to.component == *id
                                && unavailable.contains(&graph.ids[&edge.definition.from.component])
                            {
                                return Some(edge.definition.from.component.clone());
                            }
                            if !edge.policy.required_for_binding
                                || graph.observed().relationships[&edge.definition].binding
                                    == BindingState::Bound
                            {
                                return None;
                            }
                            if edge.definition.from.component == *id {
                                Some(edge.definition.to.component.clone())
                            } else if edge.definition.to.component == *id {
                                Some(edge.definition.from.component.clone())
                            } else {
                                None
                            }
                        })
                        .collect(),
                    resources: Vec::new(),
                }
            } else {
                CreationOutcome::Created
            },
        );
    }
    let report = DeploymentReport {
        revision: graph.snapshot.revision,
        summary: if outcomes
            .values()
            .all(|outcome| matches!(outcome, CreationOutcome::Created))
        {
            OperationSummary::Completed
        } else {
            OperationSummary::CompletedWithFailures
        },
        components: outcomes,
        resources: graph
            .observed()
            .resources
            .iter()
            .map(|(id, state)| (id.clone(), state.realization))
            .collect(),
    };
    update(graph, |state| state.deployment = Some(Arc::new(report)));
    Ok(controls)
}
