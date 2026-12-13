// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Evaluation of a placement proposal.
//!
//! The graph posts the row of its `placement-proposal` query whenever it
//! changes: the optimizer's answer together with the capacities and policy
//! decisions it was computed from. [`evaluate`] decides what that proposal
//! means for the saved plan. It is a pure function of the proposal and the
//! database state read under the fleet lock; `db::submit` applies its verdict.

use crate::number;
use gpu_contracts::{
    planning::{self, Facts},
    policy::{self, Assessment},
    Assignment, Capacity, Configuration, FleetState,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Summary of a decision that records an infeasible placement model.
pub const INFEASIBLE: &str =
    "No complete assignment satisfies resources, compatibility, policy and VM separation";

/// One replica's GPU in an optimizer solution.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Placement {
    pub workload_id: Uuid,
    #[serde(deserialize_with = "number::unsigned")]
    pub replica_index: u32,
    pub gpu_id: Uuid,
}

/// What a GPU can take, as the graph observed it when the solver ran.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Observed {
    pub gpu_id: Uuid,
    #[serde(default, deserialize_with = "number::or_default")]
    pub eligible: bool,
    #[serde(default, deserialize_with = "number::amount")]
    pub memory_mib: u32,
    #[serde(default, deserialize_with = "number::amount")]
    pub compute_units: u32,
}

/// The body of `POST /internal/placement-proposals`. Keys it does not name
/// are ignored.
#[derive(Clone, Debug, Deserialize)]
pub struct Proposal {
    /// The optimizer's status: `optimal`, `infeasible`, `unbounded`, `limit`
    /// or `error`.
    pub status: String,
    /// The solver's own text for a status other than `optimal`.
    #[serde(default, deserialize_with = "number::or_default")]
    pub detail: String,
    /// The optimizer's signature of its inputs.
    #[serde(default, deserialize_with = "number::or_default")]
    pub scheduling_signature: String,
    /// The `fleet_state.config_revision` the solver solved against.
    #[serde(deserialize_with = "number::unsigned")]
    pub config_revision: u64,
    /// The `fleet_state.plan_version` the solver solved against.
    #[serde(deserialize_with = "number::unsigned")]
    pub plan_version: u64,
    #[serde(default, deserialize_with = "number::or_default")]
    pub assignments: Vec<Placement>,
    #[serde(default, deserialize_with = "number::or_default")]
    pub capacities: Vec<Observed>,
    #[serde(default, deserialize_with = "number::or_default")]
    pub policy: Vec<policy::Decision>,
}

impl Proposal {
    /// Parses a request body.
    pub fn parse(body: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(body)
    }
}

/// What the service answers for a proposal: the `outcome` of the response.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// The solver solved an older configuration or plan.
    Superseded,
    /// The proposal is not yet consistent with the configuration.
    Waiting,
    /// The saved plan already is this solution.
    Current,
    /// A new plan version was saved.
    Committed,
    /// No complete plan exists; the saved plan stays.
    Infeasible,
    /// The solver could not tell; the saved plan stays.
    Unknown,
}

/// The `stage` column of a decision.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Committed,
    Diagnostic,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Committed => "committed",
            Self::Diagnostic => "diagnostic",
        }
    }
}

/// The `outcome` column of a decision: what the solver found.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Solution {
    Feasible,
    Infeasible,
    Unknown,
}

impl Solution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feasible => "feasible",
            Self::Infeasible => "infeasible",
            Self::Unknown => "unknown",
        }
    }
}

/// A `placement_decisions` row to record, with its moves. The database layer
/// gives it an identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub stage: Stage,
    pub solution: Solution,
    /// The plan version this decision saved; set for committed decisions.
    pub plan_version: Option<u64>,
    pub config_revision: u64,
    pub scheduling_signature: String,
    pub summary: String,
    pub reason_codes: Vec<String>,
    /// Movement and memory facts; set for plans the optimizer produced.
    pub facts: Option<Facts>,
}

impl Decision {
    /// The decision of a plan a scenario brings with it.
    pub fn scenario(name: &str, plan_version: u64, config_revision: u64) -> Self {
        Self {
            stage: Stage::Committed,
            solution: Solution::Feasible,
            plan_version: Some(plan_version),
            config_revision,
            scheduling_signature: String::new(),
            summary: format!("Plan v{plan_version} was loaded with the {name} scenario."),
            reason_codes: vec!["fixture-setup".into()],
            facts: None,
        }
    }

    /// The kind of the timeline event that reports this decision.
    pub fn event_kind(&self) -> &'static str {
        match (self.stage, self.solution) {
            (Stage::Committed, _) => "committed",
            (Stage::Diagnostic, Solution::Infeasible) => "infeasible",
            (Stage::Diagnostic, _) => "solver-unknown",
        }
    }
}

/// The most recent `placement_decisions` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latest {
    pub decision_id: Uuid,
    pub stage: String,
    pub solution: String,
    pub config_revision: u64,
    pub scheduling_signature: String,
}

impl Latest {
    /// Whether this row already records `decision`. Every change of the plan
    /// version records a decision, so a row that is still the most recent was
    /// recorded against the current plan version.
    fn records(&self, decision: &Decision) -> bool {
        self.stage == decision.stage.as_str()
            && self.solution == decision.solution.as_str()
            && self.config_revision == decision.config_revision
            && self.scheduling_signature == decision.scheduling_signature
    }
}

/// What to do about a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Record nothing: the solver solved an older configuration or plan.
    Superseded,
    /// Record nothing: the proposal is not consistent with the configuration
    /// yet. A later proposal will be; the text says what is missing.
    Waiting(String),
    /// Record nothing: the saved plan is this solution, committed against
    /// this configuration revision.
    Current,
    /// Record nothing: the most recent decision already is this one.
    Recorded { outcome: Outcome, decision_id: Uuid },
    /// Save `assignments` as the next plan version and record `decision`.
    Commit {
        assignments: Vec<Assignment>,
        decision: Decision,
    },
    /// Record `decision`; the saved plan stays.
    Record {
        outcome: Outcome,
        decision: Decision,
    },
}

impl Verdict {
    pub fn outcome(&self) -> Outcome {
        match self {
            Self::Superseded => Outcome::Superseded,
            Self::Waiting(_) => Outcome::Waiting,
            Self::Current => Outcome::Current,
            Self::Commit { .. } => Outcome::Committed,
            Self::Recorded { outcome, .. } | Self::Record { outcome, .. } => *outcome,
        }
    }
}

/// One capacity per configured GPU. A GPU the proposal does not describe
/// takes nothing.
fn capacities(config: &Configuration, observed: &[Observed]) -> BTreeMap<Uuid, Capacity> {
    let observed: BTreeMap<_, _> = observed.iter().map(|row| (row.gpu_id, row)).collect();
    config
        .gpus
        .keys()
        .map(|gpu_id| {
            let row = observed.get(gpu_id);
            (
                *gpu_id,
                Capacity {
                    gpu_id: *gpu_id,
                    eligible: row.is_some_and(|row| row.eligible),
                    memory_mib: row.map_or(0, |row| row.memory_mib),
                    compute_units: row.map_or(0, |row| row.compute_units),
                },
            )
        })
        .collect()
}

/// Decides what `proposal` means for the saved plan.
///
/// `config`, `fleet`, `saved` (the `gpu_plan_assignments` rows) and `latest`
/// (the most recent decision) are one consistent read of the database.
pub fn evaluate(
    config: &Configuration,
    fleet: &FleetState,
    saved: &[Assignment],
    latest: Option<&Latest>,
    proposal: &Proposal,
) -> Verdict {
    if proposal.config_revision != fleet.config_revision
        || proposal.plan_version != fleet.plan_version
    {
        return Verdict::Superseded;
    }
    let assessment = match Assessment::from_decisions(config, &proposal.policy) {
        Ok(assessment) => assessment,
        Err(error) => {
            return Verdict::Waiting(format!("policy decisions are not current: {error:#}"))
        }
    };
    let capacities = capacities(config, &proposal.capacities);
    let decision = |stage, solution, reason: &str, summary: String| Decision {
        stage,
        solution,
        plan_version: None,
        config_revision: fleet.config_revision,
        scheduling_signature: proposal.scheduling_signature.clone(),
        summary,
        reason_codes: vec![reason.into()],
        facts: None,
    };
    let record = |outcome, decision: Decision| match latest {
        Some(latest) if latest.records(&decision) => Verdict::Recorded {
            outcome,
            decision_id: latest.decision_id,
        },
        _ => Verdict::Record { outcome, decision },
    };
    match proposal.status.as_str() {
        "optimal" => {}
        "infeasible" => {
            return record(
                Outcome::Infeasible,
                decision(
                    Stage::Diagnostic,
                    Solution::Infeasible,
                    "no-complete-plan",
                    INFEASIBLE.into(),
                ),
            )
        }
        other => {
            let summary = if proposal.detail.trim().is_empty() {
                format!("solver status {other}")
            } else {
                proposal.detail.clone()
            };
            return record(
                Outcome::Unknown,
                decision(
                    Stage::Diagnostic,
                    Solution::Unknown,
                    "solver-unknown",
                    summary,
                ),
            );
        }
    }

    let required: usize = config
        .workloads
        .values()
        .map(|workload| workload.replicas as usize)
        .sum();
    if proposal.assignments.len() != required {
        return Verdict::Waiting(format!(
            "the solution places {} replicas and the configuration asks for {required}",
            proposal.assignments.len()
        ));
    }
    // The solver reads the configuration and its stamps through different
    // inputs, so for a moment it can stamp an answer for rows the database no
    // longer has. Its next answer follows.
    let mut assignments = Vec::with_capacity(required);
    for placement in &proposal.assignments {
        let Some(workload) = config.workloads.get(&placement.workload_id) else {
            return Verdict::Waiting(format!(
                "the solution places workload {}, which the configuration does not have",
                placement.workload_id
            ));
        };
        if !config.gpus.contains_key(&placement.gpu_id) {
            return Verdict::Waiting(format!(
                "the solution uses GPU {}, which the configuration does not have",
                placement.gpu_id
            ));
        }
        assignments.push(Assignment::new(
            workload,
            placement.replica_index,
            placement.gpu_id,
        ));
    }
    assignments.sort();
    let mut previous = saved.to_vec();
    previous.sort();
    if assignments == previous && fleet.plan_config_revision == fleet.config_revision {
        return Verdict::Current;
    }
    let facts = match planning::plan(config, &assessment, &capacities, saved, &assignments) {
        Ok(facts) => facts,
        Err(error) => {
            return Verdict::Waiting(format!(
                "the solution is not valid for the current inputs: {error:#}"
            ))
        }
    };
    let Some(version) = fleet.plan_version.checked_add(1) else {
        return Verdict::Waiting("the plan version is exhausted".into());
    };
    let summary = format!(
        "Plan v{version} places {} replicas: {} existing replicas moved and {} new replicas placed.",
        assignments.len(),
        facts.moved_replicas,
        facts.new_replicas
    );
    Verdict::Commit {
        assignments,
        decision: Decision {
            stage: Stage::Committed,
            solution: Solution::Feasible,
            plan_version: Some(version),
            config_revision: fleet.config_revision,
            scheduling_signature: proposal.scheduling_signature.clone(),
            summary,
            reason_codes: vec!["scheduling-input-changed".into()],
            facts: Some(facts),
        },
    }
}

#[cfg(test)]
mod tests;
