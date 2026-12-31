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
use crate::graph::ResourceId;

/// Whether the connection is one of the new object of its reader. The object that the reader
/// has does not wait for it.
pub(super) fn is_of_the_new_object(graph: &Graph, edge: &crate::graph::EdgeDefinition) -> bool {
    let waits_for = graph.data_flow.waits_for_the_switch_of(edge);
    waits_for.as_ref() == Some(&edge.to.component)
}

/// The producers of the connections into `id` that are not made yet. No component waits for
/// a reader (P4).
pub(super) fn binding_dependencies(graph: &Graph, id: &ComponentId) -> Vec<ComponentId> {
    let state = graph.observed();
    // A port describes what can be connected. Only desired relationships
    // impose a binding dependency.
    let unmade = graph.snapshot.edges.iter().filter(|edge| {
        !edge.policy.orphan_permitted
            && &edge.definition.to.component == id
            && state.relationships[&edge.definition].binding != BindingState::Bound
            && !is_of_the_new_object(graph, &edge.definition)
    });
    let unbound = graph.snapshot.unbound_relationships.iter();
    let unbound = unbound.filter(|edge| !edge.policy.orphan_permitted);
    let missing: BTreeSet<_> = unmade
        .map(|edge| &edge.definition)
        .chain(unbound.map(|edge| &edge.definition))
        .filter(|definition| &definition.to.component == id)
        .map(|definition| definition.from.component.clone())
        .collect();
    missing.into_iter().collect()
}

/// The resources that settings of a component name.
pub(super) fn named_in(
    specification: &super::super::ComponentSpecification,
) -> impl Iterator<Item = &ResourceId> {
    let configuration = specification.configuration.values();
    let named = configuration.flat_map(super::super::ConfigurationValue::resources);
    specification.dependencies.values().flatten().chain(named)
}

/// The resources that the accepted settings of the component name.
fn named_resources<'a>(graph: &'a Graph, id: &ComponentId) -> impl Iterator<Item = &'a ResourceId> {
    let specification = graph.snapshot.specifications.get(id);
    specification.into_iter().flat_map(named_in)
}

/// The resources of an object with the accepted settings of the component: those that they
/// name, and those that the graph keeps for it.
pub(super) fn resources_of(graph: &Graph, id: &ComponentId) -> BTreeSet<ResourceId> {
    let its_own = graph.snapshot.component_resources.get(id);
    let its_own = its_own.into_iter().flatten();
    named_resources(graph, id).chain(its_own).cloned().collect()
}

/// As [`resources_of`], for an object with the settings of `specification`.
pub(super) fn resources_of_settings(
    graph: &Graph,
    id: &ComponentId,
    specification: &super::super::ComponentSpecification,
) -> BTreeSet<ResourceId> {
    let its_own = graph.snapshot.component_resources.get(id);
    let its_own = its_own.into_iter().flatten();
    named_in(specification).chain(its_own).cloned().collect()
}

pub(super) fn creation_dependencies(
    graph: &Graph,
    index: usize,
) -> Vec<crate::graph::DependencyWait> {
    use crate::graph::DependencyWait;
    let id = graph.nodes[index].descriptor.id();
    let observed = graph.observed();
    // A subscriber of a producer whose own inputs failed to bind is not
    // built until they bind.
    let dependencies: BTreeSet<_> = graph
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
        })
        .cloned()
        .collect();
    let dependencies = dependencies.into_iter();
    dependencies
        .map(|id| DependencyWait::Component { id })
        .chain(absent_for_build(graph, index))
        .collect()
}

/// What the accepted settings of the component need for a build and the graph does not
/// have.
pub(super) fn absent_for_build(graph: &Graph, index: usize) -> Vec<crate::graph::DependencyWait> {
    let id = graph.nodes[index].descriptor.id();
    let node = graph.snapshot.component_by_id(id);
    let settings = node.zip(graph.snapshot.specifications.get(id));
    let mut waits = settings.map_or_else(Vec::new, |(node, settings)| {
        absent_for(graph, &node.name, settings)
    });
    waits.extend(waits_for_room(graph, id));
    waits
}

/// What an object of the component `name` with these settings needs and the graph does not
/// have: a resource, the plugin, or something that nothing gives (`partOk` in
/// `spec/drasilib_unit.qnt`).
pub(super) fn absent_for(
    graph: &Graph,
    name: &ComponentName,
    specification: &super::super::ComponentSpecification,
) -> Vec<crate::graph::DependencyWait> {
    use crate::graph::{component_type::Given, DependencyWait};
    let component_type = graph.component_types.get(&specification.implementation);
    if component_type.is_some_and(|it| it.has_no_object()) {
        // Nothing that comes would give it another object: its creation fails.
        return Vec::new();
    }
    let resources: BTreeSet<_> = named_in(specification)
        .filter(|resource| !graph.resource_handles.contains_key(*resource))
        .cloned()
        .collect();
    let mut waits: Vec<_> = resources
        .into_iter()
        .map(|id| DependencyWait::Resource { id })
        .chain(waits_for_the_log(graph))
        .collect();
    match component_type {
        Some(component_type) => {
            let given = Given {
                resources: &graph.resource_handles,
                log: graph.snapshot.log.as_ref().map(|log| &log.store),
            };
            waits.extend(component_type.unmet_needs(name, specification, given));
        }
        None => waits.push(DependencyWait::ComponentType {
            implementation: specification.implementation.clone(),
        }),
    }
    waits
}

/// The components that may not start yet because a connection in their
/// part of the graph is still to be made (7.7, Start): every component
/// connected, through connections, to one being created
/// or to a connection whose endpoints are built but that is not bound yet.
/// A component waiting for a dependency of its own, and a connection that
/// cannot bind yet (an endpoint not built or failed, or a switch that comes first), do not
/// hold the others.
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
            && graph
                .data_flow
                .waits_for_the_switch_of(definition)
                .is_none()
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

/// The parts that the entry of `id` names and the graph does not have
/// (`lib/spec/graph_topology.qnt`, T2).
pub(super) fn absent_parts(graph: &Graph, id: &ComponentId) -> Vec<crate::graph::DependencyWait> {
    use crate::graph::DependencyWait;
    graph
        .snapshot
        .awaiting
        .get(id)
        .into_iter()
        .flatten()
        .map(|part| match part {
            crate::graph::AwaitedPart::Component(name) => {
                DependencyWait::ComponentName { name: name.clone() }
            }
            crate::graph::AwaitedPart::Port {
                producer,
                port,
                reason,
            } => DependencyWait::Port {
                producer: producer.clone(),
                port: port.clone(),
                reason: reason.clone(),
            },
        })
        .collect()
}

/// What the built component `id` waits for: the parts that its entry names and the graph
/// does not have, and each connection into it that is not made yet. Its readers are none of
/// it (P4).
pub(super) fn binding_waits(graph: &Graph, id: &ComponentId) -> Vec<crate::graph::DependencyWait> {
    use crate::graph::DependencyWait;
    let observed = graph.observed();
    let mut waiting = absent_parts(graph, id);
    let mut wait = |part: DependencyWait| {
        if !waiting.contains(&part) {
            waiting.push(part);
        }
    };
    let unmade = graph.snapshot.edges.iter().filter(|edge| {
        !edge.policy.orphan_permitted
            && &edge.definition.to.component == id
            && observed.relationships[&edge.definition].binding != BindingState::Bound
            && !is_of_the_new_object(graph, &edge.definition)
    });
    for edge in unmade {
        wait(DependencyWait::Connection {
            endpoint: edge.definition.to.clone(),
        });
    }
    let absent = graph.snapshot.unbound_relationships.iter().filter(|edge| {
        !edge.policy.orphan_permitted
            && &edge.definition.to.component == id
            && !observed
                .components
                .contains_key(&edge.definition.from.component)
    });
    for edge in absent {
        wait(DependencyWait::Component {
            id: edge.definition.from.component.clone(),
        });
        wait(DependencyWait::Connection {
            endpoint: edge.definition.to.clone(),
        });
    }
    waiting
}

pub(super) fn member_indices<'a>(
    graph: &Graph,
    members: impl IntoIterator<Item = (&'a ComponentId, &'a ComponentGeneration)>,
) -> GraphResult<BTreeSet<usize>> {
    members
        .into_iter()
        .map(|(id, generation)| {
            graph
                .ids
                .get(id)
                .filter(|index| graph.components[**index].is_named_by(*generation))
                .copied()
                .ok_or(GraphError::StaleGeneration)
        })
        .collect()
}
