// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The control service's reads and writes of the lab database.
//!
//! Every writing transaction takes the fleet's advisory lock first, so
//! commands, proposals and scenario loads never interleave.

use crate::proposal::{self, Decision, Latest, Outcome, Proposal, Verdict};
use anyhow::{ensure, Context, Result};
use gpu_contracts::policy::reference_assessment;
use gpu_contracts::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub const LOCK: i64 = 778807123;
/// How many `placement_decisions` rows are kept.
pub const DECISION_HISTORY: i64 = 64;
/// How many `fleet_events` rows are kept.
pub const EVENT_HISTORY: i64 = 128;
/// The `component` of the events the control service records.
const COMPONENT: &str = "control";

#[derive(Clone, Copy)]
pub enum Table {
    Clusters,
    Policies,
    Data,
    Gpus,
    Settings,
    Workloads,
}
impl Table {
    pub fn name(self) -> &'static str {
        match self {
            Self::Clusters => "regional_clusters",
            Self::Policies => "placement_policies",
            Self::Data => "data_profiles",
            Self::Gpus => "gpu_inventory",
            Self::Settings => "gpu_telemetry",
            Self::Workloads => "workload_requirements",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Clusters => "cluster_id",
            Self::Policies => "policy_id",
            Self::Data => "data_profile_id",
            Self::Gpus | Self::Settings => "gpu_id",
            Self::Workloads => "workload_id",
        }
    }
    pub fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Clusters => &["cluster_id", "name", "region"],
            Self::Policies => &[
                "policy_id",
                "name",
                "customer_id",
                "allowed_regions",
                "allowed_purposes",
                "allowed_classifications",
                "authority_ref",
            ],
            Self::Data => &[
                "data_profile_id",
                "customer_id",
                "classification",
                "policy_id",
                "authority_ref",
            ],
            Self::Gpus => &[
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
            ],
            Self::Settings => &[
                "gpu_id",
                "powered_on",
                "reporting_enabled",
                "interval_ms",
                "background_compute_units",
                "background_memory_mib",
            ],
            Self::Workloads => &[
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
            ],
        }
    }
    pub fn editable(self) -> &'static [&'static str] {
        match self {
            Self::Gpus => &["name", "scheduling_enabled"],
            Self::Settings => &[
                "powered_on",
                "reporting_enabled",
                "interval_ms",
                "background_compute_units",
                "background_memory_mib",
            ],
            Self::Policies => &[
                "allowed_regions",
                "allowed_purposes",
                "allowed_classifications",
            ],
            Self::Workloads => &[
                "name",
                "profile_id",
                "data_profile_id",
                "purpose",
                "replicas",
                "spread_across_domains",
            ],
            _ => &[],
        }
    }
    /// The `text[]` columns that hold a set. They are written sorted.
    pub fn sets(self) -> &'static [&'static str] {
        match self {
            Self::Policies => &[
                "allowed_regions",
                "allowed_purposes",
                "allowed_classifications",
            ],
            Self::Workloads => &["allowed_gpu_models"],
            _ => &[],
        }
    }
}

/// The sorted form of a set column's value: a list of strings. Duplicates
/// stay, for the database to refuse.
pub fn sorted_set(value: &Value) -> Result<Value> {
    let mut items = value
        .as_array()
        .context("expected a list of strings")?
        .iter()
        .map(|item| item.as_str().context("expected a list of strings"))
        .collect::<Result<Vec<_>>>()?;
    items.sort_unstable();
    Ok(Value::from(items))
}

pub async fn lock(conn: &mut PgConnection) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn rows<T: DeserializeOwned>(conn: &mut PgConnection, table: Table) -> Result<Vec<T>> {
    let sql = format!(
        "SELECT to_jsonb(t)-'updated_at' FROM {} t ORDER BY {}",
        table.name(),
        table.key()
    );
    let rows = sqlx::query_scalar::<_, Value>(&sql).fetch_all(conn).await?;
    rows.into_iter()
        .map(|v| serde_json::from_value(v).map_err(Into::into))
        .collect()
}

pub async fn configuration(conn: &mut PgConnection) -> Result<Configuration> {
    Ok(Configuration {
        clusters: rows::<Cluster>(conn, Table::Clusters)
            .await?
            .into_iter()
            .map(|v| (v.cluster_id.clone(), v))
            .collect(),
        policies: rows::<Policy>(conn, Table::Policies)
            .await?
            .into_iter()
            .map(|v| (v.policy_id.clone(), v))
            .collect(),
        data_profiles: rows::<DataProfile>(conn, Table::Data)
            .await?
            .into_iter()
            .map(|v| (v.data_profile_id.clone(), v))
            .collect(),
        gpus: rows::<Gpu>(conn, Table::Gpus)
            .await?
            .into_iter()
            .map(|v| (v.gpu_id, v))
            .collect(),
        workloads: rows::<Workload>(conn, Table::Workloads)
            .await?
            .into_iter()
            .map(|v| (v.workload_id, v))
            .collect(),
    })
}

pub async fn add_data_choices(pool: &PgPool) -> Result<Vec<String>> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let current = configuration(&mut tx).await?;
    current.validate()?;
    let catalog = fixtures::data_catalog();
    let mut added = Vec::new();
    for (id, policy) in &catalog.policies {
        if let Some(existing) = current.policies.get(id) {
            ensure!(
                existing.customer_id == policy.customer_id,
                "existing rule {id} has a different customer; not replacing it"
            );
        } else {
            insert(&mut tx, Table::Policies, policy).await?;
            added.push(format!("policy/{id}"));
        }
    }
    for (id, profile) in &catalog.data_profiles {
        if let Some(existing) = current.data_profiles.get(id) {
            ensure!(
                existing.classification == profile.classification
                    && existing.customer_id == profile.customer_id
                    && existing.policy_id == profile.policy_id,
                "existing data profile {id} has different facts; not replacing it"
            );
        } else {
            insert(&mut tx, Table::Data, profile).await?;
            added.push(format!("data/{id}"));
        }
    }
    configuration(&mut tx).await?.validate()?;
    tx.commit().await?;
    Ok(added)
}

pub async fn insert<T: Serialize>(conn: &mut PgConnection, table: Table, row: &T) -> Result<Value> {
    let columns = table.columns().join(",");
    let sql = format!("INSERT INTO {t} ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::{t},$1) RETURNING to_jsonb({t})-'updated_at'",
        t=table.name());
    Ok(sqlx::query_scalar(&sql)
        .bind(serde_json::to_value(row)?)
        .fetch_one(conn)
        .await?)
}

fn unsigned(value: i64) -> Result<u64> {
    u64::try_from(value).context("negative counter in the database")
}

fn signed(value: u64) -> Result<i64> {
    i64::try_from(value).context("counter exhausted")
}

/// The `fleet_state` row; `None` before `initialize` has seeded the database.
pub async fn fleet_state(conn: &mut PgConnection) -> Result<Option<FleetState>> {
    let row: Option<(String, i64, i64, Option<Uuid>, i64)> = sqlx::query_as(
        "SELECT scenario, config_revision, plan_version, plan_decision_id, plan_config_revision
         FROM fleet_state WHERE fleet_id = $1",
    )
    .bind(FLEET_ID)
    .fetch_optional(conn)
    .await?;
    row.map(|(scenario, config, version, decision, plan_config)| {
        Ok(FleetState {
            fleet_id: FLEET_ID.into(),
            scenario,
            config_revision: unsigned(config)?,
            plan_version: unsigned(version)?,
            plan_decision_id: decision,
            plan_config_revision: unsigned(plan_config)?,
        })
    })
    .transpose()
}

async fn initialized_fleet(conn: &mut PgConnection) -> Result<FleetState> {
    fleet_state(conn)
        .await?
        .context("fleet state is not initialized; run `gpu-control init`")
}

/// The saved plan: the `gpu_plan_assignments` rows, sorted.
pub async fn assignments(conn: &mut PgConnection) -> Result<Vec<Assignment>> {
    let rows = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(a) - 'fleet_id' FROM gpu_plan_assignments a
         ORDER BY workload_id, replica_index",
    )
    .fetch_all(conn)
    .await?;
    let mut assignments = rows
        .into_iter()
        .map(|row| Ok(serde_json::from_value(row)?))
        .collect::<Result<Vec<Assignment>>>()?;
    assignments.sort();
    Ok(assignments)
}

const ASSIGNMENT_COLUMNS: &str = "workload_id uuid, replica_index integer, gpu_id uuid, \
    model_ref text, profile_id text, data_profile_id text, purpose text, memory_mib integer, \
    compute_units integer, workload_revision bigint";

/// Makes `assignments` the saved plan, writing only the rows that differ.
async fn replace_assignments(conn: &mut PgConnection, assignments: &[Assignment]) -> Result<()> {
    let next = serde_json::to_value(assignments)?;
    sqlx::query(&format!(
        "DELETE FROM gpu_plan_assignments p WHERE NOT EXISTS (
             SELECT FROM jsonb_to_recordset($1) AS n({ASSIGNMENT_COLUMNS})
             WHERE n.workload_id = p.workload_id AND n.replica_index = p.replica_index)"
    ))
    .bind(&next)
    .execute(&mut *conn)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO gpu_plan_assignments AS p (workload_id, replica_index, gpu_id, model_ref,
             profile_id, data_profile_id, purpose, memory_mib, compute_units, workload_revision)
         SELECT workload_id, replica_index, gpu_id, model_ref, profile_id, data_profile_id,
             purpose, memory_mib, compute_units, workload_revision
         FROM jsonb_to_recordset($1) AS n({ASSIGNMENT_COLUMNS})
         ON CONFLICT (workload_id, replica_index) DO UPDATE SET
             gpu_id = EXCLUDED.gpu_id, model_ref = EXCLUDED.model_ref,
             profile_id = EXCLUDED.profile_id, data_profile_id = EXCLUDED.data_profile_id,
             purpose = EXCLUDED.purpose, memory_mib = EXCLUDED.memory_mib,
             compute_units = EXCLUDED.compute_units,
             workload_revision = EXCLUDED.workload_revision
         WHERE (p.gpu_id, p.model_ref, p.profile_id, p.data_profile_id, p.purpose,
                p.memory_mib, p.compute_units, p.workload_revision)
             IS DISTINCT FROM (EXCLUDED.gpu_id, EXCLUDED.model_ref, EXCLUDED.profile_id,
                EXCLUDED.data_profile_id, EXCLUDED.purpose, EXCLUDED.memory_mib,
                EXCLUDED.compute_units, EXCLUDED.workload_revision)"
    ))
    .bind(&next)
    .execute(conn)
    .await?;
    Ok(())
}

/// The most recent decision.
pub async fn latest_decision(conn: &mut PgConnection) -> Result<Option<Latest>> {
    let row: Option<(Uuid, String, String, i64, String)> = sqlx::query_as(
        "SELECT decision_id, stage, outcome, config_revision, scheduling_signature
         FROM placement_decisions ORDER BY sequence DESC LIMIT 1",
    )
    .fetch_optional(conn)
    .await?;
    row.map(
        |(decision_id, stage, solution, config_revision, scheduling_signature)| {
            Ok(Latest {
                decision_id,
                stage,
                solution,
                config_revision: unsigned(config_revision)?,
                scheduling_signature,
            })
        },
    )
    .transpose()
}

/// Records `decision` with its moves and a timeline event of `kind`, and
/// trims both histories. Returns the decision's identity.
async fn record(conn: &mut PgConnection, decision: &Decision, kind: &str) -> Result<Uuid> {
    let decision_id = Uuid::new_v4();
    let plan_version = decision.plan_version.map(signed).transpose()?;
    let facts = decision.facts.as_ref();
    let count = |value: Option<u32>| value.map(i32::try_from).transpose();
    sqlx::query(
        "INSERT INTO placement_decisions (decision_id, stage, outcome, plan_version,
             config_revision, scheduling_signature, summary, reason_codes, moved_replicas,
             new_replicas, retained_replicas, pre_plan_free_memory_mib, pre_plan_largest_gap_mib)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(decision_id)
    .bind(decision.stage.as_str())
    .bind(decision.solution.as_str())
    .bind(plan_version)
    .bind(signed(decision.config_revision)?)
    .bind(&decision.scheduling_signature)
    .bind(&decision.summary)
    .bind(&decision.reason_codes)
    .bind(count(facts.map(|f| f.moved_replicas))?)
    .bind(count(facts.map(|f| f.new_replicas))?)
    .bind(count(facts.map(|f| f.retained_replicas))?)
    .bind(
        facts
            .map(|f| signed(f.pre_plan_free_memory_mib))
            .transpose()?,
    )
    .bind(
        facts
            .map(|f| signed(f.pre_plan_largest_gap_mib))
            .transpose()?,
    )
    .execute(&mut *conn)
    .await?;
    if let Some(facts) = facts.filter(|facts| !facts.moves.is_empty()) {
        sqlx::query(
            "INSERT INTO placement_decision_moves (decision_id, replica_id, from_gpu_id,
                 to_gpu_id, reason)
             SELECT $1, replica_id, from_gpu_id, to_gpu_id, reason
             FROM jsonb_to_recordset($2)
                 AS m(replica_id text, from_gpu_id uuid, to_gpu_id uuid, reason text)",
        )
        .bind(decision_id)
        .bind(serde_json::to_value(&facts.moves)?)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query(
        "INSERT INTO fleet_events (component, kind, message, decision_id, plan_version)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(COMPONENT)
    .bind(kind)
    .bind(&decision.summary)
    .bind(decision_id)
    .bind(plan_version)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM placement_decisions WHERE decision_id IN (
             SELECT decision_id FROM placement_decisions ORDER BY sequence DESC OFFSET $1)",
    )
    .bind(DECISION_HISTORY)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM fleet_events WHERE event_id IN (
             SELECT event_id FROM fleet_events ORDER BY sequence DESC OFFSET $1)",
    )
    .bind(EVENT_HISTORY)
    .execute(conn)
    .await?;
    Ok(decision_id)
}

/// Saves `assignments` as plan `decision.plan_version` and records `decision`
/// as the one that produced it. A scenario load also names its `scenario`.
async fn save_plan(
    conn: &mut PgConnection,
    scenario: Option<&str>,
    assignments: &[Assignment],
    decision: &Decision,
    kind: &str,
) -> Result<Uuid> {
    let version = decision
        .plan_version
        .context("a saved plan has a version")?;
    replace_assignments(conn, assignments).await?;
    let decision_id = record(conn, decision, kind).await?;
    // The role that commits proposals may write the plan columns only.
    let sql = if scenario.is_some() {
        "UPDATE fleet_state SET plan_version = $1, plan_decision_id = $2,
             plan_config_revision = $3, plan_committed_at = clock_timestamp(), scenario = $5
         WHERE fleet_id = $4"
    } else {
        "UPDATE fleet_state SET plan_version = $1, plan_decision_id = $2,
             plan_config_revision = $3, plan_committed_at = clock_timestamp()
         WHERE fleet_id = $4"
    };
    let mut update = sqlx::query(sql)
        .bind(signed(version)?)
        .bind(decision_id)
        .bind(signed(decision.config_revision)?)
        .bind(FLEET_ID);
    if let Some(scenario) = scenario {
        update = update.bind(scenario);
    }
    ensure!(
        update.execute(conn).await?.rows_affected() == 1,
        "fleet state is missing"
    );
    Ok(decision_id)
}

/// The answer to a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub outcome: Outcome,
    /// The decision that records the outcome, or the saved plan's decision
    /// when the plan is current.
    pub decision_id: Option<Uuid>,
    /// The saved plan's version after the proposal was handled.
    pub plan_version: u64,
}

/// Evaluates `proposal` against the database and applies the verdict, in one
/// transaction under the fleet lock.
pub async fn submit(pool: &PgPool, proposal: &Proposal) -> Result<Answer> {
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    let fleet = initialized_fleet(&mut tx).await?;
    let config = configuration(&mut tx).await?;
    let saved = assignments(&mut tx).await?;
    let latest = latest_decision(&mut tx).await?;
    let verdict = proposal::evaluate(&config, &fleet, &saved, latest.as_ref(), proposal);
    let outcome = verdict.outcome();
    let answer = |decision_id, plan_version| Answer {
        outcome,
        decision_id,
        plan_version,
    };
    match verdict {
        Verdict::Superseded => Ok(answer(None, fleet.plan_version)),
        Verdict::Waiting(reason) => {
            tracing::info!(
                config_revision = fleet.config_revision,
                plan_version = fleet.plan_version,
                %reason,
                "placement proposal is waiting"
            );
            Ok(answer(None, fleet.plan_version))
        }
        Verdict::Current => Ok(answer(fleet.plan_decision_id, fleet.plan_version)),
        Verdict::Recorded { decision_id, .. } => Ok(answer(Some(decision_id), fleet.plan_version)),
        Verdict::Commit {
            assignments,
            decision,
        } => {
            let kind = decision.event_kind();
            let decision_id = save_plan(&mut tx, None, &assignments, &decision, kind).await?;
            tx.commit().await?;
            tracing::info!(%decision_id, summary = %decision.summary, "plan committed");
            Ok(answer(
                Some(decision_id),
                decision.plan_version.unwrap_or(fleet.plan_version),
            ))
        }
        Verdict::Record { decision, .. } => {
            let decision_id = record(&mut tx, &decision, decision.event_kind()).await?;
            tx.commit().await?;
            tracing::info!(%decision_id, summary = %decision.summary, "placement decision recorded");
            Ok(answer(Some(decision_id), fleet.plan_version))
        }
    }
}

/// Replaces the fleet with scenario `name`: its configuration with new GPU
/// and workload identities, and its plan as the next plan version, current
/// for the loaded configuration. The decision history and the timeline start
/// again. The caller's transaction makes it one step.
pub async fn load_scenario(conn: &mut PgConnection, name: &str) -> Result<FleetState> {
    lock(conn).await?;
    let previous = initialized_fleet(conn).await?;
    let fixture = fixtures::load(name)?;
    for table in [
        "placement_decision_moves",
        "placement_decisions",
        "fleet_events",
        "gpu_plan_assignments",
        Table::Workloads.name(),
        Table::Settings.name(),
        Table::Gpus.name(),
        Table::Data.name(),
        Table::Policies.name(),
        Table::Clusters.name(),
    ] {
        sqlx::query(&format!("DELETE FROM {table}"))
            .execute(&mut *conn)
            .await?;
    }
    for v in fixture.configuration.clusters.values() {
        insert(conn, Table::Clusters, v).await?;
    }
    for v in fixture.configuration.policies.values() {
        insert(conn, Table::Policies, v).await?;
    }
    for v in fixture.configuration.data_profiles.values() {
        insert(conn, Table::Data, v).await?;
    }
    for v in fixture.configuration.gpus.values() {
        insert(conn, Table::Gpus, v).await?;
    }
    for v in fixture.settings.values() {
        insert(conn, Table::Settings, v).await?;
    }
    for v in fixture.configuration.workloads.values() {
        insert(conn, Table::Workloads, v).await?;
    }
    let config = configuration(conn).await?;
    ensure!(
        config == fixture.configuration,
        "fixture database representation differs"
    );
    reference_assessment(&config)?.validate_plan(&config, &fixture.assignments)?;
    // The triggers have counted the rows deleted and inserted above.
    let loaded = initialized_fleet(conn).await?;
    let version = previous
        .plan_version
        .checked_add(1)
        .context("plan version exhausted")?;
    let decision = Decision::scenario(name, version, loaded.config_revision);
    save_plan(
        conn,
        Some(name),
        &fixture.assignments,
        &decision,
        "scenario-loaded",
    )
    .await?;
    initialized_fleet(conn).await
}

/// Applies the migrations and, in a database without a fleet, loads the
/// baseline scenario.
pub async fn initialize(pool: &PgPool) -> Result<()> {
    sqlx::migrate!("../../migrations").run(pool).await?;
    let mut tx = pool.begin().await?;
    lock(&mut tx).await?;
    if fleet_state(&mut tx).await?.is_none() {
        let config = configuration(&mut tx).await?;
        ensure!(
            config == Configuration::default(),
            "refusing to seed a nonempty uninitialized database"
        );
        sqlx::query(
            "INSERT INTO fleet_state (fleet_id, scenario, config_revision, plan_version,
                 plan_decision_id, plan_config_revision, plan_committed_at)
             VALUES ($1, 'baseline', 0, 0, NULL, 0, clock_timestamp())",
        )
        .bind(FLEET_ID)
        .execute(&mut *tx)
        .await?;
        load_scenario(&mut tx, "baseline").await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn set_columns_are_written_sorted() -> Result<()> {
        assert_eq!(
            sorted_set(&json!(["westeurope", "eastus", "northeurope"]))?,
            json!(["eastus", "northeurope", "westeurope"])
        );
        assert_eq!(sorted_set(&json!([]))?, json!([]));
        // A duplicate is kept; the database refuses it.
        assert_eq!(sorted_set(&json!(["b", "a", "b"]))?, json!(["a", "b", "b"]));
        for invalid in [
            json!("{westeurope}"),
            json!(null),
            json!([1]),
            json!([["a"]]),
            json!({"a": 1}),
        ] {
            assert!(sorted_set(&invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn set_columns_are_the_list_columns_of_the_schema() {
        for table in [
            Table::Clusters,
            Table::Policies,
            Table::Data,
            Table::Gpus,
            Table::Settings,
            Table::Workloads,
        ] {
            assert!(table.sets().iter().all(|c| table.columns().contains(c)));
            assert!(table.editable().iter().all(|c| table.columns().contains(c)));
        }
        assert_eq!(Table::Policies.sets(), Table::Policies.editable());
    }
}
