// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::tests::lab::{self, edit, inserts, node, Lab, TABLES};
use anyhow::Context;
use drasi_plugin_sdk::types::models::Element;
use gpu_contracts::policy::reference_assessment;
use serde_json::json;

fn rows_of(elements: impl IntoIterator<Item = Element>) -> Result<Rows> {
    let mut rows = Rows::default();
    rows.apply(inserts(elements))?;
    Ok(rows)
}

fn loaded(lab: &Lab) -> Result<Rows> {
    let mut elements = lab.tables()?;
    elements.extend(lab.decisions()?);
    rows_of(elements)
}

fn read(lab: &Lab) -> Result<(Fleet, PolicyAssessment)> {
    let rows = loaded(lab)?;
    let fleet = fleet(&rows)?.context("fleet")?;
    let policy = assessment(&fleet, &rows)?;
    Ok((fleet, policy))
}

fn error<T>(result: Result<T>) -> String {
    match result {
        Ok(_) => String::new(),
        Err(error) => format!("{error:#}"),
    }
}

#[test]
fn the_fleet_is_read_from_rows_as_the_tables_deliver_them() -> Result<()> {
    let lab = Lab::baseline()?;
    let fleet = fleet(&loaded(&lab)?)?.context("fleet")?;
    fleet.validate()?;
    assert_eq!(fleet.configuration, lab.configuration);
    assert_eq!(fleet.settings, lab.settings);
    assert_eq!(fleet.plan.assignments, lab.assignments);
    assert_eq!(fleet.config_revision(), 1);
    assert_eq!(fleet.plan().version(), 1);
    assert_eq!(fleet.plan().decision_id(), lab.decision_id);
    assert_eq!(fleet.workload_name(lab.workload_id("chat")?), Some("chat"));
    assert_eq!(
        fleet.gpu_location(lab.gpu_id("inference-b/1")?).as_deref(),
        Some("inference-b / GPU 1")
    );
    assert_eq!(fleet.gpu_location(Uuid::nil()), None);
    Ok(())
}

#[test]
fn whole_floats_and_decimal_strings_are_read_as_integers() -> Result<()> {
    let lab = Lab::baseline()?;
    let gpu_id = lab.gpu_id("inference-a/0")?;
    let mut elements = lab.tables()?;
    elements.push(edit(&lab.gpu(gpu_id)?, |columns| {
        columns.insert("memory_mib".into(), json!(81920.0));
        columns.insert("gpu_index".into(), json!(0.0));
        columns.insert("revision".into(), json!("1"));
    }));
    elements.push(edit(&lab.fleet_state(), |columns| {
        columns.insert("config_revision".into(), json!("12"));
        columns.insert("plan_decision_id".into(), Value::Null);
        columns.insert("plan_version".into(), json!(0));
    }));
    let fleet = fleet(&rows_of(elements)?)?.context("fleet")?;
    assert_eq!(fleet.configuration, lab.configuration);
    assert_eq!(fleet.config_revision(), 12);
    assert_eq!(fleet.plan().version(), 0);
    assert_eq!(fleet.plan().decision_id(), None);
    Ok(())
}

#[test]
fn without_one_fleet_state_row_of_this_fleet_there_is_no_fleet() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut elements = lab.tables()?;
    elements.remove(0);
    assert!(fleet(&rows_of(elements.clone())?)?.is_none());

    let mut two = elements.clone();
    two.push(lab.fleet_state());
    two.push(node(
        TABLES,
        table::FLEET,
        "other",
        json!({"fleet_id": "demo", "config_revision": 1, "plan_version": 0}),
    ));
    assert!(error(fleet(&rows_of(two)?)).contains("expected one fleet_state row, found 2"));

    elements.push(edit(&lab.fleet_state(), |columns| {
        columns.insert("fleet_id".into(), json!("other"));
    }));
    assert!(error(fleet(&rows_of(elements)?)).contains("unknown fleet \"other\""));
    Ok(())
}

#[test]
fn a_row_with_a_missing_or_ill_typed_column_is_an_error_that_names_the_row() -> Result<()> {
    let lab = Lab::baseline()?;
    let gpu_id = lab.gpu_id("inference-a/0")?;
    for (element, column) in [
        (
            edit(&lab.gpu(gpu_id)?, |columns| {
                columns.remove("model");
            }),
            "model",
        ),
        (
            edit(&lab.telemetry(gpu_id)?, |columns| {
                columns.insert("interval_ms".into(), json!("fast"));
            }),
            "interval_ms",
        ),
        (
            edit(&lab.gpu(gpu_id)?, |columns| {
                columns.insert("gpu_index".into(), json!(0.5));
            }),
            "gpu_index",
        ),
        (
            edit(&lab.fleet_state(), |columns| {
                columns.insert("plan_version".into(), json!(-1));
            }),
            "plan_version",
        ),
        (
            edit(&Lab::assignment(&lab.assignments[0])?, |columns| {
                columns.insert("gpu_id".into(), json!("not-a-uuid"));
            }),
            "gpu_id",
        ),
    ] {
        let label = element.metadata().labels[0].to_string();
        let mut elements = lab.tables()?;
        elements.push(element);
        let message = error(fleet(&rows_of(elements)?));
        assert!(
            message.starts_with(&format!("{label} row ")),
            "{column}: {message}"
        );
    }
    Ok(())
}

#[test]
fn two_rows_with_one_key_are_refused() -> Result<()> {
    let lab = Lab::baseline()?;
    let gpu_id = lab.gpu_id("inference-a/0")?;
    let gpu = lab.configuration.gpus.get(&gpu_id).context("GPU")?;
    let mut elements = lab.tables()?;
    elements.push(node(
        TABLES,
        table::GPUS,
        "a-second-row",
        serde_json::to_value(gpu)?,
    ));
    assert!(error(fleet(&rows_of(elements)?)).contains("repeats the key of another row"));
    Ok(())
}

#[test]
fn rows_that_are_not_a_valid_fleet_are_read_and_then_refused() -> Result<()> {
    let lab = Lab::baseline()?;
    let gpu_id = lab.gpu_id("inference-a/0")?;
    let mut rows = loaded(&lab)?;
    rows.apply(vec![lab::delete(
        TABLES,
        table::TELEMETRY,
        &gpu_id.to_string(),
    )])?;
    let fleet = fleet(&rows)?.context("fleet")?;
    assert!(fleet.validate().is_err());
    Ok(())
}

#[test]
fn the_assessment_needs_a_current_decision_for_every_workload_and_cluster() -> Result<()> {
    let lab = Lab::baseline()?;
    let (fleet, policy) = read(&lab)?;
    assert_eq!(
        policy.signature(),
        reference_assessment(&lab.configuration)?.policy_signature
    );

    // One decision missing.
    let mut elements = lab.tables()?;
    elements.extend(lab.decisions()?.into_iter().skip(1));
    assert!(assessment(&fleet, &rows_of(elements)?).is_err());

    // One decision made for an earlier revision of its rows.
    let mut elements = lab.decisions()?;
    elements[0] = edit(&elements[0], |columns| {
        columns.insert("context_key".into(), json!("an-earlier-context"));
    });
    assert!(error(assessment(&fleet, &rows_of(elements)?)).contains("stale policy pair"));

    // A decision that is not one: a row without its workload.
    let mut elements = lab.decisions()?;
    elements[0] = edit(&elements[0], |columns| {
        columns.remove("workload_id");
    });
    assert!(error(assessment(&fleet, &rows_of(elements)?)).starts_with("PlacementEligibility row "));
    Ok(())
}

#[test]
fn a_saved_plan_applies_while_its_rows_are_valid_whatever_else_changes() -> Result<()> {
    let mut lab = Lab::baseline()?;
    let (fleet, policy) = read(&lab)?;
    let mut simulation = Simulation::default();
    assert!(!simulation.is_initialized());
    assert_eq!(simulation.next_report(), None);
    simulation.initialize(&fleet, &policy, 0)?;
    assert!(simulation.is_initialized());
    let application = simulation.application();
    assert_eq!(application.applied_plan_version.as_deref(), Some("1"));
    assert_eq!(application.attempted_plan_version.as_deref(), Some("1"));
    assert_eq!(application.error, None);
    let executions = simulation.executions()?;
    assert_eq!(executions.len(), 8);
    assert!(executions
        .iter()
        .all(|execution| execution.state == ExecutionState::Running));

    // A configuration row changes; the plan's rows are still valid for it.
    let gpu_id = lab.gpu_id("inference-c/1")?;
    lab.configuration
        .gpus
        .get_mut(&gpu_id)
        .context("GPU")?
        .revision = 2;
    lab.config_revision = 2;
    let (fleet, _) = read(&lab)?;
    assert!(simulation.observe_configuration(&fleet, 50)?.is_empty());
    simulation.offer_plan(fleet.plan(), 50)?;

    // The policy is re-evaluated under another bundle and decides the same.
    let mut elements = lab.tables()?;
    elements.extend(lab.decisions()?.iter().map(|decision| {
        edit(decision, |columns| {
            columns.insert("policy_hash".into(), json!("another-bundle"));
        })
    }));
    let rows = rows_of(elements)?;
    let other = assessment(&fleet, &rows)?;
    assert_ne!(other.signature(), policy.signature());
    simulation.observe_policy(&other, 70)?;
    simulation.retry(70)?;

    // The plan stayed applied under its own version, and no execution was
    // started again.
    let application = simulation.application();
    assert_eq!(application.applied_plan_version.as_deref(), Some("1"));
    assert_eq!(application.attempted_plan_version.as_deref(), Some("1"));
    assert!(simulation
        .executions()?
        .iter()
        .all(|execution| execution.acknowledged_monotonic_ms == 0
            && execution.state == ExecutionState::Running));
    let samples = simulation.tick(70, 1_000)?;
    assert_eq!(samples.len(), 6);
    for sample in &samples {
        assert_eq!(sample.record["applied_plan_version"], json!("1"));
        assert_eq!(sample.record["report_sequence"], json!("1"));
    }

    // An older plan, and other content under the same version, are refused
    // and change nothing.
    let next = lab.moved()?;
    let (next_fleet, _) = read(&next)?;
    let mut same_version = next.clone();
    same_version.plan_version = 1;
    same_version.decision_id = lab.decision_id;
    let (same_version, _) = read(&same_version)?;
    assert_eq!(
        error(simulation.offer_plan(same_version.plan(), 80)),
        "same version has different content"
    );
    simulation.offer_plan(next_fleet.plan(), 90)?;
    assert_eq!(
        error(simulation.offer_plan(fleet.plan(), 95)),
        "superseded plan"
    );
    let application = simulation.application();
    assert_eq!(application.applied_plan_version.as_deref(), Some("2"));
    let executions = simulation.executions()?;
    assert!(executions
        .iter()
        .all(|execution| execution.acknowledged_monotonic_ms == 90));
    let embeddings = lab.workload_id("embeddings")?;
    let moved = executions
        .iter()
        .find(|execution| execution.workload_id == embeddings && execution.replica_index == 1)
        .context("moved replica")?;
    assert_eq!(moved.gpu_id, lab.gpu_id("inference-a/1")?);
    assert_eq!(moved.id, format!("{embeddings}/1"));
    assert_eq!(moved.record["state"], json!("running"));
    assert_eq!(moved.record["reason"], json!("current-plan-allowed"));
    assert_eq!(moved.record["workload_revision"], json!("1"));
    assert_eq!(moved.record["assignment"]["gpu_id"], json!(moved.gpu_id));
    Ok(())
}

#[test]
fn a_plan_whose_rows_are_not_valid_is_taken_and_not_applied() -> Result<()> {
    let lab = Lab::baseline()?;
    let (fleet, policy) = read(&lab)?;
    let mut simulation = Simulation::default();
    simulation.initialize(&fleet, &policy, 0)?;

    // The next plan puts a replica on a GPU that does not exist.
    let mut next = lab.clone();
    next.assignments[0].gpu_id = Uuid::new_v4();
    next.plan_version = 2;
    let (next_fleet, _) = read(&next)?;
    assert_eq!(
        error(simulation.offer_plan(next_fleet.plan(), 10)),
        "unknown GPU"
    );
    let application = simulation.application();
    assert_eq!(application.applied_plan_version.as_deref(), Some("1"));
    assert_eq!(application.attempted_plan_version.as_deref(), Some("2"));
    assert_eq!(application.error.as_deref(), Some("unknown GPU"));
    assert_eq!(simulation.executions()?.len(), 8);
    assert_eq!(error(simulation.retry(20)), "unknown GPU");

    // A plan that does not cover every replica is not applicable either.
    let mut short = lab.clone();
    short.assignments.pop();
    short.plan_version = 3;
    let (short, _) = read(&short)?;
    assert_eq!(
        error(simulation.offer_plan(short.plan(), 30)),
        "plan must cover every requested replica exactly once"
    );
    Ok(())
}

#[test]
fn an_uninitialized_simulation_reports_which_part_failed() -> Result<()> {
    let lab = Lab::baseline()?;
    let (fleet, policy) = read(&lab)?;

    // Only the plan is at fault: the simulation runs without executions.
    let mut unplanned = lab.clone();
    unplanned.assignments.clear();
    unplanned.plan_version = 0;
    unplanned.decision_id = None;
    let (unplanned, _) = read(&unplanned)?;
    let mut simulation = Simulation::default();
    assert!(simulation.initialize(&unplanned, &policy, 0).is_err());
    assert!(simulation.is_initialized());
    assert!(simulation.executions()?.is_empty());
    assert_eq!(simulation.next_report(), Some(0));
    assert_eq!(
        simulation.application().attempted_plan_version.as_deref(),
        Some("0")
    );
    // The first plan then applies.
    simulation.offer_plan(fleet.plan(), 10)?;
    assert_eq!(simulation.executions()?.len(), 8);

    // The configuration is at fault: nothing starts.
    let mut rows = loaded(&lab)?;
    rows.apply(vec![lab::delete(
        TABLES,
        table::TELEMETRY,
        &lab.gpu_id("inference-a/0")?.to_string(),
    )])?;
    let broken = super::fleet(&rows)?.context("fleet")?;
    let mut simulation = Simulation::default();
    assert!(simulation.initialize(&broken, &policy, 0).is_err());
    assert!(!simulation.is_initialized());
    assert_eq!(simulation.next_report(), None);
    assert_eq!(
        error(simulation.offer_plan(fleet.plan(), 0)),
        "bootstrap incomplete"
    );
    Ok(())
}

#[test]
fn a_plan_version_is_the_databases_within_its_range() -> Result<()> {
    let lab = Lab::baseline()?;
    let (first, policy) = read(&lab)?;
    let versioned = |version: &str| -> Result<Fleet> {
        let mut rows = loaded(&lab)?;
        rows.apply(inserts([edit(&lab.fleet_state(), |columns| {
            columns.insert("plan_version".into(), json!(version));
        })]))?;
        fleet(&rows)?.context("fleet")
    };

    // Beyond the database's range there is no plan to take.
    let mut simulation = Simulation::default();
    assert_eq!(
        error(simulation.initialize(&versioned("9223372036854775808")?, &policy, 0)),
        "plan version is out of range"
    );
    assert!(!simulation.is_initialized());

    // The largest version is reported as it is saved.
    simulation.initialize(&versioned("9223372036854775807")?, &policy, 0)?;
    let application = simulation.application();
    assert_eq!(
        application.applied_plan_version.as_deref(),
        Some("9223372036854775807")
    );
    assert_eq!(
        simulation.tick(0, 1_000)?[0].record["applied_plan_version"],
        json!("9223372036854775807")
    );
    assert_eq!(
        error(simulation.offer_plan(first.plan(), 10)),
        "superseded plan"
    );
    assert_eq!(
        error(simulation.offer_plan(versioned("9223372036854775808")?.plan(), 20)),
        "plan version is out of range"
    );
    assert_eq!(simulation.application(), application);
    Ok(())
}

#[test]
fn the_next_report_is_when_the_simulator_makes_it() -> Result<()> {
    let mut lab = Lab::baseline()?;
    let (fleet, policy) = read(&lab)?;
    let mut simulation = Simulation::default();
    simulation.initialize(&fleet, &policy, 0)?;
    assert_eq!(simulation.next_report(), Some(0));
    assert_eq!(simulation.tick(0, 5_000)?.len(), 6);
    assert_eq!(simulation.next_report(), Some(1_000));
    assert!(simulation.tick(999, 5_999)?.is_empty());

    // One GPU reports faster from now on: it is due at once.
    let fast = lab.gpu_id("inference-a/0")?;
    let settings = lab.settings.get_mut(&fast).context("telemetry")?;
    settings.interval_ms = 250;
    settings.revision = 2;
    let (fleet, _) = read(&lab)?;
    simulation.observe_configuration(&fleet, 400)?;
    assert_eq!(simulation.next_report(), Some(400));
    let samples = simulation.tick(400, 5_400)?;
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].gpu_id, fast);
    assert_eq!(samples[0].record["report_sequence"], json!("2"));
    assert_eq!(samples[0].record["report_time_ms"], json!(5_400));
    assert_eq!(samples[0].record["telemetry_revision"], json!("2"));
    assert_eq!(simulation.next_report(), Some(650));
    assert!(simulation.tick(649, 5_649)?.is_empty());
    assert_eq!(simulation.tick(650, 5_650)?.len(), 1);
    assert_eq!(simulation.next_report(), Some(900));

    // A late tick makes every report that is due, once.
    assert_eq!(simulation.tick(1_300, 6_300)?.len(), 6);
    assert_eq!(simulation.next_report(), Some(1_550));

    // A GPU that stops reporting has no deadline; one that leaves is forgotten.
    let settings = lab.settings.get_mut(&fast).context("telemetry")?;
    settings.reporting_enabled = false;
    let (fleet, _) = read(&lab)?;
    simulation.observe_configuration(&fleet, 1_400)?;
    assert_eq!(simulation.next_report(), Some(2_300));
    assert_eq!(simulation.tick(2_300, 7_300)?.len(), 5);
    Ok(())
}

#[test]
fn an_invalid_configuration_loses_the_source_and_keeps_what_the_simulator_holds() -> Result<()> {
    let lab = Lab::baseline()?;
    let (fleet, policy) = read(&lab)?;
    let mut simulation = Simulation::default();
    simulation.initialize(&fleet, &policy, 0)?;
    simulation.tick(0, 1_000)?;

    let mut rows = loaded(&lab)?;
    rows.apply(vec![lab::delete(
        TABLES,
        table::TELEMETRY,
        &lab.gpu_id("inference-a/0")?.to_string(),
    )])?;
    let broken = super::fleet(&rows)?.context("fleet")?;
    assert!(simulation.observe_configuration(&broken, 100).is_err());
    assert_eq!(simulation.next_report(), Some(1_000));
    let executions = simulation.executions()?;
    assert!(executions.iter().all(|execution| {
        execution.state == ExecutionState::Suspended
            && execution.record["reason"] == json!("invalid-configuration")
            && execution.acknowledged_monotonic_ms == 100
    }));
    // The plan cannot be applied until the source is back.
    assert!(simulation.retry(110).is_err());

    // The valid rows and a fresh assessment bring it back.
    simulation.observe_configuration(&fleet, 200)?;
    simulation.offer_plan(fleet.plan(), 200).unwrap_err();
    simulation.observe_policy(&policy, 300)?;
    simulation.complete_source_recovery(300)?;
    simulation.retry(300)?;
    assert!(simulation
        .executions()?
        .iter()
        .all(|execution| execution.state == ExecutionState::Running));
    assert_eq!(
        simulation.application().applied_plan_version.as_deref(),
        Some("1")
    );
    Ok(())
}
