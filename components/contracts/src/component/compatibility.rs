// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The matching rule and the relational rules, as pure functions shared by
//! the three check points: configuration, creation and binding.
//!
//! [`Rule`] names each rule. M1 matches a required capability with the
//! provider it is asked of, in one of three dimensions: a connected
//! producer's output and the connection ([`match_input`]), the resource bound
//! to a slot ([`crate::check_dependency`]), or the scope ([`match_scope`]).
//! R1 refuses a cycle in the activation wait graph ([`wait_cycle`]). The
//! other relational rules are checked where their facts are
//! ([`crate::check_bootstrap_edge`] for R2).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{Capability, Dimension, Incompatibility, InstanceClaims, PortId, Site};

/// A rule of the compatibility check. Every refusal names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Rule {
    /// `restartableOutput` of each data input of a persistent component.
    M1A,
    /// `outputIdentity` of a keyed input.
    M1B,
    /// `exactlyOnceDelivery` of an exactly-once input's connection.
    M1C,
    /// `startingState` of an input with `initialState: true`.
    M1D,
    /// `atomicCommit` under `recovery: committedProcessing`.
    M1E,
    /// `persistence` and `replay` of each connection on a recovery path.
    M1F,
    /// `exactlyOnceDelivery` of a reaction under `recovery: externalEffects`.
    M1G,
    /// `persistence` of the resource bound to a slot.
    M1H,
    /// `stableComponentIds` (and `configurationPersistence`) of the scope.
    M1I,
    /// `reconstructible` of every component in the scope.
    M1J,
    /// `secrets` of the scope.
    M1K,
    /// `identity` of the scope.
    M1L,
    /// `temporaryStorage` of the scope.
    M1M,
    /// `childInstanceIsolation` of the scope.
    M1N,
    /// The activation wait graph has no cycle.
    R1,
    /// Bootstrap pairing.
    R2,
    /// Every name resolves in scope.
    R3,
    /// The transport meets transport requirements.
    R4,
    /// An admitted source is read only through its journal.
    R5,
    /// One qos channel, one setting, one owner.
    R6,
    /// The plugin's own rules.
    R7,
}

impl Rule {
    /// The M1 site of a capability required at an input, asked of the
    /// connected producer's output or of the connection.
    pub fn of_input(capability: Capability) -> Self {
        match capability {
            Capability::RestartableOutput => Self::M1A,
            Capability::OutputIdentity(_) => Self::M1B,
            Capability::ExactlyOnceDelivery => Self::M1C,
            Capability::StartingState => Self::M1D,
            Capability::AtomicCommit => Self::M1E,
            Capability::Replay => Self::M1F,
            Capability::Persistence => Self::M1H,
            capability if capability.is_transport() => Self::R4,
            capability => Self::of_scope(capability),
        }
    }

    /// The M1 site of a capability asked of the scope.
    pub fn of_scope(capability: Capability) -> Self {
        match capability {
            Capability::StableComponentIds | Capability::ConfigurationPersistence => Self::M1I,
            Capability::Reconstructible => Self::M1J,
            Capability::Secrets => Self::M1K,
            Capability::Identity => Self::M1L,
            Capability::TemporaryStorage => Self::M1M,
            Capability::ChildInstanceIsolation => Self::M1N,
            Capability::Persistence => Self::M1H,
            other => Self::of_input(other),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::M1A => "M1.a",
            Self::M1B => "M1.b",
            Self::M1C => "M1.c",
            Self::M1D => "M1.d",
            Self::M1E => "M1.e",
            Self::M1F => "M1.f",
            Self::M1G => "M1.g",
            Self::M1H => "M1.h",
            Self::M1I => "M1.i",
            Self::M1J => "M1.j",
            Self::M1K => "M1.k",
            Self::M1L => "M1.l",
            Self::M1M => "M1.m",
            Self::M1N => "M1.n",
            Self::R1 => "R1",
            Self::R2 => "R2",
            Self::R3 => "R3",
            Self::R4 => "R4",
            Self::R5 => "R5",
            Self::R6 => "R6",
            Self::R7 => "R7",
        })
    }
}

/// What the producer's output provides of the same kind as `required`, as
/// text for a refusal.
fn provided_text(producer: &InstanceClaims, output: &PortId, required: Capability) -> String {
    match required {
        Capability::OutputIdentity(_) | Capability::ExactlyOnceDelivery => {
            producer.output_identity(output).map_or_else(
                || "no output identity".to_owned(),
                |grade| format!("`{}`", Capability::OutputIdentity(grade)),
            )
        }
        Capability::RestartableOutput => match producer.output_identity(output) {
            Some(grade) => format!("only `{}`", Capability::OutputIdentity(grade)),
            None => {
                "no restartable output: it numbers its changes again in each process".to_owned()
            }
        },
        capability => format!("no `{capability}`"),
    }
}

/// Where a connection is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchPoint {
    /// Before anything is stored, and when a component is created.
    Configuration,
    /// When the graph binds the edge.
    Binding,
}

/// Matches what a consumer's input requires of the producer's output and of
/// the connection between them (M1.a to M1.e, R4), with what the connection
/// provides by the connection law ([`crate::connection_provides`]).
///
/// - `restartableOutput` (M1.a): the output provides it, or the connection
///   provides `persistence` (a persistent lossless channel);
/// - `outputIdentity` (M1.b), `startingState` (M1.d) and `atomicCommit`
///   (M1.e): the output provides it;
/// - `exactlyOnceDelivery` (M1.c): the output provides
///   `outputIdentity(durable)` and the connection provides it;
/// - a transport term (R4): the connection provides it.
///
/// `point` says where it is matched. At binding, `startingState` is left
/// to the state lane the graph resolves for the edge, and
/// `restartableOutput` to configuration and creation: the graph's recovery
/// refuses a persistent consumer's first input from a producer it cannot
/// read again.
///
/// # Errors
///
/// Returns the first unmet requirement, in that order.
pub fn match_input(
    producer: &InstanceClaims,
    output: &PortId,
    connection: &BTreeSet<Capability>,
    consumer: &InstanceClaims,
    input: &PortId,
    point: MatchPoint,
) -> Result<(), Incompatibility> {
    let binding = point == MatchPoint::Binding;
    let input_site = Site::Input(input.clone());
    let output_site = Site::Output(output.clone());
    let mut required: Vec<Capability> = consumer.required_at(&input_site).collect();
    required.sort_by_key(|capability| Rule::of_input(*capability));
    required.dedup();
    let refused = |required: Capability| Incompatibility::ProducerOutput {
        required,
        provided: provided_text(producer, output, required),
    };
    for required in required {
        match required {
            Capability::RestartableOutput | Capability::StartingState if binding => {}
            Capability::RestartableOutput
                if !producer.provides(required, &output_site)
                    && !connection.contains(&Capability::Persistence) =>
            {
                return Err(refused(required));
            }
            Capability::ExactlyOnceDelivery => {
                let durable = Capability::OutputIdentity(crate::IdentityGrade::Durable);
                if !producer.provides(durable, &output_site) {
                    return Err(Incompatibility::ProducerOutput {
                        required: durable,
                        provided: provided_text(producer, output, durable),
                    });
                }
                if !connection.contains(&Capability::ExactlyOnceDelivery) {
                    return Err(Incompatibility::ConnectionReplay);
                }
            }
            Capability::OutputIdentity(_)
            | Capability::StartingState
            | Capability::AtomicCommit
            | Capability::Replay
                if !producer.provides(required, &output_site) =>
            {
                return Err(refused(required));
            }
            capability if capability.is_transport() && !connection.contains(&capability) => {
                return Err(Incompatibility::Connection {
                    required: capability,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// The scope capabilities `consumer` requires at its component site that
/// the `environment` of its scope does not provide. `stableComponentIds` is
/// also provided by the component's own authored `id` (`authored_id`).
/// `reconstructible` is asked of every component by a provider of
/// `configurationPersistence`, and provided by every component the
/// configuration can build again (`reconstructible`).
pub fn match_scope(
    consumer: &InstanceClaims,
    environment: &BTreeSet<Capability>,
    authored_id: bool,
    reconstructible: bool,
) -> Vec<Capability> {
    let mut unmet: Vec<Capability> = consumer
        .with_laws()
        .requires
        .iter()
        .filter(|claim| {
            claim.site == Site::Component && claim.capability.dimension() == Dimension::Scope
        })
        .map(|claim| claim.capability)
        .filter(|capability| match capability {
            Capability::StableComponentIds => {
                !authored_id && !environment.contains(&Capability::StableComponentIds)
            }
            Capability::Reconstructible => !reconstructible,
            capability => !environment.contains(capability),
        })
        .collect();
    unmet.sort();
    unmet.dedup();
    unmet
}

/// The capabilities a scope provides, from the claims of the providers in
/// it, with what they imply by the laws of the set (a provider of
/// `configurationPersistence` provides `stableComponentIds` to every
/// component in its scope).
pub fn environment<'a>(
    providers: impl IntoIterator<Item = &'a InstanceClaims>,
) -> BTreeSet<Capability> {
    providers
        .into_iter()
        .flat_map(|claims| crate::provided_closure(&claims.provides))
        .filter(|claim| claim.site == Site::Component)
        .map(|claim| claim.capability)
        .collect()
}

/// Whether the providers of a scope require `reconstructible` of every
/// component in it (a provider of `configurationPersistence` does).
pub fn requires_reconstructible<'a>(
    providers: impl IntoIterator<Item = &'a InstanceClaims>,
) -> bool {
    providers.into_iter().any(|claims| {
        claims
            .with_laws()
            .requires(Capability::Reconstructible, &Site::Component)
    })
}

/// Why one component waits for another before it starts (R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Wait {
    /// A reader with `activation: requiresRunning` waits for its producer to
    /// run.
    RequiresRunning,
    /// A producer with `waitForReaders` waits for its readers to be ready.
    WaitForReaders,
    /// A producer that declares `startsAfterReaders` waits for its readers
    /// to start.
    StartsAfterReaders,
}

impl fmt::Display for Wait {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RequiresRunning => "waits for it to run (`activation: requiresRunning`)",
            Self::WaitForReaders => "waits for its readers to be ready (`waitForReaders`)",
            Self::StartsAfterReaders => {
                "starts only after its readers have started (`startsAfterReaders`)"
            }
        })
    }
}

/// One edge of the activation wait graph: `waiter` waits for `awaited`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WaitEdge<N> {
    /// The component that waits.
    pub waiter: N,
    /// The component it waits for.
    pub awaited: N,
    /// Why it waits.
    pub wait: Wait,
    /// Whether an author wrote the setting that makes it wait (an explicit
    /// `activation` or `waitForReaders`), rather than a default or a
    /// declaration.
    pub explicit: bool,
}

/// A cycle of the activation wait graph (R1), as indices into `edges` in
/// the order they are walked, or `None` when the graph has none. Every
/// component on a cycle waits for itself, so none of them starts.
pub fn wait_cycle<N: Ord + Clone>(edges: &[WaitEdge<N>]) -> Option<Vec<usize>> {
    let mut outgoing: BTreeMap<&N, Vec<usize>> = BTreeMap::new();
    for (index, edge) in edges.iter().enumerate() {
        outgoing.entry(&edge.waiter).or_default().push(index);
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Open,
        Done,
    }
    let mut marks: BTreeMap<&N, Mark> = BTreeMap::new();
    let nodes: BTreeSet<&N> = edges.iter().map(|edge| &edge.waiter).collect();
    for start in nodes {
        if marks.contains_key(start) {
            continue;
        }
        // Iterative depth-first search: the path of edges taken so far and,
        // for each node on it, the next outgoing edge to try.
        let mut path: Vec<usize> = Vec::new();
        let mut stack: Vec<(&N, usize)> = vec![(start, 0)];
        marks.insert(start, Mark::Open);
        while let Some((node, next)) = stack.pop() {
            let edges_out = outgoing.get(node).map(Vec::as_slice).unwrap_or_default();
            let Some(&edge) = edges_out.get(next) else {
                marks.insert(node, Mark::Done);
                path.pop();
                continue;
            };
            stack.push((node, next + 1));
            let target = &edges[edge].awaited;
            match marks.get(target) {
                Some(Mark::Open) => {
                    path.push(edge);
                    let begin = path
                        .iter()
                        .position(|taken| edges[*taken].waiter == *target)
                        .unwrap_or(0);
                    return Some(path[begin..].to_vec());
                }
                Some(Mark::Done) => {}
                None => {
                    marks.insert(target, Mark::Open);
                    path.push(edge);
                    stack.push((target, 0));
                }
            }
        }
    }
    None
}

/// The edge of a wait cycle a refusal is placed at: the first an author
/// wrote, else the first `waitForReaders`, else the first.
pub fn cycle_culprit<N>(edges: &[WaitEdge<N>], cycle: &[usize]) -> Option<usize> {
    cycle
        .iter()
        .copied()
        .find(|index| edges[*index].explicit)
        .or_else(|| {
            cycle
                .iter()
                .copied()
                .find(|index| edges[*index].wait == Wait::WaitForReaders)
        })
        .or_else(|| cycle.first().copied())
}

#[cfg(test)]
mod tests;
