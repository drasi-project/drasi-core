// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use anyhow::{Context, Result};
use gpu_contracts::{
    fixtures::{self, baseline_capacities},
    planning::{ReplicaMove, MOVED, NEW_REPLICA},
    policy::reference_decisions,
    Gpu, Workload, FLEET_ID,
};
use serde_json::json;

const BUNDLE: &str = "sha256:test-bundle";

/// A database state: a scenario as `db::load_scenario` leaves it.
struct Fleet {
    config: Configuration,
    state: FleetState,
    saved: Vec<Assignment>,
}

impl Fleet {
    fn load(name: &str) -> Result<Self> {
        let fixture = fixtures::load(name)?;
        Ok(Self {
            config: fixture.configuration,
            state: FleetState {
                fleet_id: FLEET_ID.into(),
                scenario: name.into(),
                config_revision: 15,
                plan_version: 1,
                plan_decision_id: Some(Uuid::new_v4()),
                plan_config_revision: 15,
            },
            saved: fixture.assignments,
        })
    }

    /// A proposal the graph would post for `assignments` once every part of
    /// it reflects this state.
    fn proposal(&self, status: &str, assignments: &[Assignment]) -> Proposal {
        Proposal {
            status: status.into(),
            detail: String::new(),
            scheduling_signature: "signature-1".into(),
            config_revision: self.state.config_revision,
            plan_version: self.state.plan_version,
            assignments: assignments
                .iter()
                .map(|a| Placement {
                    workload_id: a.workload_id,
                    replica_index: a.replica_index,
                    gpu_id: a.gpu_id,
                })
                .collect(),
            capacities: baseline_capacities(&self.config)
                .into_values()
                .map(|c| Observed {
                    gpu_id: c.gpu_id,
                    eligible: c.eligible,
                    memory_mib: c.memory_mib,
                    compute_units: c.compute_units,
                })
                .collect(),
            policy: reference_decisions(&self.config, BUNDLE),
        }
    }

    fn evaluate(&self, latest: Option<&Latest>, proposal: &Proposal) -> Verdict {
        evaluate(&self.config, &self.state, &self.saved, latest, proposal)
    }

    fn gpu(&self, host: &str, slot: u8) -> Result<&Gpu> {
        self.config
            .gpus
            .values()
            .find(|g| g.host_id == host && g.gpu_index == slot)
            .with_context(|| format!("no GPU {host}/{slot}"))
    }

    /// A configuration change made after the plan was saved.
    fn edit(&mut self) {
        self.state.config_revision += 1;
    }
}

fn waiting(verdict: Verdict) -> Result<String> {
    match verdict {
        Verdict::Waiting(reason) => Ok(reason),
        other => anyhow::bail!("expected waiting, got {other:?}"),
    }
}

fn recorded(verdict: Verdict) -> Result<(Outcome, Decision)> {
    match verdict {
        Verdict::Record { outcome, decision } => Ok((outcome, decision)),
        other => anyhow::bail!("expected a decision to record, got {other:?}"),
    }
}

fn latest(decision: &Decision) -> Latest {
    Latest {
        decision_id: Uuid::new_v4(),
        stage: decision.stage.as_str().into(),
        solution: decision.solution.as_str().into(),
        config_revision: decision.config_revision,
        scheduling_signature: decision.scheduling_signature.clone(),
    }
}

#[test]
fn a_solution_for_another_revision_or_plan_is_superseded() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    let current = fleet.proposal("optimal", &fleet.saved);
    for (config_revision, plan_version) in [(14, 1), (16, 1), (15, 0), (15, 2)] {
        let proposal = Proposal {
            config_revision,
            plan_version,
            ..current.clone()
        };
        assert_eq!(fleet.evaluate(None, &proposal), Verdict::Superseded);
        assert_eq!(
            fleet.evaluate(None, &proposal).outcome(),
            Outcome::Superseded
        );
    }
    // It is superseded whatever else it says, also when nothing in it is valid.
    let garbage = Proposal {
        config_revision: 14,
        status: "infeasible".into(),
        policy: vec![],
        ..current
    };
    assert_eq!(fleet.evaluate(None, &garbage), Verdict::Superseded);
    Ok(())
}

#[test]
fn the_saved_plan_solved_again_is_current() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    let mut proposal = fleet.proposal("optimal", &fleet.saved);
    assert_eq!(fleet.evaluate(None, &proposal), Verdict::Current);
    // The order of the solution's rows does not matter.
    proposal.assignments.reverse();
    let verdict = fleet.evaluate(None, &proposal);
    assert_eq!(verdict, Verdict::Current);
    assert_eq!(verdict.outcome(), Outcome::Current);
    Ok(())
}

#[test]
fn policy_decisions_that_are_not_current_wait() -> Result<()> {
    let fleet = Fleet::load("regional-boundary")?;
    let current = fleet.proposal("optimal", &fleet.saved);

    let mut incomplete = current.clone();
    incomplete.policy.pop();
    let reason = waiting(fleet.evaluate(None, &incomplete))?;
    assert!(reason.contains("incomplete policy batch"), "{reason}");

    let mut none = current.clone();
    none.policy.clear();
    assert!(waiting(fleet.evaluate(None, &none))?.contains("incomplete policy batch"));

    let mut stale = current.clone();
    stale.policy[0].context_key.push_str("-older");
    assert!(waiting(fleet.evaluate(None, &stale))?.contains("stale policy pair"));

    let mut mixed = current.clone();
    mixed.policy[0].policy_hash = Some("sha256:another-bundle".into());
    assert!(waiting(fleet.evaluate(None, &mixed))?.contains("mixed policy bundles"));

    let mut unhashed = current.clone();
    unhashed.policy[0].policy_hash = None;
    assert!(waiting(fleet.evaluate(None, &unhashed))?.contains("policy hash missing"));

    let mut misnamed = current.clone();
    misnamed.policy[0].id.push('x');
    assert!(waiting(fleet.evaluate(None, &misnamed))?.contains("identity mismatch"));

    let mut duplicated = current.clone();
    duplicated.policy.push(current.policy[0].clone());
    assert!(waiting(fleet.evaluate(None, &duplicated))?.contains("duplicate policy pair"));

    let mut invented = current.clone();
    invented.policy[0].reasons = Some(vec!["because".into()]);
    assert!(waiting(fleet.evaluate(None, &invented))?.contains("invalid policy reason"));

    // Policy is checked before the solver's status is read.
    let infeasible = Proposal {
        status: "infeasible".into(),
        ..incomplete
    };
    assert_eq!(
        fleet.evaluate(None, &infeasible).outcome(),
        Outcome::Waiting
    );
    Ok(())
}

#[test]
fn decisions_for_rows_that_are_gone_are_ignored() -> Result<()> {
    let mut fleet = Fleet::load("baseline")?;
    let mut proposal = fleet.proposal("optimal", &fleet.saved);
    let (gone, workload) = fleet
        .config
        .workloads
        .pop_first()
        .context("fixture has workloads")?;
    assert_eq!(gone, workload.workload_id);
    fleet.saved.retain(|a| a.workload_id != gone);
    proposal.assignments.retain(|a| a.workload_id != gone);
    assert_eq!(fleet.evaluate(None, &proposal), Verdict::Current);
    Ok(())
}

#[test]
fn a_solution_of_the_wrong_size_waits() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    let partial = fleet.proposal("optimal", &fleet.saved[..7]);
    let reason = waiting(fleet.evaluate(None, &partial))?;
    assert_eq!(
        reason,
        "the solution places 7 replicas and the configuration asks for 8"
    );
    let empty = fleet.proposal("optimal", &[]);
    assert_eq!(fleet.evaluate(None, &empty).outcome(), Outcome::Waiting);
    Ok(())
}

#[test]
fn a_solution_that_does_not_fit_the_proposal_s_own_inputs_waits() -> Result<()> {
    let mut fleet = Fleet::load("regional-boundary")?;
    // Without a configuration change the saved plan would simply be current.
    fleet.edit();
    let valid = fleet.proposal("optimal", &fleet.saved);
    assert_eq!(fleet.evaluate(None, &valid).outcome(), Outcome::Committed);

    // A GPU without a capacity row takes nothing.
    let mut unobserved = valid.clone();
    unobserved.capacities.clear();
    let reason = waiting(fleet.evaluate(None, &unobserved))?;
    assert_eq!(
        reason,
        "the solution is not valid for the current inputs: ineligible target"
    );

    let used = fleet.saved[0].gpu_id;
    let mut ineligible = valid.clone();
    for capacity in &mut ineligible.capacities {
        capacity.eligible &= capacity.gpu_id != used;
    }
    assert!(waiting(fleet.evaluate(None, &ineligible))?.ends_with("ineligible target"));

    let mut full = valid.clone();
    for capacity in &mut full.capacities {
        capacity.memory_mib = 1024;
    }
    assert!(waiting(fleet.evaluate(None, &full))?.ends_with("capacity exceeded"));

    let mut busy = valid.clone();
    for capacity in &mut busy.capacities {
        capacity.compute_units = 0;
    }
    assert!(waiting(fleet.evaluate(None, &busy))?.ends_with("capacity exceeded"));

    // Both replicas of one workload on one worker.
    let mut together = fleet.saved.clone();
    let first = together[0].clone();
    let sibling = together
        .iter_mut()
        .find(|a| a.workload_id == first.workload_id && a.replica_index != first.replica_index)
        .context("fixture workloads have two replicas")?;
    let host = fleet.config.gpus[&first.gpu_id].host_id.clone();
    let other_slot = 1 - fleet.config.gpus[&first.gpu_id].gpu_index;
    sibling.gpu_id = fleet.gpu(&host, other_slot)?.gpu_id;
    let together = fleet.proposal("optimal", &together);
    assert!(waiting(fleet.evaluate(None, &together))?.ends_with("replica separation violated"));

    // The same replica twice instead of its sibling.
    let mut twice = fleet.saved.clone();
    twice[1] = twice[0].clone();
    let twice = fleet.proposal("optimal", &twice);
    assert!(waiting(fleet.evaluate(None, &twice))?.ends_with("duplicate replica"));

    // A replica index the workload does not have.
    let mut extra = fleet.saved.clone();
    extra[0].replica_index = 7;
    let extra = fleet.proposal("optimal", &extra);
    assert!(waiting(fleet.evaluate(None, &extra))?
        .ends_with("plan must cover every requested replica exactly once"));

    // A destination the policy decisions do not allow.
    let mut abroad = fleet.saved.clone();
    abroad[0].gpu_id = fleet.gpu("us-a", 0)?.gpu_id;
    let abroad = fleet.proposal("optimal", &abroad);
    assert!(waiting(fleet.evaluate(None, &abroad))?.ends_with("target prohibited by policy"));

    // A pair whose policy decision failed.
    let mut undecided = valid.clone();
    undecided.policy[0].status = Some("error".into());
    undecided.policy[0].error = Some("evaluation timed out".into());
    assert!(waiting(fleet.evaluate(None, &undecided))?
        .ends_with("policy batch contains unknown authorization"));
    Ok(())
}

#[test]
fn a_new_solution_is_committed_with_its_moves() -> Result<()> {
    let mut fleet = Fleet::load("fragmentation")?;
    let assistant =
        Workload::from_profile("document-assistant", "assistant-v1", 1, "demo-open", "demo")?;
    fleet
        .config
        .workloads
        .insert(assistant.workload_id, assistant.clone());
    fleet.edit();

    // One chat replica makes room on inference-a/0 for the assistant.
    let freed = fleet.gpu("inference-a", 0)?.gpu_id;
    let shared = fleet.gpu("inference-c", 0)?.gpu_id;
    let mut next = fleet.saved.clone();
    let moved = next
        .iter_mut()
        .find(|a| a.gpu_id == freed)
        .context("fixture uses inference-a/0")?;
    moved.gpu_id = shared;
    let moved = moved.clone();
    next.push(Assignment::new(&assistant, 0, freed));

    let verdict = fleet.evaluate(None, &fleet.proposal("optimal", &next));
    assert_eq!(verdict.outcome(), Outcome::Committed);
    let Verdict::Commit {
        assignments,
        decision,
    } = verdict
    else {
        anyhow::bail!("expected a commit");
    };
    next.sort();
    assert_eq!(assignments, next);
    assert_eq!(decision.stage, Stage::Committed);
    assert_eq!(decision.solution, Solution::Feasible);
    assert_eq!(decision.plan_version, Some(2));
    assert_eq!(decision.config_revision, 16);
    assert_eq!(decision.scheduling_signature, "signature-1");
    assert_eq!(decision.reason_codes, ["scheduling-input-changed"]);
    assert_eq!(decision.event_kind(), "committed");
    assert_eq!(
        decision.summary,
        "Plan v2 places 7 replicas: 1 existing replicas moved and 1 new replicas placed."
    );
    let facts = decision.facts.context("a committed plan has facts")?;
    assert_eq!(
        (
            facts.moved_replicas,
            facts.new_replicas,
            facts.retained_replicas
        ),
        (1, 1, 5)
    );
    assert_eq!(facts.pre_plan_free_memory_mib, 336 * 1024);
    assert_eq!(facts.pre_plan_largest_gap_mib, 56 * 1024);
    let mut moves = facts.moves;
    moves.sort_by_key(|m| m.from_gpu_id.is_none());
    assert_eq!(
        moves,
        [
            ReplicaMove {
                replica_id: format!("{}/{}", moved.workload_id, moved.replica_index),
                from_gpu_id: Some(freed),
                to_gpu_id: shared,
                reason: MOVED.into(),
            },
            ReplicaMove {
                replica_id: format!("{}/0", assistant.workload_id),
                from_gpu_id: None,
                to_gpu_id: freed,
                reason: NEW_REPLICA.into(),
            },
        ]
    );
    Ok(())
}

#[test]
fn the_same_solution_after_a_configuration_change_is_committed_without_moves() -> Result<()> {
    let mut fleet = Fleet::load("baseline")?;
    assert_eq!(
        fleet.evaluate(None, &fleet.proposal("optimal", &fleet.saved)),
        Verdict::Current
    );
    fleet.edit();
    let verdict = fleet.evaluate(None, &fleet.proposal("optimal", &fleet.saved));
    let Verdict::Commit {
        assignments,
        decision,
    } = verdict
    else {
        anyhow::bail!("expected a commit, got {verdict:?}");
    };
    assert_eq!(assignments, fleet.saved);
    assert_eq!(decision.plan_version, Some(2));
    assert_eq!(decision.config_revision, 16);
    assert_eq!(
        decision.summary,
        "Plan v2 places 8 replicas: 0 existing replicas moved and 0 new replicas placed."
    );
    let facts = decision.facts.context("a committed plan has facts")?;
    assert_eq!(
        (
            facts.moved_replicas,
            facts.new_replicas,
            facts.retained_replicas
        ),
        (0, 0, 8)
    );
    assert!(facts.moves.is_empty());
    Ok(())
}

#[test]
fn a_fleet_without_workloads_commits_an_empty_plan() -> Result<()> {
    let mut fleet = Fleet::load("baseline")?;
    fleet.config.workloads.clear();
    fleet.edit();
    let verdict = fleet.evaluate(None, &fleet.proposal("optimal", &[]));
    let Verdict::Commit {
        assignments,
        decision,
    } = verdict
    else {
        anyhow::bail!("expected a commit, got {verdict:?}");
    };
    assert!(assignments.is_empty());
    assert_eq!(
        decision.summary,
        "Plan v2 places 0 replicas: 0 existing replicas moved and 0 new replicas placed."
    );
    Ok(())
}

#[test]
fn an_infeasible_model_records_a_diagnostic_and_no_plan() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    // The solver's assignments of an earlier answer may still be in the row.
    let proposal = fleet.proposal("infeasible", &fleet.saved);
    let (outcome, decision) = recorded(fleet.evaluate(None, &proposal))?;
    assert_eq!(outcome, Outcome::Infeasible);
    assert_eq!(
        decision,
        Decision {
            stage: Stage::Diagnostic,
            solution: Solution::Infeasible,
            plan_version: None,
            config_revision: 15,
            scheduling_signature: "signature-1".into(),
            summary: INFEASIBLE.into(),
            reason_codes: vec!["no-complete-plan".into()],
            facts: None,
        }
    );
    assert_eq!(decision.event_kind(), "infeasible");
    Ok(())
}

#[test]
fn any_other_status_records_an_unknown_diagnostic() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    for (status, detail, summary) in [
        ("limit", "time limit reached", "time limit reached"),
        ("unbounded", "", "solver status unbounded"),
        ("error", "  ", "solver status error"),
        ("surprise", "", "solver status surprise"),
    ] {
        let proposal = Proposal {
            detail: detail.into(),
            ..fleet.proposal(status, &[])
        };
        let (outcome, decision) = recorded(fleet.evaluate(None, &proposal))?;
        assert_eq!(outcome, Outcome::Unknown);
        assert_eq!(decision.stage, Stage::Diagnostic);
        assert_eq!(decision.solution, Solution::Unknown);
        assert_eq!(decision.plan_version, None);
        assert_eq!(decision.summary, summary);
        assert_eq!(decision.reason_codes, ["solver-unknown"]);
        assert_eq!(decision.facts, None);
        assert_eq!(decision.event_kind(), "solver-unknown");
    }
    Ok(())
}

#[test]
fn a_diagnostic_is_recorded_once_per_solver_input() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    let infeasible = fleet.proposal("infeasible", &[]);
    let (_, decision) = recorded(fleet.evaluate(None, &infeasible))?;
    let saved = latest(&decision);

    assert_eq!(
        fleet.evaluate(Some(&saved), &infeasible),
        Verdict::Recorded {
            outcome: Outcome::Infeasible,
            decision_id: saved.decision_id,
        }
    );

    // A different solver input, a different outcome, or anything recorded
    // since makes it a new decision.
    let other_input = Proposal {
        scheduling_signature: "signature-2".into(),
        ..infeasible.clone()
    };
    assert!(recorded(fleet.evaluate(Some(&saved), &other_input)).is_ok());

    let unknown = fleet.proposal("limit", &[]);
    let (outcome, unknown_decision) = recorded(fleet.evaluate(Some(&saved), &unknown))?;
    assert_eq!(outcome, Outcome::Unknown);
    let saved_unknown = latest(&unknown_decision);
    assert_eq!(
        fleet.evaluate(Some(&saved_unknown), &unknown),
        Verdict::Recorded {
            outcome: Outcome::Unknown,
            decision_id: saved_unknown.decision_id,
        }
    );
    assert!(recorded(fleet.evaluate(Some(&saved_unknown), &infeasible)).is_ok());

    let committed = latest(&Decision::scenario("baseline", 1, 15));
    assert!(recorded(fleet.evaluate(Some(&committed), &infeasible)).is_ok());

    let earlier_revision = Latest {
        config_revision: 14,
        ..saved
    };
    assert!(recorded(fleet.evaluate(Some(&earlier_revision), &infeasible)).is_ok());
    Ok(())
}

#[test]
fn a_solution_naming_rows_the_database_does_not_have_waits() -> Result<()> {
    let mut fleet = Fleet::load("baseline")?;
    fleet.edit();
    let stranger = Uuid::new_v4();

    let mut placements = fleet.proposal("optimal", &fleet.saved);
    placements.assignments[0].workload_id = stranger;
    assert_eq!(
        fleet.evaluate(None, &placements),
        Verdict::Waiting(format!(
            "the solution places workload {stranger}, which the configuration does not have"
        ))
    );

    let mut placements = fleet.proposal("optimal", &fleet.saved);
    placements.assignments[3].gpu_id = stranger;
    assert_eq!(
        fleet.evaluate(None, &placements),
        Verdict::Waiting(format!(
            "the solution uses GPU {stranger}, which the configuration does not have"
        ))
    );
    Ok(())
}

#[test]
fn a_body_is_read_as_the_graph_writes_it() -> Result<()> {
    let fleet = Fleet::load("baseline")?;
    let a = &fleet.saved[0];
    let pair = &reference_decisions(&fleet.config, BUNDLE)[0];
    let body = json!({
        "status": "optimal",
        "detail": null,
        "scheduling_signature": "abc",
        "config_revision": "15",
        "plan_version": 1.0,
        "assignments": [
            {"workload_id": a.workload_id, "replica_index": "1", "gpu_id": a.gpu_id, "value": 1},
        ],
        "capacities": [
            {"gpu_id": a.gpu_id, "eligible": true, "memory_mib": 81920.0, "compute_units": -15},
            {"gpu_id": fleet.saved[1].gpu_id, "eligible": null, "memory_mib": "4096"},
        ],
        "policy": [{
            "id": pair.id, "workload_id": pair.workload_id, "cluster_id": pair.cluster_id,
            "context_key": pair.context_key, "authorization": "allow", "reasons": [],
            "status": "decided", "error": null, "policy_hash": BUNDLE, "region": "westeurope",
        }],
        "fleet_id": "demo",
    });
    let proposal = Proposal::parse(&serde_json::to_vec(&body)?)?;
    assert_eq!(proposal.status, "optimal");
    assert_eq!(proposal.detail, "");
    assert_eq!((proposal.config_revision, proposal.plan_version), (15, 1));
    assert_eq!(
        proposal.assignments,
        [Placement {
            workload_id: a.workload_id,
            replica_index: 1,
            gpu_id: a.gpu_id,
        }]
    );
    assert_eq!(
        proposal.capacities,
        [
            Observed {
                gpu_id: a.gpu_id,
                eligible: true,
                memory_mib: 81920,
                compute_units: 0,
            },
            Observed {
                gpu_id: fleet.saved[1].gpu_id,
                eligible: false,
                memory_mib: 4096,
                compute_units: 0,
            },
        ]
    );
    assert_eq!(proposal.policy.len(), 1);
    assert_eq!(proposal.policy[0].context_key, pair.context_key);

    // A status alone is a complete proposal.
    let minimal =
        Proposal::parse(br#"{"status":"infeasible","config_revision":3,"plan_version":"2"}"#)?;
    assert!(minimal.assignments.is_empty() && minimal.capacities.is_empty());
    assert!(minimal.policy.is_empty() && minimal.scheduling_signature.is_empty());

    for invalid in [
        "",
        "not json",
        "[]",
        r#"{"config_revision":1,"plan_version":1}"#,
        r#"{"status":"optimal","plan_version":1}"#,
        r#"{"status":"optimal","config_revision":null,"plan_version":1}"#,
        r#"{"status":"optimal","config_revision":-1,"plan_version":1}"#,
        r#"{"status":"optimal","config_revision":1.5,"plan_version":1}"#,
        r#"{"status":"optimal","config_revision":1,"plan_version":"one"}"#,
        r#"{"status":"optimal","config_revision":1,"plan_version":1,"assignments":{}}"#,
        r#"{"status":"optimal","config_revision":1,"plan_version":1,"assignments":[{"workload_id":"w","replica_index":0,"gpu_id":"g"}]}"#,
        r#"{"status":"optimal","config_revision":1,"plan_version":1,"capacities":[{"gpu_id":"00000000-0000-0000-0000-000000000000","memory_mib":0.5}]}"#,
    ] {
        assert!(Proposal::parse(invalid.as_bytes()).is_err(), "{invalid}");
    }
    Ok(())
}

#[test]
fn outcomes_are_written_in_lower_case() -> Result<()> {
    assert_eq!(
        serde_json::to_value([
            Outcome::Superseded,
            Outcome::Waiting,
            Outcome::Current,
            Outcome::Committed,
            Outcome::Infeasible,
            Outcome::Unknown,
        ])?,
        json!([
            "superseded",
            "waiting",
            "current",
            "committed",
            "infeasible",
            "unknown"
        ])
    );
    let scenario = Decision::scenario("fragmentation", 4, 31);
    assert_eq!(
        scenario.summary,
        "Plan v4 was loaded with the fragmentation scenario."
    );
    assert_eq!(scenario.reason_codes, ["fixture-setup"]);
    assert_eq!(scenario.scheduling_signature, "");
    assert_eq!(
        (scenario.plan_version, scenario.config_revision),
        (Some(4), 31)
    );
    Ok(())
}
