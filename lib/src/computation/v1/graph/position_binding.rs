// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{topology, GraphResult, GraphSnapshot};
use crate::computation::v1::{ComponentId, InputPositionPolicy, QuerySourceProgress};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

/// Bind a producer's position policy into the input progress of each target
/// owner, along the actual data path from the producer through stateless
/// relays. Kept for binding each subscriber's ordering rule when its edge
/// connects; nothing binds it yet.
#[allow(dead_code)]
pub(super) fn bind_positions(
    producer: &ComponentId,
    policy: Option<Arc<InputPositionPolicy>>,
    owners: &BTreeMap<ComponentId, Arc<QuerySourceProgress>>,
    snapshot: &GraphSnapshot,
) -> GraphResult<()> {
    let boundary = super::super::ProducerBoundary::of(
        snapshot
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == producer)
            .ok_or_else(|| topology("input replay producer is not declared"))?,
    );
    let mut reached = BTreeSet::new();
    let mut visited = BTreeSet::from([producer.clone()]);
    let mut pending = VecDeque::from([(producer.clone(), Vec::new())]);
    while let Some((from, path)) = pending.pop_front() {
        let node = snapshot
            .nodes
            .iter()
            .find(|node| node.descriptor.id() == &from)
            .ok_or_else(|| topology("input replay path has no actual producer"))?;
        for edge in snapshot.edges.iter().filter(|edge| {
            edge.definition.from.component == from
                && !snapshot.is_bootstrap_relationship(&edge.definition)
        }) {
            let stream = node
                .output_streams
                .get(&edge.definition.from.port)
                .ok_or_else(|| topology("input replay path has no bound producer stream"))?;
            let mut next = path.clone();
            next.push(stream.clone());
            let subscriber = &edge.definition.to.component;
            if let Some(owner) = owners.get(subscriber) {
                if !reached.insert(subscriber.clone()) {
                    return Err(topology("input replay owner has multiple producer paths"));
                }
                owner
                    .bind_input_boundary(producer, boundary, policy.clone(), next)
                    .map_err(|error| {
                        topology(format!("invalid input replay position binding: {error:#}"))
                    })?;
            } else {
                if !visited.insert(subscriber.clone()) {
                    return Err(topology("input replay producer path is ambiguous"));
                }
                pending.push_back((subscriber.clone(), next));
            }
        }
    }
    if reached.len() != owners.len() {
        return Err(topology(
            "input replay policies require actual bound data paths to every subscriber",
        ));
    }
    Ok(())
}
