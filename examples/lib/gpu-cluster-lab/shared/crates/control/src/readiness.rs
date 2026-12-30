// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Readiness of the lab: whether the graph runs and its UI queries have
//! caught up with the database.
//!
//! The control service reads the host's `/graph` (the states of the graph's
//! components), the current rows of six UI queries from the SSE reaction's
//! snapshot endpoint and the `fleet_state` row from the database.
//! [`components`] is the rule over the graph and [`assess`] the rule over the
//! rows; neither reads anything itself.

use crate::number;
use gpu_contracts::FleetState;
use serde_json::Value;

/// The queries [`assess`] reads, in the order [`Views::new`] takes their rows.
pub const QUERIES: [&str; 6] = [
    "ui-status",
    "ui-resilience",
    "ui-policy",
    "ui-workloads",
    "ui-placements",
    "ui-decisions",
];

/// The current rows of the queries in [`QUERIES`].
#[derive(Clone, Debug, Default)]
pub struct Views {
    pub status: Vec<Value>,
    pub resilience: Vec<Value>,
    pub policy: Vec<Value>,
    pub workloads: Vec<Value>,
    pub placements: Vec<Value>,
    pub decisions: Vec<Value>,
}

impl Views {
    /// Takes the rows of each query in the order of [`QUERIES`].
    pub fn new(rows: [Vec<Value>; 6]) -> Self {
        let [status, resilience, policy, workloads, placements, decisions] = rows;
        Self {
            status,
            resilience,
            policy,
            workloads,
            placements,
            decisions,
        }
    }
}

/// The rows of a snapshot body: a JSON array whose items carry the row in
/// `after`.
pub fn rows(snapshot: &Value) -> Result<Vec<Value>, String> {
    snapshot
        .as_array()
        .ok_or("the snapshot is not an array")?
        .iter()
        .map(|change| match change.get("after") {
            Some(row) if row.is_object() => Ok(row.clone()),
            _ => Err("a snapshot item has no row".to_owned()),
        })
        .collect()
}

/// Why the lab is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// The saved plan is applied and confirmed by fresh GPU reports.
    Confirmed,
    /// The current configuration has no complete plan, and the graph says so.
    Infeasible,
}

/// The roles whose components carry the lab's data.
const GRAPH_ROLES: [&str; 3] = ["source", "continuousModel", "reaction"];

/// Decides whether the host's `/graph` body shows every source, continuous
/// model and reaction running. The error names the first that is not, with
/// what is in its way when the host says.
pub fn components(graph: &Value) -> Result<(), String> {
    if graph["running"] != true {
        return Err("the graph is not running".into());
    }
    let components = graph["components"]
        .as_array()
        .ok_or("the graph has no list of components")?;
    let mut carriers = components.iter().filter(|component| {
        component["role"]
            .as_str()
            .is_some_and(|role| GRAPH_ROLES.contains(&role))
    });
    match carriers
        .clone()
        .find(|component| component["state"] != "Running")
    {
        Some(component) => Err(match component["problem"].as_str() {
            Some(problem) => format!(
                "component {} is {}: {problem}",
                component["name"], component["state"]
            ),
            None => format!("component {} is {}", component["name"], component["state"]),
        }),
        None if carriers.next().is_none() => Err("the graph has no components".into()),
        None => Ok(()),
    }
}

fn single<'a>(rows: &'a [Value], query: &str) -> Result<&'a Value, String> {
    match rows {
        [row] => Ok(row),
        _ => Err(format!("{query} has {} rows instead of one", rows.len())),
    }
}

/// Decides whether the UI queries show the database state `fleet`, and a
/// settled outcome of the solver's current answer for it. The error says what
/// is not there yet.
pub fn assess(fleet: &FleetState, views: &Views) -> Result<Ready, String> {
    let revision = fleet.config_revision;
    let version = fleet.plan_version;

    let status = single(&views.status, "ui-status")?;
    if status["inputs_ready"] != true {
        return Err("ui-status reports inputs that are not ready".into());
    }
    if !number::is(&status["config_revision"], revision) {
        return Err(format!(
            "ui-status is at configuration revision {} and the database at {revision}",
            status["config_revision"]
        ));
    }
    if status["scenario"].as_str() != Some(fleet.scenario.as_str()) {
        return Err(format!(
            "ui-status shows scenario {} and the database {}",
            status["scenario"], fleet.scenario
        ));
    }

    // The signature of the solver's answer for this configuration and plan.
    // Every row that reports on that answer must be about the same one.
    let signature = match status["scheduling_signature"].as_str() {
        Some(signature) if !signature.is_empty() => signature,
        _ => return Err("ui-status has no solver answer for this configuration and plan".into()),
    };
    let answered = |row: &Value, query: &str| match row["scheduling_signature"].as_str() {
        Some(other) if other == signature => Ok(()),
        _ => Err(format!("{query} is not about the solver's current answer")),
    };

    let resilience = single(&views.resilience, "ui-resilience")?;
    if resilience["status"] != "current" {
        return Err(format!("ui-resilience status is {}", resilience["status"]));
    }
    answered(resilience, "ui-resilience")?;

    if let Some(pair) = views.policy.iter().find(|row| {
        row["current"] != true || !matches!(row["authorization"].as_str(), Some("allow" | "deny"))
    }) {
        return Err(format!(
            "ui-policy pair {} has no current decision",
            pair["id"]
        ));
    }

    if let Some(workload) = views
        .workloads
        .iter()
        .find(|row| !number::is(&row["suspended_replicas"], 0))
    {
        return Err(format!(
            "ui-workloads shows suspended replicas of {}",
            workload["name"]
        ));
    }

    let plan = single(&views.placements, "ui-placements")
        .and_then(|placements| answered(placements, "ui-placements").map(|()| placements))
        .and_then(|placements| confirmed(version, placements, views));
    match plan {
        Ok(()) => Ok(Ready::Confirmed),
        Err(_) if infeasible(revision, signature, resilience, views) => Ok(Ready::Infeasible),
        Err(reason) => Err(reason),
    }
}

/// Whether the solver's current answer is that configuration `revision` has no
/// complete plan, and a diagnostic decision records that answer.
fn infeasible(revision: u64, signature: &str, resilience: &Value, views: &Views) -> bool {
    resilience["placement_status"] == "infeasible"
        && views.decisions.iter().any(|row| {
            row["stage"] == "diagnostic"
                && row["outcome"] == "infeasible"
                && number::is(&row["config_revision"], revision)
                && row["scheduling_signature"].as_str() == Some(signature)
        })
}

/// Whether plan `version` is desired, applied and confirmed, with every
/// replica ready.
fn confirmed(version: u64, placements: &Value, views: &Views) -> Result<(), String> {
    if placements["status"] != "confirmed" {
        return Err(format!("ui-placements status is {}", placements["status"]));
    }
    for column in [
        "desired_plan_version",
        "applied_plan_version",
        "confirmed_plan_version",
    ] {
        if !number::is(&placements[column], version) {
            return Err(format!(
                "ui-placements {column} is {} and the database plan is v{version}",
                placements[column]
            ));
        }
    }
    if let Some(workload) = views.workloads.iter().find(|row| {
        let replicas = number::whole(&row["replicas"]);
        replicas.is_none() || number::whole(&row["ready_replicas"]) != replicas
    }) {
        return Err(format!(
            "ui-workloads shows {} of {} replicas of {} ready",
            workload["ready_replicas"], workload["replicas"], workload["name"]
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
