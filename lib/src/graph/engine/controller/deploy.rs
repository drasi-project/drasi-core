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
) -> GraphResult<()> {
    follow_graph(graph);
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
    for &index in &graph.order {
        let slot = &graph.components[index];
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
        let waiting = absent_for_build(graph, index);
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
    while !operations.active.is_empty() && !operations.futures.is_empty() {
        let completion = tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(GraphError::Cancelled),
            completion = operations.futures.next() => completion.expect("owned creation task"),
        };
        let index = completion.index;
        operations.complete(graph, completion)?;
        if let Some(failure) = graph.observed().components[graph.nodes[index].descriptor.id()]
            .failure
            .as_ref()
        {
            unavailable.insert(index);
            creation_failures.insert(index, failure.clone());
        }
    }
    let mut binding_failures = BTreeMap::new();
    let mut edges: Vec<DesiredRelationship> = graph.snapshot.edges.to_vec();
    // In data order, so that the first failure of a component is the one that is kept.
    let order: BTreeMap<_, _> = graph.order.iter().zip(0..).collect();
    edges.sort_by_key(|edge| {
        let (from, to) = (&edge.definition.from, &edge.definition.to);
        (
            order.get(&graph.ids[&from.component]).copied(),
            order.get(&graph.ids[&to.component]).copied(),
        )
    });
    for edge in &edges {
        let to = graph.ids[&edge.definition.to.component];
        if let Err(error) = bind(graph, edge) {
            // A component that is not built says why itself.
            if unavailable.insert(to) {
                let failed = failure(error, FailurePhase::Binding);
                record_refused_connection(graph, &edge.definition, &failed);
                binding_failures.insert(to, failed);
            }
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
                            if edge.policy.orphan_permitted
                                || graph.observed().relationships[&edge.definition].binding
                                    == BindingState::Bound
                            {
                                return None;
                            }
                            (edge.definition.to.component == *id)
                                .then(|| edge.definition.from.component.clone())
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
    Ok(())
}

/// Whether the data flow has the connection, or gets it when its sender has a plan. A sender
/// without one blocks nothing (P4). It is false for one that the data flow makes later by itself
/// (`DataFlow::connected`).
///
/// # Errors
///
/// Returns why the data flow does not take it.
pub(in crate::graph::engine) fn check_connection(
    graph: &Graph,
    edge: &DesiredRelationship,
) -> GraphResult<bool> {
    graph.data_flow.connected(edge)
}

/// Publishes a connection that the data flow has as `Bound` (K2). Whether its two ends
/// are built has no part in it (P4). Returns false for one that is made later: it stays as it was,
/// and is published then.
///
/// # Errors
///
/// Returns why the data flow does not take it. The connection stays as it was.
// INVARIANT: the observed state has an entry for every edge of this graph.
#[allow(clippy::expect_used)]
pub(super) fn bind(graph: &Graph, edge: &DesiredRelationship) -> GraphResult<bool> {
    if !check_connection(graph, edge)? {
        return Ok(false);
    }
    update(graph, |state| {
        let relationships = &mut state.relationships;
        let observed = relationships
            .get_mut(&edge.definition)
            .expect("relationship");
        observed.binding = BindingState::Bound;
        observed.availability = DataAvailability::Idle;
        observed.failure = None;
        observed.transition_time = Utc::now();
    });
    Ok(true)
}

/// The component is built now, so each of its connections that the data flow does not take is
/// recorded at it (T2, P7).
pub(super) fn record_what_does_not_fit(graph: &Graph, id: &ComponentId) {
    let observed = graph.observed();
    for edge in graph.snapshot.edges.iter() {
        let definition = &edge.definition;
        if definition.to.component != *id
            || observed.relationships[definition].binding != BindingState::Declared
        {
            continue;
        }
        if let Err(error) = check_connection(graph, edge) {
            let failed = failure(error, FailurePhase::Binding);
            record_refused_connection(graph, definition, &failed);
        }
    }
}

/// Records a connection that the data flow does not take: it is failed and unbound, and its
/// subscriber has the terminal binding failure. Both components stay in the graph.
// INVARIANT: relationship; component
#[allow(clippy::expect_used)]
pub(in crate::graph::engine) fn record_refused_connection(
    graph: &Graph,
    edge: &crate::graph::EdgeDefinition,
    failed: &ComponentFailure,
) {
    update(graph, |state| {
        let observed = state.relationships.get_mut(edge).expect("relationship");
        observed.binding = BindingState::Failed;
        observed.availability = DataAvailability::Unavailable;
        observed.failure = Some(failed.clone());
        observed.transition_time = Utc::now();
        let subscriber = state
            .components
            .get_mut(&edge.to.component)
            .expect("component");
        if subscriber.failure.is_none() {
            subscriber.failure = Some(failed.clone());
        }
        subscriber.realization = RealizationState::Blocked;
        subscriber.transition_time = Utc::now();
    });
}

/// Whether a failure is a connection that the data flow does not take. It ends when the
/// data flow takes every connection of the component.
pub(in crate::graph::engine) fn is_refused_connection(failure: &ComponentFailure) -> bool {
    failure.phase == FailurePhase::Binding
        && matches!(
            failure.cause.underlying(),
            GraphError::ConnectionRefused { .. }
        )
}
