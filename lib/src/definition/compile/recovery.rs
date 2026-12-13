// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component's `recovery` (3.3), checked against the pipes and stores the
//! definition chooses. These are the engine's own rules
//! (`graph/engine/recovery.rs`) that do not depend on what a constructed
//! component declares: a lossy connection on a recovery path, a channel or
//! store that does not survive the failure, a consumer with no data input,
//! and a guarantee no component offers. The rest is asserted when the graph
//! is built.

use std::collections::BTreeSet;

use super::super::{FailureScope, Guarantee, Publication, RoleSection};
use super::Compiler;
use crate::graph::{self as g};

impl Compiler<'_, '_> {
    pub(super) fn recovery(&mut self) {
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.kept {
                continue;
            }
            let (Some(recovery), Some(id)) = (member.entry.recovery.clone(), member.id.clone())
            else {
                continue;
            };
            if !member.valid {
                continue;
            }
            let name = member.name;
            let location = member.location.key("recovery");
            let scope = recovery.failure_scope;
            let survives = scope.map_or(String::new(), |scope| {
                format!(" that survives `{}`", scope_name(scope))
            });
            let store_volatile = self
                .stores
                .get(&member.store)
                .is_none_or(|store| store.volatile);
            let store = member.store.clone();
            let mut issues = Vec::new();
            for (position, guarantee) in recovery.guarantees.iter().enumerate() {
                if *guarantee == Guarantee::CommittedProcessing
                    && member.entry.publication == Some(Publication::NonAtomic)
                {
                    issues.push((
                        location.key("guarantees").index(position),
                        "`committedProcessing` requires `atomicCommit` of the component itself [M1.e]; with `publication: nonAtomic` it publishes its output outside the commit of its state".to_owned(),
                    ));
                }
                if *guarantee == Guarantee::ExternalEffects {
                    issues.push((
                        location.key("guarantees").index(position),
                        "`externalEffects` requires `exactlyOnceDelivery` of the component's destination [M1.g]; no component on this path declares it".to_owned(),
                    ));
                }
            }
            let beyond_acceptance = recovery
                .guarantees
                .iter()
                .any(|guarantee| *guarantee != Guarantee::Acceptance);
            if beyond_acceptance {
                let participants = self.participants(&id);
                if !self
                    .relationships
                    .iter()
                    .any(|edge| edge.definition.to.component == id && self.carries_data(edge))
                {
                    issues.push((
                        location.clone(),
                        format!("`{name}` has no data input, so only `acceptance` applies to it"),
                    ));
                }
                for edge in self.relationships.iter().filter(|edge| {
                    participants.contains(&edge.definition.to.component) && self.carries_data(edge)
                }) {
                    let Some(at) = self.connection_locations.get(&edge.definition) else {
                        continue;
                    };
                    if let Some(problem) = transport(&edge.pipe, scope) {
                        issues.push((
                            at.clone(),
                            format!("the `recovery` of `{name}`{survives} requires `persistence` and `replay` of this connection [M1.f]; {problem}"),
                        ));
                    }
                }
            }
            if recovery
                .guarantees
                .contains(&Guarantee::CommittedProcessing)
                && scope.is_some()
                && store_volatile
            {
                issues.push((
                    location.clone(),
                    format!("`committedProcessing`{survives} requires `persistence` of the store of `{name}` [M1.h]; store `{store}` provides none"),
                ));
            }
            if recovery.guarantees.contains(&Guarantee::Publication) {
                for edge in self
                    .relationships
                    .iter()
                    .filter(|edge| edge.definition.from.component == id)
                {
                    let Some(at) = self.connection_locations.get(&edge.definition) else {
                        continue;
                    };
                    let problem = match &edge.pipe {
                        g::DesiredPipe::Qos(_) | g::DesiredPipe::Retained(_) => {
                            transport(&edge.pipe, scope)
                        }
                        _ => Some("its pipe keeps nothing a restart can publish again".to_owned()),
                    };
                    if let Some(problem) = problem {
                        issues.push((
                            at.clone(),
                            format!("`publication` of `{name}`{survives} requires `persistence` and `replay` of each reader's connection [M1.f]: a `qos` or `retained` pipe that keeps it; {problem}"),
                        ));
                    }
                }
            }
            for (at, message) in issues {
                self.issue(&at, message);
            }
        }
    }

    /// The components whose output reaches `consumer` through data
    /// connections, `consumer` included.
    fn participants(&self, consumer: &g::ComponentId) -> BTreeSet<g::ComponentId> {
        let mut participants = BTreeSet::new();
        let mut pending = vec![consumer.clone()];
        while let Some(id) = pending.pop() {
            if participants.insert(id.clone()) {
                pending.extend(
                    self.relationships
                        .iter()
                        .filter(|edge| {
                            edge.definition.to.component == id && self.carries_data(edge)
                        })
                        .map(|edge| edge.definition.from.component.clone()),
                );
            }
        }
        participants
    }

    /// Whether a connection carries data, not a bootstrap provider's
    /// starting state.
    fn carries_data(&self, edge: &g::DesiredRelationship) -> bool {
        !self.members.iter().any(|member| {
            member.section == RoleSection::BootstrapProviders
                && member.id.as_ref() == Some(&edge.definition.from.component)
        })
    }
}

/// Why a pipe cannot carry a recovery path, as the engine's `transport`
/// decides from the pipe alone.
fn transport(pipe: &g::DesiredPipe, scope: Option<FailureScope>) -> Option<String> {
    let (retention, gap, durable) = match pipe {
        g::DesiredPipe::Broadcast { .. } => {
            return Some("a `broadcast` pipe drops entries when it is full".to_owned())
        }
        g::DesiredPipe::Retained(config) => (config.retention, config.gap_policy, config.durable),
        g::DesiredPipe::Qos(config) => (
            config.definition.retention,
            config.gap_policy,
            config.definition.durable,
        ),
        _ => return None,
    };
    if retention != g::RetentionPolicy::Backpressure {
        return Some("its pipe drops the oldest entries (`retention: pruneOldest`)".to_owned());
    }
    if gap != g::ReplayGapPolicy::Strict {
        return Some(
            "its pipe skips entries it no longer has (`gapPolicy: skipWithNotification`)"
                .to_owned(),
        );
    }
    match scope {
        Some(scope) if !durable => Some(format!(
            "its pipe is kept in a volatile store, which does not survive `{}`",
            scope_name(scope)
        )),
        _ => None,
    }
}

fn scope_name(scope: FailureScope) -> &'static str {
    match scope {
        FailureScope::ProcessRestart => "processRestart",
        FailureScope::PowerLoss => "powerLoss",
        FailureScope::StorageLoss => "storageLoss",
    }
}
