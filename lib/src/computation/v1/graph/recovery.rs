// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use drasi_core::interface::{FailureSurvival, StorageDurability};

use super::*;
use crate::computation::v1::{
    recovery::ProcessingRecovery, ComponentRecovery, ProducerBoundary, QosChannel,
    RecoveryGuarantee, RecoveryIncompatibility, RecoveryIssue, RecoveryParticipant,
    RecoveryPathReport, RecoveryRequirement, ReplayGapPolicy, RetainedStoreResource,
    RetentionPolicy, StreamId,
};

#[derive(Clone, Default)]
struct Coverage {
    until: BTreeSet<ComponentId>,
    handoff: bool,
}

pub(super) fn participants<'a>(
    consumer: &ComponentId,
    connections: impl Iterator<Item = (&'a ComponentId, &'a ComponentId)>,
) -> BTreeSet<ComponentId> {
    let mut incoming: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (from, to) in connections {
        incoming.entry(to).or_default().push(from);
    }
    let mut participants = BTreeSet::new();
    let mut pending = vec![consumer.clone()];
    while let Some(id) = pending.pop() {
        if participants.insert(id.clone()) {
            pending.extend(
                incoming
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(|id| (*id).clone()),
            );
        }
    }
    participants
}

fn issue(
    report: &mut RecoveryPathReport,
    participant: RecoveryParticipant,
    guarantee: RecoveryGuarantee,
    reason: RecoveryIncompatibility,
) {
    report.issues.push(RecoveryIssue {
        participant,
        guarantee,
        reason,
    });
}

fn survival(
    report: &mut RecoveryPathReport,
    participant: RecoveryParticipant,
    guarantee: RecoveryGuarantee,
    durability: StorageDurability,
) -> bool {
    let actual = report.requirement.scope.survives(durability);
    if actual == FailureSurvival::Guaranteed {
        true
    } else {
        issue(
            report,
            participant,
            guarantee,
            RecoveryIncompatibility::StorageSurvival { actual },
        );
        false
    }
}

fn transport(
    edge: &EdgeSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<Option<StorageDurability>, RecoveryIncompatibility> {
    match &edge.pipe {
        DesiredPipe::Bounded { .. } | DesiredPipe::ByteBounded(_) => Ok(None),
        DesiredPipe::Ranked(config) if config.drop_when_full => {
            Err(RecoveryIncompatibility::LossyDelivery)
        }
        DesiredPipe::Ranked(_) => Ok(None),
        DesiredPipe::Broadcast { .. } => Err(RecoveryIncompatibility::LossyDelivery),
        DesiredPipe::Retained(config) => {
            if config.retention != RetentionPolicy::Backpressure
                || config.gap_policy != ReplayGapPolicy::Strict
            {
                return Err(RecoveryIncompatibility::LossyDelivery);
            }
            let store = resources
                .get(&config.resource)
                .and_then(|resource| resource.get::<RetainedStoreResource>().ok())
                .ok_or(RecoveryIncompatibility::UnknownTransport)?;
            if store.0.capacity() != config.capacity
                || store.0.retention_policy() != config.retention
                || store.0.durable() != config.durable
            {
                return Err(RecoveryIncompatibility::UnknownTransport);
            }
            Ok(Some(store.0.durability()))
        }
        DesiredPipe::Qos(config) => {
            if config.definition.retention != RetentionPolicy::Backpressure
                || config.gap_policy != ReplayGapPolicy::Strict
            {
                return Err(RecoveryIncompatibility::LossyDelivery);
            }
            let channel = resources
                .get(&config.resource)
                .and_then(|resource| resource.get::<QosChannel>().ok())
                .ok_or(RecoveryIncompatibility::UnknownTransport)?;
            if !channel.matches_definition(config) {
                return Err(RecoveryIncompatibility::UnknownTransport);
            }
            Ok(Some(channel.durability()))
        }
        DesiredPipe::External { .. } => Err(RecoveryIncompatibility::UnknownTransport),
    }
}

/// A transformer that keeps no state and relays its inputs' progress, as the
/// graph's position binding sees it (`position_binding::is_stateless_relay`).
fn is_stateless_relay(node: &NodeSnapshot, contract: &ComponentRecovery) -> bool {
    node.role == ComponentRole::Transformer
        && ProducerBoundary::of(node) == ProducerBoundary::Relay
        && matches!(
            contract.processing,
            ProcessingRecovery::Stateless | ProcessingRecovery::StatelessWithWakeup
        )
        && contract.committed_progress.is_none()
        && contract.volatile_input_progress.is_none()
}

/// The input entries a ruled `producer` gives each component it reaches
/// directly or through stateless relays: the streams from the producer's
/// output to that component, with the number of paths that carry them. A
/// subscriber keeps the producer's rule key for every direct path (one
/// stream) and a separate path entry for each longer one.
fn relayed_entries(
    snapshot: &GraphSnapshot,
    nodes: &BTreeMap<ComponentId, &NodeSnapshot>,
    contracts: &BTreeMap<ComponentId, ComponentRecovery>,
    producer: &ComponentId,
    order: &[ComponentId],
) -> BTreeMap<ComponentId, BTreeMap<Vec<StreamId>, usize>> {
    let mut reached: BTreeMap<ComponentId, BTreeMap<Vec<StreamId>, usize>> = BTreeMap::new();
    for upstream in order {
        let Some(node) = nodes.get(upstream) else {
            continue;
        };
        let carried: Vec<(Vec<StreamId>, usize)> = if upstream == producer {
            vec![(Vec::new(), 1)]
        } else if contracts
            .get(upstream)
            .is_some_and(|contract| is_stateless_relay(node, contract))
        {
            reached
                .get(upstream)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(path, count)| (path.clone(), *count))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            continue;
        };
        for edge in snapshot.edges.iter().filter(|edge| {
            &edge.definition.from.component == upstream
                && !snapshot.is_bootstrap_relationship(&edge.definition)
        }) {
            let Some(stream) = node.output_streams.get(&edge.definition.from.port) else {
                continue;
            };
            let next = reached
                .entry(edge.definition.to.component.clone())
                .or_default();
            for (path, count) in &carried {
                let mut path = path.clone();
                path.push(stream.clone());
                let entry = next.entry(path).or_default();
                *entry = entry.saturating_add(*count);
            }
        }
    }
    reached
}

/// Whether each of a subscriber's `count` paths from a ruled producer keeps
/// an entry of its own: at most one direct path, which keeps the rule's key,
/// and every other path through stateless relays with distinct streams.
fn separate_entries(entries: &BTreeMap<Vec<StreamId>, usize>, count: usize) -> bool {
    let direct: usize = entries
        .iter()
        .filter(|(path, _)| path.len() == 1)
        .map(|(_, paths)| *paths)
        .sum();
    let relayed: Vec<usize> = entries
        .iter()
        .filter(|(path, _)| path.len() > 1)
        .map(|(_, paths)| *paths)
        .collect();
    direct <= 1 && relayed.iter().all(|paths| *paths == 1) && direct + relayed.len() == count
}

pub(super) fn assess(
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
    contracts: &BTreeMap<ComponentId, ComponentRecovery>,
    requirement: &RecoveryRequirement,
) -> RecoveryPathReport {
    let mut report = RecoveryPathReport {
        graph_id: snapshot.id.clone(),
        revision: snapshot.revision,
        requirement: requirement.clone(),
        participants: participants(&requirement.consumer, snapshot.data_connections()),
        issues: Vec::new(),
    };
    let nodes: BTreeMap<_, _> = snapshot
        .nodes
        .iter()
        .map(|node| (node.descriptor.id().clone(), node))
        .collect();
    let mut incoming: BTreeMap<ComponentId, BTreeSet<ComponentId>> = BTreeMap::new();
    let mut outgoing: BTreeMap<ComponentId, BTreeSet<ComponentId>> = BTreeMap::new();
    for (from, to) in snapshot.data_connections() {
        incoming.entry(to.clone()).or_default().insert(from.clone());
        outgoing.entry(from.clone()).or_default().insert(to.clone());
    }
    if requirement.guarantees.is_empty() {
        issue(
            &mut report,
            RecoveryParticipant::Component(requirement.consumer.clone()),
            RecoveryGuarantee::Acceptance,
            RecoveryIncompatibility::EmptyRequirement,
        );
        return report;
    }
    let mut indegree: BTreeMap<_, _> = report
        .participants
        .iter()
        .map(|id| (id.clone(), incoming.get(id).map_or(0, BTreeSet::len)))
        .collect();
    let mut ready: VecDeque<_> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::new();
    while let Some(id) = ready.pop_front() {
        for next in outgoing.get(&id).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(next) {
                *degree -= 1;
                if *degree == 0 {
                    ready.push_back(next.clone());
                }
            }
        }
        order.push(id);
    }
    for guarantee in &requirement.guarantees {
        if order.len() != report.participants.len() {
            issue(
                &mut report,
                RecoveryParticipant::Component(requirement.consumer.clone()),
                *guarantee,
                RecoveryIncompatibility::CyclicPath,
            );
            continue;
        }
        let mut covered: BTreeMap<ComponentId, Coverage> = BTreeMap::new();
        for id in &order {
            let participant = RecoveryParticipant::Component(id.clone());
            let Some(node) = nodes.get(id) else {
                issue(
                    &mut report,
                    participant,
                    *guarantee,
                    RecoveryIncompatibility::UnknownComponent,
                );
                continue;
            };
            let unknown = ComponentRecovery::default();
            let contract = contracts.get(id).unwrap_or(&unknown);
            let predecessors = incoming.get(id);
            if predecessors.is_none_or(BTreeSet::is_empty) {
                let admitted = match contract.admission {
                    Some(durability) => {
                        survival(&mut report, participant.clone(), *guarantee, durability)
                    }
                    None => {
                        issue(
                            &mut report,
                            participant.clone(),
                            *guarantee,
                            RecoveryIncompatibility::UnknownAdmission,
                        );
                        false
                    }
                };
                let mut coverage = Coverage::default();
                if *guarantee == RecoveryGuarantee::Acceptance {
                    covered.insert(id.clone(), coverage);
                    continue;
                }
                if id == &requirement.consumer {
                    issue(
                        &mut report,
                        participant.clone(),
                        *guarantee,
                        RecoveryIncompatibility::NoDataInput,
                    );
                }
                if admitted {
                    let view = contract.replay_progress.as_ref().filter(|view| {
                        view.is_port_view()
                            && view.component_id() == id
                            && view.graph_id() == snapshot.id.as_ref()
                    });
                    if view.is_some() {
                        // The producer's port view holds its history for every
                        // subscriber on its paths that saves its input
                        // progress atomically, and keeps one entry for each
                        // of those paths.
                        let mut paths = BTreeMap::from([(id.clone(), 1usize)]);
                        for upstream in &order {
                            let count = paths.get(upstream).copied().unwrap_or(0);
                            for (from, to) in snapshot.data_connections() {
                                if from == upstream {
                                    let next = paths.entry(to.clone()).or_default();
                                    *next = next.saturating_add(count);
                                }
                            }
                        }
                        let entries = contract
                            .consumer_positions
                            .is_some()
                            .then(|| relayed_entries(snapshot, &nodes, contracts, id, &order));
                        let separate = |candidate: &ComponentId, count: usize| {
                            entries
                                .as_ref()
                                .and_then(|entries| entries.get(candidate))
                                .is_some_and(|entries| separate_entries(entries, count))
                        };
                        for candidate in order.iter().filter(|candidate| *candidate != id) {
                            let Some(member) = contracts.get(candidate) else {
                                continue;
                            };
                            let saves = matches!(member.processing, ProcessingRecovery::Atomic(_))
                                && member.committed_progress.as_ref().is_some_and(|progress| {
                                    progress.component_id() == candidate
                                        && progress.graph_id() == snapshot.id.as_ref()
                                });
                            let count = paths.get(candidate).copied().unwrap_or(0);
                            let unambiguous = count == 1 || count > 1 && separate(candidate, count);
                            if unambiguous && saves {
                                coverage.until.insert(candidate.clone());
                            } else if !unambiguous
                                && count > 1
                                && candidate == &requirement.consumer
                            {
                                issue(
                                    &mut report,
                                    participant.clone(),
                                    *guarantee,
                                    RecoveryIncompatibility::AmbiguousReplayPath,
                                );
                            }
                        }
                    } else if contract.replay_until.is_some() {
                        issue(
                            &mut report,
                            participant.clone(),
                            *guarantee,
                            RecoveryIncompatibility::MismatchedProgressResource,
                        );
                    }
                    coverage.handoff = contract.publication.is_some_and(|storage| {
                        requirement.scope.survives(storage) == FailureSurvival::Guaranteed
                    });
                }
                covered.insert(id.clone(), coverage);
                continue;
            }
            if *guarantee == RecoveryGuarantee::Acceptance {
                continue;
            }
            let mut inherited: Option<BTreeSet<ComponentId>> = None;
            let mut all_inputs = true;
            for producer in predecessors.into_iter().flatten() {
                let mut previous = covered.get(producer).cloned().unwrap_or_default();
                previous.until.retain(|consumer| {
                    let mut upstream = vec![consumer.clone()];
                    let mut seen = BTreeSet::new();
                    while let Some(candidate) = upstream.pop() {
                        if &candidate == id {
                            return true;
                        }
                        if seen.insert(candidate.clone()) {
                            upstream
                                .extend(incoming.get(&candidate).into_iter().flatten().cloned());
                        }
                    }
                    false
                });
                inherited = Some(match inherited {
                    None => previous.until.clone(),
                    Some(previous_inputs) => previous_inputs
                        .intersection(&previous.until)
                        .cloned()
                        .collect(),
                });
                let edges: Vec<_> = snapshot
                    .edges
                    .iter()
                    .filter(|edge| {
                        &edge.definition.from.component == producer
                            && &edge.definition.to.component == id
                    })
                    .collect();
                let subscription = snapshot
                    .subscriptions
                    .iter()
                    .any(|(from, to)| from == producer && to == id);
                if subscription || edges.is_empty() {
                    issue(
                        &mut report,
                        RecoveryParticipant::Subscription {
                            producer: producer.clone(),
                            consumer: id.clone(),
                        },
                        *guarantee,
                        RecoveryIncompatibility::UnknownSubscription,
                    );
                    all_inputs = false;
                }
                for edge in edges {
                    let edge_participant = RecoveryParticipant::Connection(edge.definition.clone());
                    let stored = match transport(edge, resources) {
                        Ok(stored) => stored,
                        Err(reason) => {
                            issue(&mut report, edge_participant, *guarantee, reason);
                            all_inputs = false;
                            continue;
                        }
                    };
                    let protected = !previous.until.is_empty()
                        || previous.handoff
                            && stored.is_some_and(|storage| {
                                requirement.scope.survives(storage) == FailureSurvival::Guaranteed
                            });
                    if !protected {
                        issue(
                            &mut report,
                            edge_participant,
                            *guarantee,
                            RecoveryIncompatibility::MissingReplayBoundary,
                        );
                        all_inputs = false;
                    }
                }
            }
            let mut continuation = inherited.unwrap_or_default();
            continuation.remove(id);
            let handoff = match contract.processing {
                ProcessingRecovery::Stateless => all_inputs,
                ProcessingRecovery::StatelessWithWakeup => {
                    issue(
                        &mut report,
                        participant.clone(),
                        *guarantee,
                        RecoveryIncompatibility::UntrackedWakeupState,
                    );
                    continuation.clear();
                    false
                }
                ProcessingRecovery::Atomic(storage) => {
                    if !continuation.is_empty() {
                        issue(
                            &mut report,
                            participant.clone(),
                            *guarantee,
                            RecoveryIncompatibility::ReplayConsumerWithoutAtomicProgress,
                        );
                        continuation.clear();
                    }
                    survival(&mut report, participant.clone(), *guarantee, storage)
                        && contract.publication.is_some_and(|storage| {
                            requirement.scope.survives(storage) == FailureSurvival::Guaranteed
                        })
                }
                ProcessingRecovery::Unknown if node.role == ComponentRole::Sink => {
                    if node.completion != Some(SinkCompletion::Handled) {
                        issue(
                            &mut report,
                            participant.clone(),
                            *guarantee,
                            RecoveryIncompatibility::UnhandledAcceptance,
                        );
                    }
                    false
                }
                ProcessingRecovery::Unknown => {
                    issue(
                        &mut report,
                        participant.clone(),
                        *guarantee,
                        RecoveryIncompatibility::UnknownProcessing,
                    );
                    continuation.clear();
                    false
                }
            };
            if id == &requirement.consumer {
                let reason = match guarantee {
                    RecoveryGuarantee::CommittedProcessing
                        if !matches!(contract.processing, ProcessingRecovery::Atomic(_)) =>
                    {
                        Some(RecoveryIncompatibility::NonAtomicProcessing)
                    }
                    RecoveryGuarantee::Publication if contract.publication.is_none() => {
                        Some(RecoveryIncompatibility::MissingPublication)
                    }
                    RecoveryGuarantee::ExternalEffects => {
                        Some(RecoveryIncompatibility::MissingExternalEffectContract)
                    }
                    _ => None,
                };
                if let Some(reason) = reason {
                    issue(&mut report, participant.clone(), *guarantee, reason);
                }
                if *guarantee == RecoveryGuarantee::Publication {
                    for edge in snapshot
                        .unbound_relationships
                        .iter()
                        .filter(|edge| edge.definition.from.component == *id)
                    {
                        issue(
                            &mut report,
                            RecoveryParticipant::Connection(edge.definition.clone()),
                            *guarantee,
                            RecoveryIncompatibility::MissingPublication,
                        );
                    }
                    for edge in snapshot
                        .edges
                        .iter()
                        .filter(|edge| edge.definition.from.component == *id)
                    {
                        let participant = RecoveryParticipant::Connection(edge.definition.clone());
                        match transport(edge, resources) {
                            Ok(Some(storage)) => {
                                survival(&mut report, participant, *guarantee, storage);
                            }
                            Ok(None) => issue(
                                &mut report,
                                participant,
                                *guarantee,
                                RecoveryIncompatibility::MissingPublication,
                            ),
                            Err(reason) => issue(&mut report, participant, *guarantee, reason),
                        }
                    }
                    for (producer, consumer) in snapshot
                        .subscriptions
                        .iter()
                        .filter(|(producer, _)| producer == id)
                    {
                        issue(
                            &mut report,
                            RecoveryParticipant::Subscription {
                                producer: producer.clone(),
                                consumer: consumer.clone(),
                            },
                            *guarantee,
                            RecoveryIncompatibility::UnknownSubscription,
                        );
                    }
                }
            }
            covered.insert(
                id.clone(),
                Coverage {
                    until: continuation,
                    handoff,
                },
            );
        }
    }
    report
}
