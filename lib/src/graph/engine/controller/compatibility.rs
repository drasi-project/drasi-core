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

//! Declared compatibility checks of edges and their recording as incompatibilities.

use super::*;

/// The factory's declaration for this construction: validated against the
/// node's ports, bounded by the factory's kind lists (a claim outside them is
/// a defect of the factory, a terminal creation failure) and checked against
/// what every bound resource provides. A slot mismatch is a terminal binding
/// failure of the node.
pub(super) fn declared_description(
    node: &super::super::NodeSnapshot,
    factory: &dyn super::super::ComponentFactory,
    context: &super::super::ConstructionContext,
) -> GraphResult<drasi_contracts::InstanceDeclaration> {
    let id = node.descriptor.id();
    let declared = context
        .declare(factory)
        .map_err(|source| GraphError::Creation {
            component: id.clone(),
            disposition: FailureDisposition::Terminal,
            source: source.context("factory could not declare the instance"),
        })?;
    declared
        .validate(&node.descriptor)
        .map_err(|reason| GraphError::Incompatible {
            component: id.clone(),
            phase: FailurePhase::Creation,
            context: "factory declaration".into(),
            source: drasi_contracts::Incompatibility::InvalidDescription(reason),
        })?;
    super::super::kind_admits(factory, &context.specification, &declared).map_err(|source| {
        GraphError::Creation {
            component: id.clone(),
            disposition: FailureDisposition::Terminal,
            source,
        }
    })?;
    let claims = declared.claims();
    for slot in context.specification.dependencies.keys() {
        let resources = context.resource_handles(slot).unwrap_or_default();
        for resource in &resources {
            drasi_contracts::check_dependency(&claims, slot, resource.claims()).map_err(
                |source| GraphError::Incompatible {
                    component: id.clone(),
                    phase: FailurePhase::Binding,
                    context: format!("resource bound to slot '{slot}'"),
                    source,
                },
            )?;
        }
    }
    Ok(declared)
}

/// Compare one edge's declarations: the producer's output, the pipe and the
/// subscriber's input. Endpoints that are not constructed yet are not checked
/// (the edge is not bound either).
pub(in crate::graph::engine) fn check_edge_compatibility(
    graph: &Graph,
    edge: &EdgeSnapshot,
) -> GraphResult<()> {
    let declaration = |id: &ComponentId| graph.components[graph.ids[id]].declaration();
    let (Some(producer_declaration), Some(subscriber_declaration)) = (
        declaration(&edge.definition.from.component)?,
        declaration(&edge.definition.to.component)?,
    ) else {
        return Ok(());
    };
    let (producer, subscriber) = (
        &producer_declaration.relations,
        &subscriber_declaration.relations,
    );
    if is_bootstrap_port(graph, &edge.definition.from) {
        return check_bootstrap_edge_compatibility(
            graph,
            edge,
            producer.bootstrap_output(&edge.definition.from.port),
            subscriber,
        );
    }
    if let Some(lane) =
        super::super::state_lane::StateLane::resolve(graph, edge, producer, subscriber)?
    {
        let offered = if lane.reader.is_some() {
            drasi_contracts::BootstrapOutputDescription::OUTPUT_SNAPSHOT
        } else {
            producer.bootstrap_output(&lane.output.port)
        };
        let state = EdgeSnapshot {
            definition: super::super::EdgeDefinition::new(lane.output, lane.input),
            ..edge.clone()
        };
        check_bootstrap_edge_compatibility(graph, &state, offered, subscriber)?;
    }
    if let Err(source) = graph.check_catch_up(
        &edge.definition.from.component,
        &edge.definition.to.component,
    )? {
        return Err(GraphError::Incompatible {
            component: edge.definition.to.component.clone(),
            phase: FailurePhase::Binding,
            context: format!(
                "input '{}:{}' cannot catch up with '{}' after it returns",
                edge.definition.to.component,
                edge.definition.to.port,
                edge.definition.from.component,
            ),
            source,
        });
    }
    let broken = broken_relay(graph, &edge.definition.from, &mut BTreeSet::new());
    drasi_contracts::check_edge(
        &relayed_claims(
            &producer_declaration,
            &edge.definition.from,
            broken.is_some(),
        ),
        &edge.definition.from.port,
        &edge.capabilities,
        &with_requested_state(&subscriber_declaration, &producer_declaration, edge),
        &edge.definition.to.port,
    )
    .map_err(|source| GraphError::Incompatible {
        component: edge.definition.to.component.clone(),
        phase: FailurePhase::Binding,
        context: format!(
            "input '{}:{}' cannot be connected to output '{}:{}'{}",
            edge.definition.to.component,
            edge.definition.to.port,
            edge.definition.from.component,
            edge.definition.from.port,
            broken
                .map(|why| format!(", which relays its input's starting state, but {why}"))
                .unwrap_or_default(),
        ),
        source,
    })?;
    check_relay_subscribers(graph, edge, &mut BTreeSet::new())
}

/// The constructed declaration of `id`; `None` before construction.
fn declared(graph: &Graph, id: &ComponentId) -> Option<drasi_contracts::InstanceDeclaration> {
    let index = *graph.ids.get(id)?;
    graph.components[index].declaration().ok().flatten()
}

/// The producer's claims as the subscribers of `output` see them: without
/// `startingState` on that output when its relay is `broken`.
fn relayed_claims(
    producer: &drasi_contracts::InstanceDeclaration,
    output: &super::super::Endpoint,
    broken: bool,
) -> drasi_contracts::InstanceClaims {
    use drasi_contracts::{Capability, Site};
    let mut claims = producer.claims();
    if broken {
        claims.provides.retain(|claim| {
            claim.capability != Capability::StartingState
                || !(claim.site == Site::Output(output.port.clone())
                    || claim.site == Site::AnyOutput)
        });
    }
    claims
}

/// The subscriber's claims, with `startingState` required on its input when
/// the edge asks for starting state of an output that relays its input's:
/// the requirement configuration matched (M1.d), which only a relay can
/// break after it was configured.
fn with_requested_state(
    subscriber: &drasi_contracts::InstanceDeclaration,
    producer: &drasi_contracts::InstanceDeclaration,
    edge: &EdgeSnapshot,
) -> drasi_contracts::InstanceClaims {
    let claims = subscriber.claims();
    if edge.policy.initial_state == Some(true)
        && producer
            .relations
            .starting_state_relay(&edge.definition.from.port)
            .is_some()
    {
        claims.requiring(drasi_contracts::Claim::input(
            drasi_contracts::Capability::StartingState,
            edge.definition.to.port.clone(),
        ))
    } else {
        claims
    }
}

/// Why `output`, whose producer relays its input's starting state there,
/// gives none: its input reads nothing, or a producer it reads gives none
/// (the matcher's rule, 5.5). `None` when it gives it, relays nothing, or a
/// producer along the relay is not constructed yet: binding that
/// producer's edge checks the relay's subscribers ([`check_relay_subscribers`]).
fn broken_relay(
    graph: &Graph,
    output: &super::super::Endpoint,
    visited: &mut BTreeSet<(ComponentId, PortId)>,
) -> Option<String> {
    use drasi_contracts::{Capability, Site};
    let relay = declared(graph, &output.component)?;
    let input = relay.relations.starting_state_relay(&output.port)?.clone();
    if !visited.insert((output.component.clone(), output.port.clone())) {
        return Some(format!("its input '{input}' reads its own output"));
    }
    let read: Vec<super::super::Endpoint> = graph
        .edges
        .values()
        .filter(|edge| {
            edge.definition.to.component == output.component
                && edge.definition.to.port == input
                && !is_bootstrap_port(graph, &edge.definition.from)
        })
        .map(|edge| edge.definition.from.clone())
        .collect();
    if read.is_empty() {
        return Some(format!("its input '{input}' reads nothing"));
    }
    for upstream in read {
        let declaration = declared(graph, &upstream.component)?;
        let site = Site::Output(upstream.port.clone());
        let claims = declaration.claims();
        // A producer that claims no starting state anywhere gives it on an
        // output with a state lane, as the matcher reads it.
        let mentions = claims
            .provides
            .iter()
            .any(|claim| claim.capability == Capability::StartingState);
        let lane = graph.ids.get(&upstream.component).is_some_and(|index| {
            graph.nodes[*index]
                .descriptor
                .state_port_for(&upstream.port)
                .is_some()
        });
        let gives = if mentions {
            claims.provides(Capability::StartingState, &site)
                && broken_relay(graph, &upstream, visited).is_none()
        } else {
            lane
        };
        if !gives {
            return Some(format!(
                "its input '{input}' reads '{}', which gives none",
                upstream.component
            ));
        }
    }
    None
}

/// When `edge` reaches an input whose starting state its subscriber relays,
/// the subscribers along that relay that require starting state are matched
/// again: an edge into a relay may bind after its subscribers' edges did, and
/// the relay then gives starting state only when this producer does.
fn check_relay_subscribers(
    graph: &Graph,
    edge: &EdgeSnapshot,
    visited: &mut BTreeSet<ComponentId>,
) -> GraphResult<()> {
    let relay_id = &edge.definition.to.component;
    let Some(relay) = declared(graph, relay_id) else {
        return Ok(());
    };
    if !visited.insert(relay_id.clone()) {
        return Ok(());
    }
    let outputs: Vec<PortId> = relay
        .relations
        .relayed_starting_state
        .iter()
        .filter(|(_, input)| **input == edge.definition.to.port)
        .map(|(output, _)| output.clone())
        .collect();
    for downstream in graph.edges.values() {
        if &downstream.definition.from.component != relay_id
            || !outputs.contains(&downstream.definition.from.port)
            || graph
                .observed()
                .relationships
                .get(&downstream.definition)
                .is_none_or(|relationship| relationship.binding != BindingState::Bound)
        {
            continue;
        }
        let Some(reader) = declared(graph, &downstream.definition.to.component) else {
            continue;
        };
        let required = with_requested_state(&reader, &relay, downstream).requires(
            drasi_contracts::Capability::StartingState,
            &drasi_contracts::Site::Input(downstream.definition.to.port.clone()),
        );
        if required {
            if let Some(why) =
                broken_relay(graph, &downstream.definition.from, &mut BTreeSet::new())
            {
                return Err(GraphError::Incompatible {
                    component: relay_id.clone(),
                    phase: FailurePhase::Binding,
                    context: format!(
                        "'{relay_id}' relays the starting state of input '{}' to '{}:{}', which \
                         requires it, but {why}",
                        edge.definition.to.port,
                        downstream.definition.to.component,
                        downstream.definition.to.port,
                    ),
                    source: drasi_contracts::Incompatibility::ProducerOutput {
                        required: drasi_contracts::Capability::StartingState,
                        provided: why,
                    },
                });
            }
        }
        check_relay_subscribers(graph, downstream, visited)?;
    }
    Ok(())
}

pub(super) fn is_bootstrap_port(graph: &Graph, endpoint: &super::super::Endpoint) -> bool {
    graph
        .ids
        .get(&endpoint.component)
        .and_then(|index| {
            graph.nodes[*index]
                .descriptor
                .ports()
                .iter()
                .find(|port| port.id() == &endpoint.port)
        })
        .is_some_and(|port| port.kind() == crate::graph::PortKind::Bootstrap)
}

/// A neighbour's description for a bootstrap relay lookup. A neighbour that
/// is not constructed yet, or is busy, is unknown: its edge is checked when it
/// binds instead.
pub(super) fn neighbour_description(
    graph: &Graph,
    id: &ComponentId,
) -> Option<drasi_contracts::ComponentDescription> {
    let index = *graph.ids.get(id)?;
    graph.components[index].description().ok().flatten()
}

/// The completion a relay's subscribers observe: the completion of the
/// providers on the relay's own bootstrap inputs. `None` while one of them is
/// unknown.
pub(super) fn relayed_completion_of(
    graph: &Graph,
    relay: &ComponentId,
    visited: &mut BTreeSet<ComponentId>,
) -> Option<drasi_contracts::BootstrapCompletionKind> {
    use drasi_contracts::BootstrapCompletionKind;
    if !visited.insert(relay.clone()) {
        return Some(BootstrapCompletionKind::Undeclared);
    }
    let mut upstream = Vec::new();
    for edge in graph.edges.values() {
        if &edge.definition.to.component != relay
            || !is_bootstrap_port(graph, &edge.definition.from)
        {
            continue;
        }
        let producer = neighbour_description(graph, &edge.definition.from.component)?;
        let mut completion = producer
            .bootstrap_output(&edge.definition.from.port)
            .completion;
        if completion == BootstrapCompletionKind::Relayed {
            completion = relayed_completion_of(graph, &edge.definition.from.component, visited)?;
        }
        upstream.push(completion);
    }
    Some(drasi_contracts::relayed_completion(upstream))
}

/// Check a bootstrap edge: the provider's declared output (a relay resolved
/// through its own providers) against the subscriber's bootstrap input and
/// coordination offer. When the subscriber is a source relay, the provider's
/// completion must also be acceptable to every subscriber the source already
/// serves, so a mismatch is found by whichever edge binds last.
pub(super) fn check_bootstrap_edge_compatibility(
    graph: &Graph,
    edge: &EdgeSnapshot,
    mut output: drasi_contracts::BootstrapOutputDescription,
    subscriber: &drasi_contracts::ComponentDescription,
) -> GraphResult<()> {
    use drasi_contracts::{BootstrapCompletionKind, Incompatibility};
    let mut unresolved = false;
    if output.completion == BootstrapCompletionKind::Relayed {
        let mut visited = BTreeSet::new();
        match relayed_completion_of(graph, &edge.definition.from.component, &mut visited) {
            Some(completion) => output.completion = completion,
            // An upstream provider is not constructed yet: its own edge to
            // this relay checks the relay's subscribers when it binds.
            None => {
                unresolved = true;
                output.completion = BootstrapCompletionKind::Durable;
            }
        }
    }
    let input = subscriber.bootstrap_input(&edge.definition.to.port);
    // The source whose namespace the provider serves, by the same rule the
    // Host uses to supply it to each session.
    let subscriber_id = &edge.definition.to.component;
    let served_id = crate::graph::served_source(
        subscriber_id,
        |id| graph.ids.get(id).map(|index| &graph.nodes[*index]),
        graph.edges.values().map(|edge| &edge.definition),
    )
    .map(|(source, _)| source);
    let served_description = served_id
        .as_ref()
        .filter(|id| *id != subscriber_id)
        .and_then(|id| neighbour_description(graph, id));
    let served = match (&served_id, &served_description) {
        (None, _) => drasi_contracts::ServedNamespace::Unavailable,
        (Some(id), _) if id == subscriber_id => {
            drasi_contracts::ServedNamespace::Source(subscriber)
        }
        (Some(_), Some(description)) => drasi_contracts::ServedNamespace::Source(description),
        (Some(_), None) => drasi_contracts::ServedNamespace::Pending,
    };
    let incompatible = |source: Incompatibility, context: String| GraphError::Incompatible {
        component: edge.definition.to.component.clone(),
        phase: FailurePhase::Binding,
        context,
        source,
    };
    let checked = drasi_contracts::check_bootstrap_edge(&output, subscriber, input, served);
    let checked = match (unresolved, checked) {
        (true, Err(Incompatibility::BootstrapCompletion { .. })) => Ok(()),
        (_, checked) => checked,
    };
    checked.map_err(|source| {
        incompatible(
            source,
            format!(
                "bootstrap input '{}:{}' ({input:?}) cannot be connected to bootstrap output \
                 '{}:{}' ({output:?})",
                edge.definition.to.component,
                edge.definition.to.port,
                edge.definition.from.component,
                edge.definition.from.port,
            ),
        )
    })?;
    if !input.is_some_and(|input| input.source_relay) || unresolved {
        return Ok(());
    }
    for downstream in graph.edges.values() {
        if downstream.definition.from.component != edge.definition.to.component
            || graph
                .observed()
                .relationships
                .get(&downstream.definition)
                .is_none_or(|relationship| relationship.binding != BindingState::Bound)
        {
            continue;
        }
        let Some(served) = neighbour_description(graph, &downstream.definition.to.component) else {
            continue;
        };
        if served.local_seed
            || downstream
                .policy
                .initial_state
                .or(served.upstream_initial_state)
                == Some(false)
        {
            continue;
        }
        let Some(lane) = super::super::state_lane::StateLane::for_edge(&graph.snapshot, downstream)
        else {
            continue;
        };
        if subscriber.bootstrap_output(&lane.output.port).completion
            != BootstrapCompletionKind::Relayed
        {
            continue;
        }
        let Some(input) = served.bootstrap_input(&lane.input.port) else {
            continue;
        };
        if !input.accepts.accepts(output.completion) {
            return Err(incompatible(
                Incompatibility::BootstrapCompletion {
                    accepts: input.accepts,
                    completion: output.completion,
                },
                format!(
                    "source '{}' relays bootstrap output '{}:{}' to {:?} input '{}:{}'",
                    edge.definition.to.component,
                    edge.definition.from.component,
                    edge.definition.from.port,
                    input.accepts,
                    downstream.definition.to.component,
                    downstream.definition.to.port,
                ),
            ));
        }
    }
    Ok(())
}

// INVARIANT: relationship; component
#[allow(clippy::expect_used)]
/// Record an edge whose declarations are incompatible: the edge is failed and
/// unbound, and its subscriber node carries the terminal binding failure. Both
/// nodes stay in the graph.
pub(in crate::graph::engine) fn record_incompatible_edge(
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

/// Whether a failure is a declaration mismatch of an edge (cleared when
/// every edge of the component is compatible again).
pub(in crate::graph::engine) fn is_edge_incompatibility(failure: &ComponentFailure) -> bool {
    failure.phase == FailurePhase::Binding
        && matches!(
            failure.cause.underlying(),
            GraphError::Incompatible {
                source: drasi_contracts::Incompatibility::ProducerOutput { .. }
                    | drasi_contracts::Incompatibility::ConnectionReplay
                    | drasi_contracts::Incompatibility::InitialStateUnavailable
                    | drasi_contracts::Incompatibility::SharedInputCutUnavailable
                    | drasi_contracts::Incompatibility::StateTransferUnavailable
                    | drasi_contracts::Incompatibility::BootstrapPairing { .. }
                    | drasi_contracts::Incompatibility::BootstrapCoordinationRequired { .. }
                    | drasi_contracts::Incompatibility::BootstrapNamespace
                    | drasi_contracts::Incompatibility::BootstrapCompletion { .. }
                    | drasi_contracts::Incompatibility::BootstrapIdentity { .. },
                ..
            }
        )
}
