// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use gpu_contracts::FLEET_ID;
use serde_json::json;

fn fleet() -> FleetState {
    FleetState {
        fleet_id: FLEET_ID.into(),
        scenario: "baseline".into(),
        config_revision: 42,
        plan_version: 7,
        plan_decision_id: None,
        plan_config_revision: 42,
    }
}

/// The rows of a fleet whose plan v7 is applied and confirmed.
fn confirmed_views() -> Views {
    Views {
        status: vec![json!({
            "fleet_id": "demo", "inputs_ready": true, "config_revision": "42",
            "scenario": "baseline", "scheduling_signature": "s1",
        })],
        resilience: vec![json!({
            "fleet_id": "demo", "status": "current", "scheduling_signature": "s1",
            "placement_status": "optimal",
        })],
        policy: vec![
            json!({"id": "w1/eu-primary", "current": true, "authorization": "allow"}),
            json!({"id": "w1/us-spare", "current": true, "authorization": "deny"}),
        ],
        workloads: vec![
            json!({"name": "chat", "replicas": 2, "ready_replicas": 2, "suspended_replicas": 0}),
            json!({"name": "idle", "replicas": 0, "ready_replicas": 0, "suspended_replicas": 0}),
        ],
        placements: vec![json!({
            "fleet_id": "demo", "status": "confirmed", "desired_plan_version": "7",
            "applied_plan_version": "7", "confirmed_plan_version": "7",
            "scheduling_signature": "s1",
        })],
        decisions: vec![json!({
            "decision_id": "d1", "stage": "committed", "outcome": "feasible",
            "config_revision": "42", "scheduling_signature": "s0",
        })],
    }
}

/// The rows of a fleet whose configuration has no complete plan: the saved
/// plan v7 stays desired, and part of it no longer runs.
fn infeasible_views() -> Views {
    let mut views = confirmed_views();
    views.resilience[0]["placement_status"] = json!("infeasible");
    views.placements[0]["status"] = json!("blocked");
    views.workloads[0]["ready_replicas"] = json!(1);
    views.decisions.push(json!({
        "decision_id": "d2", "stage": "diagnostic", "outcome": "infeasible",
        "config_revision": "42", "scheduling_signature": "s1",
    }));
    views
}

fn refused(views: &Views) -> String {
    match assess(&fleet(), views) {
        Err(reason) => reason,
        Ok(ready) => panic!("expected not ready, got {ready:?}"),
    }
}

#[test]
fn a_confirmed_plan_is_ready() {
    assert_eq!(assess(&fleet(), &confirmed_views()), Ok(Ready::Confirmed));
}

#[test]
fn a_fleet_without_workloads_or_policy_pairs_is_ready() {
    let mut views = confirmed_views();
    views.workloads.clear();
    views.policy.clear();
    views.decisions.clear();
    assert_eq!(assess(&fleet(), &views), Ok(Ready::Confirmed));
}

#[test]
fn a_recorded_infeasibility_of_this_revision_is_ready() {
    assert_eq!(assess(&fleet(), &infeasible_views()), Ok(Ready::Infeasible));

    // Without a placements row, too.
    let mut views = infeasible_views();
    views.placements.clear();
    assert_eq!(assess(&fleet(), &views), Ok(Ready::Infeasible));

    // A confirmed plan is reported as such even with an older diagnostic.
    let mut views = confirmed_views();
    views.decisions = infeasible_views().decisions;
    assert_eq!(assess(&fleet(), &views), Ok(Ready::Confirmed));
}

#[test]
fn an_infeasibility_must_be_a_diagnostic_of_the_solvers_current_answer() {
    for (column, value) in [
        ("config_revision", json!("41")),
        ("config_revision", json!(null)),
        ("scheduling_signature", json!("s0")),
        ("scheduling_signature", json!(null)),
        ("stage", json!("committed")),
        ("outcome", json!("unknown")),
        ("outcome", json!("feasible")),
    ] {
        let mut views = infeasible_views();
        views.decisions[1][column] = value.clone();
        assert_eq!(
            refused(&views),
            "ui-placements status is \"blocked\"",
            "{column} = {value}"
        );
    }

    // The diagnostic stays in the history after the fleet changes: once the
    // solver has a plan again, the lab waits for that plan to be confirmed.
    for status in [json!("optimal"), json!("limit"), json!(null)] {
        let mut views = infeasible_views();
        views.resilience[0]["placement_status"] = status.clone();
        assert_eq!(
            refused(&views),
            "ui-placements status is \"blocked\"",
            "{status}"
        );
    }
}

#[test]
fn every_row_must_be_about_the_solvers_current_answer() {
    for value in [json!(""), json!(null)] {
        for views in [confirmed_views(), infeasible_views()] {
            let mut views = views;
            views.status[0]["scheduling_signature"] = value.clone();
            assert_eq!(
                refused(&views),
                "ui-status has no solver answer for this configuration and plan"
            );
        }
    }

    for value in [json!("s0"), json!(""), json!(null)] {
        for views in [confirmed_views(), infeasible_views()] {
            let mut views = views;
            views.resilience[0]["scheduling_signature"] = value.clone();
            assert_eq!(
                refused(&views),
                "ui-resilience is not about the solver's current answer"
            );
        }

        let mut views = confirmed_views();
        views.placements[0]["scheduling_signature"] = value.clone();
        assert_eq!(
            refused(&views),
            "ui-placements is not about the solver's current answer"
        );
    }

    // A fleet with no complete plan does not need the placements row.
    let mut views = infeasible_views();
    views.placements[0]["scheduling_signature"] = json!("s0");
    assert_eq!(assess(&fleet(), &views), Ok(Ready::Infeasible));
}

#[test]
fn every_source_model_and_reaction_must_be_running() {
    let graph =
        |components: Value| json!({"running": true, "settled": true, "components": components});
    let running = json!([
        {"name": "postgres", "role": "source", "kind": "drasi.source/postgres-transactions", "state": "Running", "problem": null},
        {"name": "tables", "role": "continuousModel", "kind": "drasi.continuous-model/transaction", "state": "Running", "problem": null},
        {"name": "ui-status", "role": "continuousModel", "kind": "drasi.continuous-model/query", "state": "Running", "problem": null},
        {"name": "plan-proposals", "role": "reaction", "kind": "drasi.reaction/http", "state": "Running", "problem": null},
        {"name": "postgres-bootstrap", "role": "bootstrapProvider", "kind": null, "state": "Stopped", "problem": null},
    ]);
    assert_eq!(components(&graph(running.clone())), Ok(()));

    for (index, state) in [
        (0, json!("Failed")),
        (1, json!("Starting")),
        (2, json!("Stopped")),
        (3, json!("Quiescing")),
        (3, json!(null)),
    ] {
        let mut components_ = running.clone();
        components_[index]["state"] = state.clone();
        let name = &running[index]["name"];
        assert_eq!(
            components(&graph(components_)),
            Err(format!("component {name} is {state}"))
        );
    }
    // What is in the way, as the host says it.
    let mut waiting = running.clone();
    waiting[2]["state"] = json!("Pending");
    waiting[2]["problem"] = json!("held back by tables: not in the graph");
    assert_eq!(
        components(&graph(waiting)),
        Err("component \"ui-status\" is \"Pending\": held back by tables: not in the graph".into())
    );

    assert_eq!(
        components(&json!({"running": false, "settled": true, "components": running})),
        Err("the graph is not running".into())
    );
    assert_eq!(
        components(&json!({"error": "unavailable"})),
        Err("the graph is not running".into())
    );
    assert_eq!(
        components(&json!({"running": true, "settled": true})),
        Err("the graph has no list of components".into())
    );
    assert_eq!(
        components(&graph(json!([
            {"name": "postgres-bootstrap", "role": "bootstrapProvider", "kind": null, "state": "Running", "problem": null}
        ]))),
        Err("the graph has no components".into())
    );
}

#[test]
fn numbers_may_be_integers_or_decimal_strings() {
    let mut views = confirmed_views();
    views.status[0]["config_revision"] = json!(42);
    views.placements[0]["desired_plan_version"] = json!(7);
    views.placements[0]["applied_plan_version"] = json!(7.0);
    views.workloads[0]["replicas"] = json!("2");
    views.workloads[0]["suspended_replicas"] = json!("0");
    assert_eq!(assess(&fleet(), &views), Ok(Ready::Confirmed));

    let mut views = infeasible_views();
    views.decisions[1]["config_revision"] = json!(42);
    assert_eq!(assess(&fleet(), &views), Ok(Ready::Infeasible));
}

#[test]
fn status_must_show_ready_inputs_this_revision_and_this_scenario() {
    let mut views = confirmed_views();
    views.status.clear();
    assert_eq!(refused(&views), "ui-status has 0 rows instead of one");

    let mut views = confirmed_views();
    views.status.push(views.status[0].clone());
    assert_eq!(refused(&views), "ui-status has 2 rows instead of one");

    for value in [json!(false), json!(null), json!("true")] {
        let mut views = confirmed_views();
        views.status[0]["inputs_ready"] = value;
        assert_eq!(
            refused(&views),
            "ui-status reports inputs that are not ready"
        );
    }

    let mut views = confirmed_views();
    views.status[0]["config_revision"] = json!("41");
    assert_eq!(
        refused(&views),
        "ui-status is at configuration revision \"41\" and the database at 42"
    );

    let mut views = confirmed_views();
    views.status[0]["scenario"] = json!("fragmentation");
    assert_eq!(
        refused(&views),
        "ui-status shows scenario \"fragmentation\" and the database baseline"
    );

    // These hold for an infeasible fleet as well.
    let mut views = infeasible_views();
    views.status[0]["config_revision"] = json!("43");
    assert!(assess(&fleet(), &views).is_err());
}

#[test]
fn resilience_must_be_current() {
    let mut views = confirmed_views();
    views.resilience.clear();
    assert_eq!(refused(&views), "ui-resilience has 0 rows instead of one");

    for views in [confirmed_views(), infeasible_views()] {
        let mut views = views;
        views.resilience[0]["status"] = json!("checking");
        assert_eq!(refused(&views), "ui-resilience status is \"checking\"");
    }
}

#[test]
fn every_policy_pair_must_have_a_current_decision() {
    for (column, value) in [
        ("current", json!(false)),
        ("current", json!(null)),
        ("authorization", json!("unknown")),
        ("authorization", json!(null)),
    ] {
        for views in [confirmed_views(), infeasible_views()] {
            let mut views = views;
            views.policy[1][column] = value.clone();
            assert_eq!(
                refused(&views),
                "ui-policy pair \"w1/us-spare\" has no current decision"
            );
        }
    }
}

#[test]
fn no_replica_may_be_suspended() {
    for value in [json!(1), json!("1"), json!(null)] {
        for views in [confirmed_views(), infeasible_views()] {
            let mut views = views;
            views.workloads[0]["suspended_replicas"] = value.clone();
            assert_eq!(
                refused(&views),
                "ui-workloads shows suspended replicas of \"chat\""
            );
        }
    }
}

#[test]
fn a_plan_must_be_confirmed_at_the_database_version_with_every_replica_ready() {
    let mut views = confirmed_views();
    views.placements.clear();
    assert_eq!(refused(&views), "ui-placements has 0 rows instead of one");

    let mut views = confirmed_views();
    views.placements[0]["status"] = json!("awaiting-measurements");
    assert_eq!(
        refused(&views),
        "ui-placements status is \"awaiting-measurements\""
    );

    for column in [
        "desired_plan_version",
        "applied_plan_version",
        "confirmed_plan_version",
    ] {
        for value in [json!("6"), json!("8"), json!(null)] {
            let mut views = confirmed_views();
            views.placements[0][column] = value.clone();
            assert_eq!(
                refused(&views),
                format!("ui-placements {column} is {value} and the database plan is v7")
            );
        }
    }

    for value in [json!(1), json!(null), json!(3)] {
        let mut views = confirmed_views();
        views.workloads[0]["ready_replicas"] = value.clone();
        assert_eq!(
            refused(&views),
            format!("ui-workloads shows {value} of 2 replicas of \"chat\" ready")
        );
    }
}

#[test]
fn snapshot_rows_are_the_after_images() {
    let snapshot = json!([
        {"operation": "ADD", "identity": {"id": "a"}, "after": {"fleet_id": "demo", "n": 1}},
        {"operation": "ADD", "identity": {"id": "b"}, "after": {"fleet_id": "demo", "n": 2}},
    ]);
    assert_eq!(
        rows(&snapshot),
        Ok(vec![
            json!({"fleet_id": "demo", "n": 1}),
            json!({"fleet_id": "demo", "n": 2}),
        ])
    );
    assert_eq!(rows(&json!([])), Ok(vec![]));
    assert!(rows(&json!({"rows": []})).is_err());
    assert!(rows(&json!([{"operation": "DELETE"}])).is_err());
    assert!(rows(&json!([{"after": null}])).is_err());

    let views = Views::new(QUERIES.map(|query| vec![json!({ "query": query })]));
    assert_eq!(views.status[0]["query"], "ui-status");
    assert_eq!(views.resilience[0]["query"], "ui-resilience");
    assert_eq!(views.policy[0]["query"], "ui-policy");
    assert_eq!(views.workloads[0]["query"], "ui-workloads");
    assert_eq!(views.placements[0]["query"], "ui-placements");
    assert_eq!(views.decisions[0]["query"], "ui-decisions");
}
