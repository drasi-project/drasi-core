// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bind a producer's ordering rule and input boundary into each subscriber's
//! input progress when an edge is installed.
//!
//! The walk follows the actual data path through stateless relays in both
//! directions from the installed edge: upstream to every producer that
//! originates progress, and downstream to every subscriber that owns handled
//! input progress. It applies to any producer and any subscriber. It runs for
//! every installed edge, so a subscriber added after its producer started is
//! bound as well, and again for a component's edges when it starts, so a
//! replacement instance is bound too.
//!
//! Each path is bound on its own. A subscriber's input progress keeps the
//! producer's own key for the producer's direct edge (the rule's key, or
//! without a rule the producer's numbered stream, which needs no binding) and
//! one [`SourceProgressKey::Path`](crate::computation::v1::SourceProgressKey::Path)
//! entry for each path through stateless relays, holding the producer's
//! positions, or without a rule its own output numbering. A subscriber
//! reached directly and through a relay therefore sees each change once on
//! each path, and each path advances at its own rate; the producer's port
//! view takes the oldest entry.

use super::{ComputationGraph, GraphResult};
use crate::computation::v1::{
    recovery::ProcessingRecovery, ComponentId, ComponentRole, EdgeDefinition, ProducerBoundary,
    QuerySourceProgress, StreamId,
};
use std::{collections::BTreeSet, sync::Arc};

/// A transformer that keeps no state and relays its inputs' progress.
pub(super) fn is_stateless_relay(graph: &ComputationGraph, id: &ComponentId) -> GraphResult<bool> {
    let Some(&index) = graph.ids.get(id) else {
        return Ok(false);
    };
    let node = &graph.nodes[index];
    if node.role != ComponentRole::Transformer
        || ProducerBoundary::of(node) != ProducerBoundary::Relay
    {
        return Ok(false);
    }
    let contract = graph.components[index].recovery_contract()?;
    Ok(matches!(
        contract.processing,
        ProcessingRecovery::Stateless | ProcessingRecovery::StatelessWithWakeup
    ) && contract.committed_progress.is_none()
        && contract.volatile_input_progress.is_none())
}

fn handled_progress(
    graph: &ComputationGraph,
    id: &ComponentId,
) -> GraphResult<Option<Arc<QuerySourceProgress>>> {
    let Some(&index) = graph.ids.get(id) else {
        return Ok(None);
    };
    let contract = graph.components[index].recovery_contract()?;
    Ok(contract
        .committed_progress
        .or(contract.volatile_input_progress))
}

/// The data stream an edge carries; `None` for a bootstrap or unbound port.
fn data_stream(graph: &ComputationGraph, edge: &EdgeDefinition) -> Option<StreamId> {
    if graph.snapshot.is_bootstrap_relationship(edge) {
        return None;
    }
    let index = graph.ids.get(&edge.from.component)?;
    graph.nodes[*index]
        .output_streams
        .get(&edge.from.port)
        .cloned()
}

/// Every producer that originates the progress `from` emits, with the streams
/// between that producer and `from`'s own output.
fn origins(
    graph: &ComputationGraph,
    from: &ComponentId,
    visited: &mut BTreeSet<ComponentId>,
) -> GraphResult<Vec<(ComponentId, Vec<StreamId>)>> {
    if !is_stateless_relay(graph, from)? {
        return Ok(vec![(from.clone(), Vec::new())]);
    }
    if !visited.insert(from.clone()) {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for edge in graph.edges.values() {
        if &edge.definition.to.component != from {
            continue;
        }
        let Some(stream) = data_stream(graph, &edge.definition) else {
            continue;
        };
        for (origin, mut path) in origins(graph, &edge.definition.from.component, visited)? {
            path.push(stream.clone());
            found.push((origin, path));
        }
    }
    Ok(found)
}

/// Every subscriber with handled input progress that `edge` reaches, with the
/// streams from the edge's producer to that subscriber.
fn owners(
    graph: &ComputationGraph,
    edge: &EdgeDefinition,
    stream: StreamId,
    path: Vec<StreamId>,
    visited: &mut BTreeSet<ComponentId>,
    found: &mut Vec<(Arc<QuerySourceProgress>, Vec<StreamId>)>,
) -> GraphResult<()> {
    let mut path = path;
    path.push(stream);
    let to = &edge.to.component;
    if let Some(progress) = handled_progress(graph, to)? {
        found.push((progress, path));
        return Ok(());
    }
    if !is_stateless_relay(graph, to)? || !visited.insert(to.clone()) {
        return Ok(());
    }
    for next in graph.edges.values() {
        if &next.definition.from.component != to {
            continue;
        }
        if let Some(stream) = data_stream(graph, &next.definition) {
            owners(
                graph,
                &next.definition,
                stream,
                path.clone(),
                visited,
                found,
            )?;
        }
    }
    Ok(())
}

/// The route of an edge out of a stateless relay that carries exactly one
/// ruled producer's changes: that producer, its rule, and the streams from
/// its output to the edge's subscriber. Such an edge switches and filters by
/// the producer's positions, and its subscriber keeps a path entry for it.
pub(super) fn relay_route(
    graph: &ComputationGraph,
    edge: &EdgeDefinition,
) -> GraphResult<Option<super::edge_delivery::Route>> {
    if !is_stateless_relay(graph, &edge.from.component)? {
        return Ok(None);
    }
    let Some(stream) = data_stream(graph, edge) else {
        return Ok(None);
    };
    let mut ruled = Vec::new();
    for (producer, mut path) in origins(graph, &edge.from.component, &mut BTreeSet::new())? {
        let Some(&index) = graph.ids.get(&producer) else {
            continue;
        };
        if let Some(policy) = graph.components[index]
            .recovery_contract()?
            .consumer_positions
        {
            path.push(stream.clone());
            ruled.push(super::edge_delivery::Route {
                key: crate::computation::v1::SourceProgressKey::Path {
                    producer: producer.clone(),
                    streams: path.clone(),
                },
                origin: producer,
                policy,
                path,
            });
        }
    }
    Ok(match <[_; 1]>::try_from(ruled) {
        Ok([route]) => Some(route),
        Err(_) => None,
    })
}

pub(super) fn bind_edge(graph: &ComputationGraph, edge: &EdgeDefinition) -> GraphResult<()> {
    let Some(stream) = data_stream(graph, edge) else {
        return Ok(());
    };
    let mut reached = Vec::new();
    owners(
        graph,
        edge,
        stream,
        Vec::new(),
        &mut BTreeSet::new(),
        &mut reached,
    )?;
    if reached.is_empty() {
        return Ok(());
    }
    for (producer, prefix) in origins(graph, &edge.from.component, &mut BTreeSet::new())? {
        let Some(&index) = graph.ids.get(&producer) else {
            continue;
        };
        let policy = graph.components[index]
            .recovery_contract()?
            .consumer_positions;
        let boundary = ProducerBoundary::of(&graph.nodes[index]);
        for (owner, suffix) in &reached {
            let path: Vec<_> = prefix.iter().chain(suffix).cloned().collect();
            // A producer without an ordering rule keeps its direct edges as
            // they are: each is the producer's own numbered stream. Only its
            // paths through stateless relays are bound, so each keeps an
            // entry of its own numbered by the producer.
            if policy.is_none() && path.len() < 2 {
                continue;
            }
            owner
                .bind_input_boundary(&producer, boundary, policy.clone(), path)
                .map_err(|error| {
                    super::topology(format!("invalid input position binding: {error:#}"))
                })?;
        }
    }
    Ok(())
}
