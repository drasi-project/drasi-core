// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Rows in, the simulation out.
//!
//! This is the one module that uses `gpu-contracts` and `gpu-simulator`. It
//! turns the retained rows into the values those crates take, drives the
//! simulator, and hands its results back as plain records. The rest of the
//! crate sees only the types defined here.
//!
//! # The saved plan arrives whole
//!
//! The saved plan is read from the rows as they are after an input envelope
//! was applied: its version and decision from the `fleet_state` row, its
//! assignments from every `gpu_plan_assignments` row. It is offered to the
//! simulator as it is, and applies whenever its assignments are valid for the
//! configuration and policy the simulator holds; nothing else is compared.
//!
//! The simulator takes a plan version once ([`Simulation::offer_plan`]): a
//! lower version than the one it holds is refused as "superseded plan", and
//! other assignments or another decision under the version it holds as "same
//! version has different content". So the `gpu_plan_assignments` rows of a
//! saved plan and the `fleet_state` row that names its version have to change
//! in one input envelope, as the database commits them in one transaction.
//! Rows that arrive apart make a plan that was never saved: a version that
//! arrives before its assignments is taken with the earlier ones, and the
//! assignments that follow are refused until the version changes again.

use anyhow::{ensure, Result};
use gpu_contracts::policy::{Assessment, Decision};
use gpu_contracts::{
    validate_settings, Assignment, Cluster, Configuration, DataProfile, Gpu, Plan, Policy,
    Settings, Workload,
};
use gpu_simulator::{Execution, Simulator};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::rows::{self, table, Properties, Rows};
use crate::schedule::{Reporting, Schedule};

/// The one fleet the lab manages.
pub(crate) const FLEET_ID: &str = "demo";

const CLUSTER: [&str; 4] = ["cluster_id", "name", "region", "revision"];
const POLICY: [&str; 8] = [
    "policy_id",
    "name",
    "customer_id",
    "allowed_regions",
    "allowed_purposes",
    "allowed_classifications",
    "authority_ref",
    "revision",
];
const DATA_PROFILE: [&str; 6] = [
    "data_profile_id",
    "customer_id",
    "classification",
    "policy_id",
    "authority_ref",
    "revision",
];
const GPU: [&str; 13] = [
    "gpu_id",
    "name",
    "cluster_id",
    "host_id",
    "gpu_index",
    "model",
    "vm_size",
    "nominal_vram_gb",
    "memory_mib",
    "compute_units",
    "failure_domain",
    "scheduling_enabled",
    "revision",
];
const TELEMETRY: [&str; 7] = [
    "gpu_id",
    "powered_on",
    "reporting_enabled",
    "interval_ms",
    "background_compute_units",
    "background_memory_mib",
    "revision",
];
const WORKLOAD: [&str; 12] = [
    "workload_id",
    "name",
    "model_ref",
    "profile_id",
    "data_profile_id",
    "purpose",
    "replicas",
    "memory_mib_per_replica",
    "compute_units_per_replica",
    "allowed_gpu_models",
    "spread_across_domains",
    "revision",
];
const ASSIGNMENT: [&str; 10] = [
    "workload_id",
    "replica_index",
    "gpu_id",
    "model_ref",
    "profile_id",
    "data_profile_id",
    "purpose",
    "memory_mib",
    "compute_units",
    "workload_revision",
];
const FLEET: [&str; 4] = [
    "fleet_id",
    "config_revision",
    "plan_version",
    "plan_decision_id",
];

/// The columns of the `fleet_state` row the simulator reads.
#[derive(Deserialize)]
struct FleetRow {
    fleet_id: String,
    #[serde(with = "gpu_contracts::decimal")]
    config_revision: u64,
    #[serde(with = "gpu_contracts::decimal")]
    plan_version: u64,
    #[serde(default)]
    plan_decision_id: Option<Uuid>,
}

/// A whole number carried as a float is read as the integer it is.
fn integral(value: &Value) -> Value {
    match value.as_f64().filter(|_| value.is_f64()) {
        Some(float) if float.fract() == 0.0 && float.abs() < 9.0e15 => Value::from(float as i64),
        _ => value.clone(),
    }
}

/// Decodes the columns `names` of a row. The row's other columns (its
/// timestamps, the fleet id of a fleet-scoped table) are not read.
fn columns<T: DeserializeOwned>(row: &Properties, names: &[&str]) -> Result<T> {
    let picked = names
        .iter()
        .filter_map(|name| {
            row.get(*name)
                .map(|value| ((*name).to_owned(), integral(value)))
        })
        .collect::<Map<_, _>>();
    Ok(serde_json::from_value(Value::Object(picked))?)
}

/// Decodes every row of `label`, keyed by `key`.
fn keyed<K: Ord, T: DeserializeOwned>(
    rows: &Rows,
    label: &str,
    names: &[&str],
    key: impl Fn(&T) -> K,
) -> Result<BTreeMap<K, T>> {
    let mut keyed = BTreeMap::new();
    for (identity, row) in rows.of(label) {
        let value: T = rows::in_row(columns(&row, names), label, &identity)?;
        ensure!(
            keyed.insert(key(&value), value).is_none(),
            "{} repeats the key of another row",
            rows::described(label, &identity)
        );
    }
    Ok(keyed)
}

/// The saved plan: its version, the decision that produced it and one
/// assignment per replica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SavedPlan {
    version: u64,
    decision_id: Option<Uuid>,
    assignments: Vec<Assignment>,
}

/// Everything the database rows say about the fleet.
#[derive(Clone, Debug)]
pub(crate) struct Fleet {
    config_revision: u64,
    configuration: Configuration,
    settings: BTreeMap<Uuid, Settings>,
    plan: SavedPlan,
}

/// Reads the fleet from the table rows; `None` while there is no
/// `fleet_state` row.
///
/// # Errors
///
/// Returns an error naming the row when a row lacks a column or carries a
/// value of the wrong type, when two rows of a table share a key, when there
/// are several `fleet_state` rows and when the row is of another fleet.
pub(crate) fn fleet(rows: &Rows) -> Result<Option<Fleet>> {
    let Some((identity, row)) = rows::single(rows, table::FLEET)? else {
        return Ok(None);
    };
    let state: FleetRow = rows::in_row(columns(&row, &FLEET), table::FLEET, &identity)?;
    ensure!(
        state.fleet_id == FLEET_ID,
        "{} is of the unknown fleet {:?}",
        rows::described(table::FLEET, &identity),
        state.fleet_id
    );
    let configuration = Configuration {
        clusters: keyed(rows, table::CLUSTERS, &CLUSTER, |row: &Cluster| {
            row.cluster_id.clone()
        })?,
        policies: keyed(rows, table::POLICIES, &POLICY, |row: &Policy| {
            row.policy_id.clone()
        })?,
        data_profiles: keyed(
            rows,
            table::DATA_PROFILES,
            &DATA_PROFILE,
            |row: &DataProfile| row.data_profile_id.clone(),
        )?,
        gpus: keyed(rows, table::GPUS, &GPU, |row: &Gpu| row.gpu_id)?,
        workloads: keyed(rows, table::WORKLOADS, &WORKLOAD, |row: &Workload| {
            row.workload_id
        })?,
    };
    let settings = keyed(rows, table::TELEMETRY, &TELEMETRY, |row: &Settings| {
        row.gpu_id
    })?;
    let mut assignments = rows
        .of(table::ASSIGNMENTS)
        .into_iter()
        .map(|(identity, row)| {
            rows::in_row(
                columns::<Assignment>(&row, &ASSIGNMENT),
                table::ASSIGNMENTS,
                &identity,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    assignments.sort();
    Ok(Some(Fleet {
        config_revision: state.config_revision,
        configuration,
        settings,
        plan: SavedPlan {
            version: state.plan_version,
            decision_id: state.plan_decision_id,
            assignments,
        },
    }))
}

impl Fleet {
    /// Checks the configuration and that every GPU has valid telemetry
    /// settings.
    ///
    /// # Errors
    ///
    /// Returns the first rule the rows break.
    pub(crate) fn validate(&self) -> Result<()> {
        self.configuration.validate()?;
        validate_settings(&self.configuration, &self.settings)
    }

    /// The `config_revision` of the `fleet_state` row.
    pub(crate) fn config_revision(&self) -> u64 {
        self.config_revision
    }

    /// The saved plan.
    pub(crate) fn plan(&self) -> &SavedPlan {
        &self.plan
    }

    /// The name of a workload, if it is configured.
    pub(crate) fn workload_name(&self, workload_id: Uuid) -> Option<&str> {
        self.configuration
            .workloads
            .get(&workload_id)
            .map(|workload| workload.name.as_str())
    }

    /// Where a GPU is, as `<host> / GPU <index>`, if it is configured.
    pub(crate) fn gpu_location(&self, gpu_id: Uuid) -> Option<String> {
        self.configuration
            .gpus
            .get(&gpu_id)
            .map(|gpu| format!("{} / GPU {}", gpu.host_id, gpu.gpu_index))
    }

    fn reporting(&self) -> BTreeMap<Uuid, Reporting> {
        self.settings
            .iter()
            .map(|(id, settings)| {
                (
                    *id,
                    Reporting {
                        powered_on: settings.powered_on,
                        reporting_enabled: settings.reporting_enabled,
                        interval_ms: settings.interval_ms,
                    },
                )
            })
            .collect()
    }
}

impl SavedPlan {
    /// The plan's version; 0 when no plan was ever saved.
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// The decision that produced the plan.
    pub(crate) fn decision_id(&self) -> Option<Uuid> {
        self.decision_id
    }

    /// The plan as the simulator takes it.
    ///
    /// # Errors
    ///
    /// Returns an error for a version beyond the database's `bigint`, which
    /// an event's `plan_version` could not carry.
    fn document(&self) -> Result<Plan> {
        ensure!(
            i64::try_from(self.version).is_ok(),
            "plan version is out of range"
        );
        Ok(Plan {
            plan_version: self.version,
            decision_id: self.decision_id,
            assignments: self.assignments.clone(),
        })
    }
}

/// The policy decisions for every workload and cluster of one configuration.
#[derive(Clone, Debug)]
pub(crate) struct PolicyAssessment(Assessment);

impl PolicyAssessment {
    /// Identifies the decisions: two assessments with the same signature
    /// decide the same.
    pub(crate) fn signature(&self) -> &str {
        &self.0.policy_signature
    }
}

/// Builds the complete assessment from the policy decision rows.
///
/// # Errors
///
/// Returns an error when a row cannot be read, and when the rows are not one
/// current decision per workload and cluster of `fleet` (some are missing, or
/// were made for other revisions of the configuration rows).
pub(crate) fn assessment(fleet: &Fleet, rows: &Rows) -> Result<PolicyAssessment> {
    let decisions = rows
        .of(rows::ELIGIBILITY)
        .into_iter()
        .map(|(identity, row)| {
            rows::in_row(
                serde_json::from_value::<Decision>(Value::Object(row)).map_err(Into::into),
                rows::ELIGIBILITY,
                &identity,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(PolicyAssessment(Assessment::from_decisions(
        &fleet.configuration,
        &decisions,
    )?))
}

fn object<T: Serialize>(value: &T) -> Result<Properties> {
    match serde_json::to_value(value)? {
        Value::Object(object) => Ok(object),
        other => anyhow::bail!("expected a record, found {other}"),
    }
}

/// What an execution is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionState {
    /// Holds memory and compute.
    Running,
    /// Holds memory only.
    Suspended,
    /// Holds nothing.
    Fenced,
}

/// One replica's execution on a GPU.
#[derive(Clone, Debug)]
pub(crate) struct ExecutionRecord {
    /// `<workload id>/<replica index>`.
    pub id: String,
    pub state: ExecutionState,
    pub workload_id: Uuid,
    pub replica_index: u32,
    pub gpu_id: Uuid,
    /// When the state was last acknowledged, on the monotonic clock.
    pub acknowledged_monotonic_ms: u64,
    /// The assignment's fields and the enforcement's (`id`, `assignment`,
    /// `state`, `input_fingerprint`, `reason`, `acknowledged_monotonic_ms`,
    /// `policy_error`).
    pub record: Properties,
}

/// One GPU report.
#[derive(Clone, Debug)]
pub(crate) struct SampleRecord {
    pub gpu_id: Uuid,
    pub record: Properties,
}

/// How far the simulator got with the saved plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Application {
    pub applied_plan_version: Option<String>,
    pub attempted_plan_version: Option<String>,
    pub error: Option<String>,
}

/// The simulator, and the report deadlines kept as it keeps its own.
#[derive(Default)]
pub(crate) struct Simulation {
    simulator: Simulator,
    schedule: Schedule,
}

impl Simulation {
    /// Whether the simulator has its first configuration, policy and plan.
    pub(crate) fn is_initialized(&self) -> bool {
        self.simulator.is_initialized()
    }

    /// Gives a new simulator its configuration, policy and saved plan.
    /// Every GPU is due to report at `now`.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration, settings or policy are
    /// invalid (the simulator stays uninitialized), and when only the plan
    /// cannot be applied (it is initialized, without executions).
    pub(crate) fn initialize(
        &mut self,
        fleet: &Fleet,
        policy: &PolicyAssessment,
        now: u64,
    ) -> Result<()> {
        ensure!(
            !self.simulator.is_initialized(),
            "the simulator is already initialized"
        );
        let plan = fleet.plan.document()?;
        let result = self.simulator.initialize(
            fleet.configuration.clone(),
            fleet.settings.clone(),
            policy.0.clone(),
            plan,
            now,
        );
        if self.simulator.is_initialized() {
            self.schedule = Schedule::starting(&fleet.reporting(), now);
        }
        result
    }

    /// Applies new configuration and telemetry rows, and returns the GPUs
    /// that left the configuration.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid configuration; the simulator then
    /// keeps the previous one and treats its source as lost.
    pub(crate) fn observe_configuration(&mut self, fleet: &Fleet, now: u64) -> Result<Vec<Uuid>> {
        // The simulator takes the rows, and restarts report timers, exactly
        // when they are valid; otherwise it keeps what it has.
        let taken = self.simulator.is_initialized() && fleet.validate().is_ok();
        let result = self.simulator.observe_configuration(
            fleet.configuration.clone(),
            fleet.settings.clone(),
            now,
        );
        if taken {
            self.schedule.observe(&fleet.reporting(), now);
        }
        result
    }

    /// Adopts a new assessment and enforces it on the executions.
    ///
    /// # Errors
    ///
    /// Returns an error when the assessment does not fit the configuration
    /// the simulator holds; it then holds no policy.
    pub(crate) fn observe_policy(&mut self, policy: &PolicyAssessment, now: u64) -> Result<()> {
        self.simulator.observe_policy(policy.0.clone(), now)
    }

    /// Drops the policy: every execution that is not fenced is suspended
    /// until a current assessment arrives.
    ///
    /// # Errors
    ///
    /// Returns the simulator's error.
    pub(crate) fn invalidate_policy(&mut self, now: u64) -> Result<()> {
        self.simulator.invalidate_policy(now)
    }

    /// Marks the source as lost: the policy is dropped and every execution
    /// that is not fenced is suspended with `reason`.
    pub(crate) fn invalidate_source(&mut self, now: u64, reason: &str) {
        self.simulator.invalidate_source(now, reason);
    }

    /// Reopens the source after a fresh configuration and assessment.
    ///
    /// # Errors
    ///
    /// Returns an error when either is missing or invalid.
    pub(crate) fn complete_source_recovery(&mut self, now: u64) -> Result<()> {
        self.simulator.complete_source_recovery(now)
    }

    /// Offers the saved plan as the rows give it and tries to apply it.
    ///
    /// # Errors
    ///
    /// Returns an error when the plan is older than the one the simulator
    /// holds ("superseded plan") or differs from it under the same version
    /// ("same version has different content"): it is then not taken, which
    /// is why a plan's rows and its version have to arrive in one envelope.
    /// Returns an error too when the plan cannot be applied to the
    /// configuration and policy the simulator holds: it is then taken, and
    /// the executions stay as they were.
    pub(crate) fn offer_plan(&mut self, plan: &SavedPlan, now: u64) -> Result<()> {
        ensure!(self.simulator.is_initialized(), "bootstrap incomplete");
        self.simulator.accept_plan(plan.document()?, now)
    }

    /// Validates the plan the simulator holds again, after the configuration
    /// or the policy changed, and applies it if it is valid.
    ///
    /// # Errors
    ///
    /// Returns an error when it cannot be applied.
    pub(crate) fn retry(&mut self, now: u64) -> Result<()> {
        self.simulator.retry_desired(now)
    }

    /// Enforces the policy on the executions and returns a report for every
    /// GPU that is due at `now`; `utc_ms` is the wall-clock time they carry.
    ///
    /// # Errors
    ///
    /// Returns the simulator's error. The GPUs that were due are not due
    /// again before their next interval either way.
    pub(crate) fn tick(&mut self, now: u64, utc_ms: u64) -> Result<Vec<SampleRecord>> {
        let samples = self.simulator.tick(now, utc_ms);
        self.schedule.reported(now);
        samples?
            .into_iter()
            .map(|sample| {
                Ok(SampleRecord {
                    gpu_id: sample.gpu_id,
                    record: object(&sample)?,
                })
            })
            .collect()
    }

    /// When the next GPU report is due, on the monotonic clock.
    pub(crate) fn next_report(&self) -> Option<u64> {
        self.simulator
            .is_initialized()
            .then(|| self.schedule.next_due())
            .flatten()
    }

    /// The current executions, in replica order.
    ///
    /// # Errors
    ///
    /// Returns an error when an execution cannot be written as a record.
    pub(crate) fn executions(&self) -> Result<Vec<ExecutionRecord>> {
        self.simulator
            .execution()
            .values()
            .map(|enforcement| {
                let mut record = object(&enforcement.assignment)?;
                record.extend(object(enforcement)?);
                Ok(ExecutionRecord {
                    id: enforcement.id.clone(),
                    state: match enforcement.state {
                        Execution::Running => ExecutionState::Running,
                        Execution::Suspended => ExecutionState::Suspended,
                        Execution::Fenced => ExecutionState::Fenced,
                    },
                    workload_id: enforcement.assignment.workload_id,
                    replica_index: enforcement.assignment.replica_index,
                    gpu_id: enforcement.assignment.gpu_id,
                    acknowledged_monotonic_ms: enforcement.acknowledged_monotonic_ms,
                    record,
                })
            })
            .collect()
    }

    /// How far the simulator got with the saved plan.
    pub(crate) fn application(&self) -> Application {
        let application = &self.simulator.application;
        Application {
            applied_plan_version: application.applied_plan_version.clone(),
            attempted_plan_version: application.attempted_plan_version.clone(),
            error: application.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
