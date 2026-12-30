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

//! Dependency waits and the binding of members whose dependencies became ready.

use super::*;

pub(super) fn binding_dependencies(graph: &Graph, id: &ComponentId) -> Vec<ComponentId> {
    let state = graph.observed();
    let mut missing = BTreeSet::new();
    // A port describes what can be connected. Only desired relationships
    // impose a binding dependency.
    for edge in graph.snapshot.edges.iter() {
        if edge.policy.required_for_binding
            && state.relationships[&edge.definition].binding != BindingState::Bound
        {
            if &edge.definition.from.component == id
                && state.subscriber_holds_producer(&edge.definition)
            {
                missing.insert(edge.definition.to.component.clone());
            }
            if &edge.definition.to.component == id {
                missing.insert(edge.definition.from.component.clone());
            }
        }
    }
    for edge in graph
        .snapshot
        .unbound_relationships
        .iter()
        .filter(|edge| edge.policy.required_for_binding)
    {
        if &edge.definition.from.component == id
            && state.subscriber_holds_producer(&edge.definition)
        {
            missing.insert(edge.definition.to.component.clone());
        }
        if &edge.definition.to.component == id {
            missing.insert(edge.definition.from.component.clone());
        }
    }
    missing.into_iter().collect()
}

pub(super) fn creation_dependencies(
    graph: &Graph,
    index: usize,
) -> Vec<crate::graph::DependencyWait> {
    use crate::graph::DependencyWait;
    let id = graph.nodes[index].descriptor.id();
    let resources: BTreeSet<_> = graph
        .snapshot
        .specifications
        .get(id)
        .into_iter()
        .flat_map(|specification| {
            specification.dependencies.values().flatten().chain(
                specification
                    .configuration
                    .values()
                    .flat_map(super::super::ConfigurationValue::resources),
            )
        })
        // A resource the component's scope must provide holds its build
        // while no request has declared one (`graph_topology.qnt`, T2).
        .chain(
            graph
                .snapshot
                .awaiting
                .get(id)
                .into_iter()
                .flatten()
                .filter_map(|part| match part {
                    crate::graph::AwaitedPart::Build(resource) => Some(resource),
                    _ => None,
                }),
        )
        .filter(|resource| !graph.resource_handles.contains_key(*resource))
        .cloned()
        .collect();
    let observed = graph.observed();
    let dependencies: BTreeSet<_> = graph
        .snapshot
        .edges
        .iter()
        .filter(|edge| edge.policy.required_for_creation && &edge.definition.to.component == id)
        .map(|edge| &edge.definition.from.component)
        .chain(
            graph
                .snapshot
                .unbound_relationships
                .iter()
                .filter(|edge| {
                    edge.policy.required_for_creation && &edge.definition.to.component == id
                })
                .map(|edge| &edge.definition.from.component),
        )
        .chain(
            graph
                .snapshot
                .subscriptions
                .iter()
                .filter(|(_, to)| to == id)
                .map(|(from, _)| from),
        )
        .filter(|dependency| {
            !observed.components.get(*dependency).is_some_and(|node| {
                node.realization == RealizationState::Created && node.failure.is_none()
            })
        })
        // A subscriber of a producer whose own inputs failed to bind is not
        // built until they bind.
        .chain(
            graph
                .snapshot
                .edges
                .iter()
                .filter(|edge| &edge.definition.to.component == id)
                .map(|edge| &edge.definition.from.component)
                .filter(|producer| {
                    *producer != id
                        && observed.components.get(*producer).is_some_and(|node| {
                            node.failure
                                .as_ref()
                                .is_some_and(|failure| failure.phase == FailurePhase::Binding)
                        })
                }),
        )
        .cloned()
        .collect();
    let factory = graph
        .snapshot
        .specifications
        .get(id)
        .filter(|specification| !graph.factories.contains_key(&specification.implementation));
    let undeclared_streams: BTreeSet<_> = graph
        .snapshot
        .specifications
        .get(id)
        .and_then(|specification| graph.factories.get(&specification.implementation))
        .filter(|factory| factory.binds_inputs())
        .into_iter()
        .flat_map(|_| {
            let required = graph
                .snapshot
                .unbound_relationships
                .iter()
                .filter(|edge| edge.policy.required_for_binding);
            graph
                .snapshot
                .edges
                .iter()
                .map(|edge| &edge.definition)
                .chain(required.map(|edge| &edge.definition))
                .filter(|definition| &definition.to.component == id)
                .map(|definition| &definition.from)
        })
        .filter(|endpoint| {
            !graph.ids.get(&endpoint.component).is_some_and(|index| {
                let producer = &graph.nodes[*index];
                // A seed provider sends addressed sessions, not a live stream.
                is_bootstrap_port(graph, endpoint)
                    || producer.output_streams.contains_key(&endpoint.port)
            })
        })
        .cloned()
        .collect();
    let declaration_waits = graph
        .snapshot
        .specifications
        .get(id)
        .and_then(|specification| specification.dependencies.get("declaration"))
        .into_iter()
        .flatten()
        .filter_map(|resource| graph.resource_handles.get(resource))
        .filter_map(|resource| resource.get::<crate::graph::QueryDeclaration>().ok())
        .flat_map(|declaration| declaration.waiting.clone());
    dependencies
        .into_iter()
        .map(|id| DependencyWait::Component { id })
        .chain(
            undeclared_streams
                .into_iter()
                .map(|endpoint| DependencyWait::Stream { endpoint }),
        )
        .chain(
            resources
                .into_iter()
                .map(|id| DependencyWait::Resource { id }),
        )
        .chain(factory.map(|specification| DependencyWait::Factory {
            implementation: specification.implementation.clone(),
        }))
        .chain(declaration_waits)
        .collect()
}

/// The components that may not start yet because a connection in their
/// part of the graph is still to be made (7.7, Start): every component
/// connected, through connections and subscriptions, to one being created
/// or to a connection whose endpoints are built but that is not bound yet.
/// A component waiting for a dependency of its own, and a connection that
/// cannot bind yet (an endpoint not built or failed, a pipe resource
/// missing), do not hold the others.
pub(super) fn connecting(graph: &Graph, operations: &Operations) -> BTreeSet<ComponentId> {
    let observed = graph.observed();
    let usable = |id: &ComponentId| {
        observed
            .components
            .get(id)
            .is_some_and(|node| node.failure.is_none())
    };
    let mut busy: BTreeSet<&ComponentId> = operations
        .pending_creation
        .keys()
        .chain(
            operations
                .active
                .iter()
                .filter(|(_, active)| active.operation == Operation::Create)
                .map(|(index, _)| index),
        )
        .map(|index| graph.nodes[*index].descriptor.id())
        .filter(|id| {
            usable(id)
                && observed.components[*id].realization != RealizationState::Blocked
                && !observed.components[*id].build_deferred()
                && observed.components[*id].realization != RealizationState::CreationFailed
        })
        .collect();
    for edge in graph.snapshot.edges.iter() {
        let definition = &edge.definition;
        let built = |id: &ComponentId| {
            usable(id) && observed.components[id].realization == RealizationState::Created
        };
        if observed.relationships.get(definition).is_some_and(|state| {
            matches!(
                state.binding,
                BindingState::Declared | BindingState::Binding
            ) && state.failure.is_none()
        }) && built(&definition.from.component)
            && built(&definition.to.component)
            && edge
                .resources
                .keys()
                .all(|id| graph.resource_handles.contains_key(id))
        {
            busy.insert(&definition.to.component);
        }
    }
    if busy.is_empty() {
        return BTreeSet::new();
    }
    let links: Vec<(&ComponentId, &ComponentId)> = graph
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
        .collect();
    let mut held: BTreeSet<ComponentId> = busy.into_iter().cloned().collect();
    loop {
        let before = held.len();
        for (from, to) in &links {
            if held.contains(*from) || held.contains(*to) {
                held.insert((*from).clone());
                held.insert((*to).clone());
            }
        }
        if held.len() == before {
            return held;
        }
    }
}

/// Whether the entry of `id` names a part the graph does not have yet
/// (`lib/spec/graph_topology.qnt`, T2): it is built and cannot start until
/// a request resolves the part.
pub(super) fn awaits(graph: &Graph, id: &ComponentId) -> bool {
    graph.snapshot.awaiting.contains_key(id)
}

pub(super) fn binding_waits(graph: &Graph, id: &ComponentId) -> Vec<crate::graph::DependencyWait> {
    use crate::graph::DependencyWait;
    let observed = graph.observed();
    let mut waiting: Vec<DependencyWait> = graph
        .snapshot
        .awaiting
        .get(id)
        .into_iter()
        .flatten()
        .map(|part| match part {
            crate::graph::AwaitedPart::Component(name) => {
                DependencyWait::ComponentName { name: name.clone() }
            }
            crate::graph::AwaitedPart::Resource(id) | crate::graph::AwaitedPart::Build(id) => {
                DependencyWait::Resource { id: id.clone() }
            }
        })
        .collect();
    for edge in graph.snapshot.edges.iter().filter(|edge| {
        edge.policy.required_for_binding
            && observed.relationships[&edge.definition].binding != BindingState::Bound
    }) {
        // A producer waits for the connection to a subscriber only while
        // that subscriber holds its start (`ObservedGraph::subscriber_holds_producer`).
        let producer_waits = observed.subscriber_holds_producer(&edge.definition);
        for (endpoint, waits) in
            [(&edge.definition.from, producer_waits), (&edge.definition.to, true)]
        {
            if waits && &endpoint.component == id {
                let wait = DependencyWait::Connection {
                    endpoint: endpoint.clone(),
                };
                if !waiting.contains(&wait) {
                    waiting.push(wait);
                }
            }
        }
    }
    for edge in graph
        .snapshot
        .unbound_relationships
        .iter()
        .filter(|edge| edge.policy.required_for_binding)
    {
        // A subscriber that is not in the graph holds nothing of its
        // producer (`ObservedGraph::subscriber_holds_producer`): only the
        // subscriber waits for the absent end of such a connection.
        let pair = (&edge.definition.to.component == id)
            .then_some((&edge.definition.to, &edge.definition.from.component));
        if let Some((endpoint, dependency)) =
            pair.filter(|(_, peer)| !observed.components.contains_key(*peer))
        {
            let missing = DependencyWait::Component {
                id: dependency.clone(),
            };
            if !waiting.contains(&missing) {
                waiting.push(missing);
            }
            let local = DependencyWait::Connection {
                endpoint: endpoint.clone(),
            };
            if !waiting.contains(&local) {
                waiting.push(local);
            }
        }
    }
    waiting
}

/// Binds the declared edges whose endpoints became ready, when dependencies or
/// the desired revision changed since the last pass.
pub(super) async fn bind_dirty_dependencies(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    if operations.bindings_dirty || operations.binding_revision != Some(graph.snapshot.revision) {
        operations.bindings_dirty = false;
        operations.binding_revision = Some(graph.snapshot.revision);
        bind_ready_dependencies(graph, operations, controls, cancel, commands).await?;
    }
    Ok(())
}

/// Publishes as built (`Created`) each built component at rest whose
/// connections held it and hold it no more, so that its start goes on: a
/// producer whose subscriber's build failed or waits for an absent part
/// after the producer was built (`ObservedGraph::subscriber_holds_producer`).
/// A reconciliation does the same for the components it touches
/// (`reconcile::realize`).
// INVARIANT: the observed state has an entry for every node of this graph.
#[allow(clippy::expect_used)]
fn release_unheld(graph: &Graph, operations: &Operations) -> GraphResult<()> {
    let observed = graph.observed();
    let held: Vec<ComponentId> = observed
        .components
        .iter()
        .filter(|(_, node)| {
            node.realization == RealizationState::Blocked
                && node.failure.is_none()
                && !node.deferred
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in held {
        let Some(&index) = graph.ids.get(&id) else {
            continue;
        };
        if operations.active.contains_key(&index)
            || operations.pending_creation.contains_key(&index)
            || !binding_dependencies(graph, &id).is_empty()
            || awaits(graph, &id)
        {
            continue;
        }
        let lease = graph.components[index].take()?;
        if lease.initialized
            && !lease.disposed
            && !matches!(
                lease.component,
                NodeObject::Deferred { .. } | NodeObject::Unresolved(_)
            )
        {
            update(graph, |state| {
                let component = state.components.get_mut(&id).expect("component");
                component.realization = RealizationState::Created;
                component.waiting_for.clear();
            });
        }
    }
    Ok(())
}

pub(super) async fn bind_ready_dependencies(
    graph: &mut Graph,
    operations: &mut Operations,
    controls: &mut PipeGuard,
    cancel: &mut watch::Receiver<bool>,
    commands: &mut CommandReceiver,
) -> GraphResult<()> {
    if graph.retirement_active() || operations.reconciliation.is_some() {
        return Ok(());
    }
    release_unheld(graph, operations)?;
    let observed = graph.observed();
    let mut changes = Vec::new();
    let mut bindings = super::super::TopologyBindings {
        deferred_management_validation: graph
            .management_protected
            .load(std::sync::atomic::Ordering::Acquire),
        ..Default::default()
    };
    let mut selected_edges = Vec::new();
    let edges = graph
        .edges
        .iter()
        .map(|(index, edge)| (Some(*index), &edge.definition, &edge.policy, &edge.pipe))
        .chain(
            graph
                .snapshot
                .unbound_relationships
                .iter()
                .filter(|edge| edge.policy.required_for_binding)
                .map(|edge| (None, &edge.definition, &edge.policy, &edge.pipe)),
        );
    for (index, definition, policy, pipe) in edges {
        let state = &observed.relationships[definition];
        if state.binding != BindingState::Declared
            || state.failure.is_some()
            || pipe
                .resource_dependencies()
                .keys()
                .any(|id| !graph.resource_handles.contains_key(id))
        {
            continue;
        }
        let (Some(from), Some(to)) = (
            graph.ids.get(&definition.from.component),
            graph.ids.get(&definition.to.component),
        ) else {
            continue;
        };
        let endpoints = [*from, *to];
        if endpoints.iter().any(|endpoint| {
            observed.components[graph.nodes[*endpoint].descriptor.id()]
                .failure
                .is_some()
                || index.is_some() && operations.pending_creation.contains_key(endpoint)
                || operations
                    .active
                    .get(endpoint)
                    .is_some_and(|active| active.operation != Operation::Process)
        }) || operations.conflicts(&endpoints.into_iter().collect(), true)
        {
            continue;
        }
        let mut constructed = true;
        for endpoint in endpoints {
            if index.is_some() && !operations.active.contains_key(&endpoint) {
                match graph.components[endpoint].is_constructed() {
                    Ok(ready) => constructed &= ready,
                    Err(GraphError::OperationInProgress) => {
                        operations.bindings_dirty = true;
                        constructed = false;
                    }
                    Err(error) => {
                        let failed = failure(error, FailurePhase::Binding);
                        update(graph, |state| {
                            // INVARIANT: declared relationship
                            #[allow(clippy::expect_used)]
                            let binding = state
                                .relationships
                                .get_mut(definition)
                                .expect("declared relationship");
                            binding.binding = BindingState::Failed;
                            binding.availability = DataAvailability::Unavailable;
                            binding.failure = Some(failed);
                        });
                        constructed = false;
                    }
                }
            }
        }
        if !constructed {
            continue;
        }
        if let (Some(index), super::super::DesiredPipe::External { binding, .. }) = (index, pipe) {
            bindings
                .pipes
                .insert(binding.clone(), Box::new(graph.providers[&index].clone()));
        }
        selected_edges.push(definition.clone());
        changes.push(reconcile::DesiredMutation::Bind(
            super::super::DesiredRelationship {
                definition: definition.clone(),
                policy: policy.clone(),
                pipe: pipe.clone(),
            },
        ));
    }
    if changes.is_empty() {
        return Ok(());
    }
    let outcome = match reconcile::preview(graph, changes) {
        Ok(preview) => {
            // Recovery cuts can include unfinished siblings,
            // not just the endpoints considered when selecting each edge.
            let affected: BTreeSet<_> = preview
                .paused()
                .iter()
                .filter_map(|id| graph.ids.get(id).copied())
                .collect();
            let retained_creations = preview.retained_initial_creations(graph, operations);
            if operations.conflicts(&affected, true)
                || !operations.propagated_stop.is_disjoint(&affected)
                || affected.iter().any(|index| {
                    // Initial wiring retains dormant endpoint creation; other
                    // pending members and every active lifecycle still exclude it.
                    (operations.pending_creation.contains_key(index)
                        && !retained_creations.contains(graph.nodes[*index].descriptor.id()))
                        || operations
                            .active
                            .get(index)
                            .is_some_and(|active| active.operation != Operation::Process)
                })
            {
                operations.bindings_dirty = true;
                return Ok(());
            }
            reconcile::execute(
                graph, operations, controls, cancel, preview, bindings, commands,
            )
            .await
        }
        Err(error) => Err(error),
    };
    let outcome = outcome.and_then(|report| {
        if report.committed {
            Ok(())
        } else {
            Err(GraphError::Component {
                component: selected_edges[0].from.component.clone(),
                operation: "bind deferred connections",
                source: crate::graph::LifecycleReportError::Reconciliation(report).into(),
            })
        }
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(GraphError::Cancelled) => Err(GraphError::Cancelled),
        Err(error) => {
            let failed = failure(error, FailurePhase::Binding);
            log::error!("Deferred connection failed: {}", failed.cause);
            update(graph, |state| {
                for edge in selected_edges {
                    if let Some(binding) = state.relationships.get_mut(&edge) {
                        binding.binding = BindingState::Failed;
                        binding.failure = Some(failed.clone());
                        binding.availability = DataAvailability::Unavailable;
                    }
                }
            });
            Ok(())
        }
    }
}

pub(super) fn member_indices(
    graph: &Graph,
    members: &BTreeMap<ComponentId, ComponentGeneration>,
) -> GraphResult<BTreeSet<usize>> {
    members
        .iter()
        .map(|(id, generation)| {
            graph
                .ids
                .get(id)
                .filter(|index| graph.components[**index].generation == *generation)
                .copied()
                .ok_or(GraphError::StaleGeneration)
        })
        .collect()
}
