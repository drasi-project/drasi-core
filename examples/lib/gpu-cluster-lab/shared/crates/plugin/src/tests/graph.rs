// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The simulator in a DrasiLib graph: table rows and policy decisions go in
//! through two relays, and queries read its records back.
//!
//! The lab's database source delivers a commit as one envelope. The
//! application source used here delivers one row per envelope, so every
//! batch ends with the `fleet_state` row: the row that names the plan
//! version arrives when the rows of that plan are complete.

use super::lab::{inserts, replaces, Lab};
use crate::rows::table;
use anyhow::{Context, Result};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{ApplicationContext, ApplicationSource, ApplicationSourceHandle};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::ConstructedComponent;
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::test_support::results;
use drasi_lib::{ComponentName, DrasiLib};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::types::models::SourceChange;
use serde_json::{json, Value};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);

/// The two inputs and the relays that hold their current rows.
const INPUTS: &str = r#"
version: 1
instance: {id: gpu-lab-graph}
sources:
  postgres: {kind: drasi.source/application}
  decisions: {kind: drasi.source/application}
continuousModels:
  tables:
    kind: drasi.continuous-model/stateful-middleware
    inputs: [postgres]
    config: {middleware: [], pipeline: []}
  policy:
    kind: drasi.continuous-model/stateful-middleware
    inputs: [decisions]
    config: {middleware: [], pipeline: []}
  held-tables:
    kind: drasi.continuous-model/query
    inputs: [tables]
    config:
      query: |
        MATCH (f:fleet_state) RETURN f.fleet_id AS fleet_id, f.plan_version AS plan_version
  held-decisions:
    kind: drasi.continuous-model/query
    inputs: [policy]
    config:
      query: |
        MATCH (p:PlacementEligibility) RETURN p.id AS id
"#;

/// The simulator, declared as a definition declares it, and its readers.
const SIMULATOR: &str = r#"
  simulator:
    kind: gpu-lab.continuous-model/telemetry-simulator
    inputs: [tables, policy]
  samples:
    kind: drasi.continuous-model/query
    inputs: [simulator]
    config:
      query: |
        MATCH (s:GpuSample)
        RETURN s.gpu_id AS gpu_id, s.report_sequence AS report_sequence,
               s.report_time_ms AS report_time_ms,
               s.applied_plan_version AS applied_plan_version,
               s.managed_memory_mib AS managed_memory_mib
  executions:
    kind: drasi.continuous-model/query
    inputs: [simulator]
    config:
      query: |
        MATCH (e:PolicyEnforcement)
        RETURN e.id AS id, e.state AS state, e.reason AS reason, e.gpu_id AS gpu_id,
               e.applied_plan_version AS applied_plan_version
  applied:
    kind: drasi.continuous-model/query
    inputs: [simulator]
    config:
      query: |
        MATCH (p:AppliedPlan)
        RETURN p.fleet_id AS fleet_id, p.source_ready AS source_ready,
               p.config_revision AS config_revision,
               p.application.applied_plan_version AS applied_plan_version,
               p.application.error AS error
  timeline:
    kind: drasi.continuous-model/query
    inputs: [tables, simulator]
    config:
      query: |
        MATCH (e:fleet_events)
        RETURN e.event_id AS event_id, e.sequence AS sequence, e.component AS component,
               e.kind AS kind, e.message AS message, e.plan_version AS plan_version,
               e.time_ms AS time_ms
"#;

struct Graph {
    core: DrasiLib,
    tables: ApplicationSourceHandle,
    decisions: ApplicationSourceHandle,
}

impl Graph {
    async fn start(definition: &str) -> Result<Self> {
        let mut plugins = PluginRegistry::new();
        for definition in [
            drasi_continuous_model_query::plugin(),
            drasi_continuous_model_middleware::plugin(),
            crate::plugin(),
        ] {
            plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
        }
        let mut builder = DrasiLib::builder()
            .with_component_factories(plugins.factory_registry()?)
            .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(HostManagementResources::new(
                &plugins,
                drasi_continuous_model_query::default_middleware_registry(),
            )?))
            .with_definition(GraphDefinition::from_yaml(definition)?);
        let mut slots = Vec::new();
        for source in ["postgres", "decisions"] {
            let slot: Arc<Mutex<Option<ApplicationSourceHandle>>> = Arc::default();
            let constructed = slot.clone();
            builder =
                builder.with_application_component(source, move |context: ApplicationContext| {
                    let (source, handle) = ApplicationSource::channel_for(
                        &context,
                        const { NonZeroUsize::new(4096).unwrap() },
                    )?;
                    *constructed.lock_checked("source handle")? = Some(handle);
                    Ok(ConstructedComponent::source(Box::new(source)))
                });
            slots.push(slot);
        }
        let core = builder.build().await?;
        core.start().await?;
        let mut handles = Vec::new();
        for slot in slots {
            handles.push(
                tokio::time::timeout(WAIT, async {
                    loop {
                        if let Some(handle) = slot.lock_checked("source handle")?.clone() {
                            return anyhow::Ok(handle);
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .context("an input was not constructed")??,
            );
        }
        let decisions = handles.pop().context("decisions")?;
        let tables = handles.pop().context("tables")?;
        Ok(Self {
            core,
            tables,
            decisions,
        })
    }

    async fn rows(&self, query: &str, reached: impl Fn(&[Value]) -> bool) -> Result<Vec<Value>> {
        results::wait_query_rows_by_name(&self.core, query, WAIT, reached).await
    }

    /// Waits until every replica runs under plan `version`.
    async fn running(&self, version: &str) -> Result<Vec<Value>> {
        self.rows("applied", |rows| {
            rows.len() == 1
                && rows[0]["applied_plan_version"] == json!(version)
                && rows[0]["source_ready"] == json!(true)
                && rows[0]["error"].is_null()
        })
        .await?;
        self.rows("executions", |rows| {
            rows.len() == 8
                && rows.iter().all(|row| {
                    row["state"] == json!("running")
                        && row["applied_plan_version"] == json!(version)
                })
        })
        .await
    }
}

/// Moves the change of the `fleet_state` row to the end of `changes`.
fn fleet_last(changes: Vec<SourceChange>) -> Vec<SourceChange> {
    let (fleet, mut rows): (Vec<_>, Vec<_>) = changes.into_iter().partition(|change| {
        matches!(
            change,
            SourceChange::Insert { element } | SourceChange::Replace { element }
                if element.metadata().labels.iter().any(|label| &**label == table::FLEET)
        )
    });
    rows.extend(fleet);
    rows
}

/// The baseline scenario with every GPU reporting four times a second.
fn scenario() -> Result<Lab> {
    let mut lab = Lab::baseline()?;
    for settings in lab.settings.values_mut() {
        settings.interval_ms = 250;
    }
    Ok(lab)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_graph_feeds_the_simulator_and_reads_its_records() -> Result<()> {
    let lab = scenario()?;
    // Everything starts on empty inputs; the rows arrive as live changes.
    let graph = Graph::start(&format!("{INPUTS}{SIMULATOR}")).await?;
    graph
        .decisions
        .send_batch(inserts(lab.decisions()?))
        .await?;
    graph
        .tables
        .send_batch(fleet_last(inserts(lab.tables()?)))
        .await?;

    let executions = graph.running("1").await?;
    assert!(executions
        .iter()
        .all(|row| row["reason"] == json!("current-plan-allowed")));
    let applied = graph.rows("applied", |rows| rows.len() == 1).await?;
    assert_eq!(applied[0]["fleet_id"], json!("demo"));
    assert_eq!(applied[0]["config_revision"], json!("1"));

    // Reports keep coming, each GPU on its interval.
    let samples = graph
        .rows("samples", |rows| {
            rows.len() == 6
                && rows.iter().all(|row| {
                    text(&row["report_sequence"])
                        .parse::<u64>()
                        .is_ok_and(|n| n >= 3)
                })
        })
        .await?;
    assert!(samples
        .iter()
        .all(|row| row["applied_plan_version"] == json!("1")));

    // The timeline holds the database's events and the simulator's alike.
    let timeline = graph
        .rows("timeline", |rows| {
            rows.iter().any(|row| row["kind"] == json!("applied"))
                && rows.iter().any(|row| row["event_id"] == json!("db/1"))
        })
        .await?;
    let applied = timeline
        .iter()
        .find(|row| row["kind"] == json!("applied"))
        .context("applied event")?;
    assert_eq!(applied["component"], json!("simulator"));
    assert!(text(&applied["event_id"]).starts_with("sim/"));
    assert!(applied["sequence"].is_number() && applied["time_ms"].is_number());
    assert_eq!(applied["plan_version"].as_f64(), Some(1.0));
    assert!(timeline.iter().any(|row| {
        row["kind"] == json!("component-status") && row["message"] == json!("simulator: running")
    }));

    // A new plan: one replica moves.
    let next = lab.moved()?;
    graph
        .tables
        .send_batch(fleet_last(lab.plan_changes(&next)?))
        .await?;
    let executions = graph.running("2").await?;
    let embeddings = lab.workload_id("embeddings")?;
    let moved = executions
        .iter()
        .find(|row| row["id"] == json!(format!("{embeddings}/1")))
        .context("moved replica")?;
    assert_eq!(
        moved["gpu_id"],
        json!(lab.gpu_id("inference-a/1")?.to_string())
    );
    graph
        .rows("timeline", |rows| {
            rows.iter().any(|row| row["kind"] == json!("replica-moved"))
        })
        .await?;
    let target = lab.gpu_id("inference-a/1")?.to_string();
    graph
        .rows("samples", |rows| {
            rows.iter().any(|row| {
                row["gpu_id"] == json!(target)
                    && row["applied_plan_version"] == json!("2")
                    && row["managed_memory_mib"].as_f64() == Some(28672.0)
            })
        })
        .await?;

    // A deny decision fences; an allow decision resumes.
    let chat = lab.workload_id("chat")?;
    let deny = next.decision(
        chat,
        "eu-primary",
        "decided",
        Some("deny"),
        &["region-not-permitted"],
    )?;
    graph.decisions.send_batch(replaces([deny])).await?;
    let executions = graph
        .rows("executions", |rows| {
            rows.iter()
                .filter(|row| row["state"] == json!("fenced"))
                .count()
                == 2
        })
        .await?;
    for row in &executions {
        let fenced = text(&row["id"]).starts_with(&chat.to_string());
        assert_eq!(
            row["state"],
            json!(if fenced { "fenced" } else { "running" })
        );
    }
    graph
        .rows("applied", |rows| {
            rows.len() == 1 && rows[0]["error"] == json!("target prohibited by policy")
        })
        .await?;
    let allow = next.decision(chat, "eu-primary", "decided", Some("allow"), &[])?;
    graph.decisions.send_batch(replaces([allow])).await?;
    graph.running("2").await?;

    graph.core.shutdown().await.result?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_simulator_added_to_a_graph_starts_from_the_rows_its_inputs_hold() -> Result<()> {
    let lab = scenario()?;
    // The inputs hold the scenario before there is a simulator.
    let graph = Graph::start(INPUTS).await?;
    graph.tables.send_batch(inserts(lab.tables()?)).await?;
    graph
        .decisions
        .send_batch(inserts(lab.decisions()?))
        .await?;
    graph.rows("held-tables", |rows| rows.len() == 1).await?;
    graph.rows("held-decisions", |rows| rows.len() == 4).await?;

    graph
        .core
        .apply(GraphDefinition::from_yaml(&format!("{INPUTS}{SIMULATOR}"))?)
        .options(ApplyOptions {
            mode: ApplyMode::Merge,
            ..Default::default()
        })
        .await?;

    // It runs from that state: no row is sent again.
    graph.running("1").await?;
    graph.rows("samples", |rows| rows.len() == 6).await?;
    let applied = graph.rows("applied", |rows| rows.len() == 1).await?;
    assert_eq!(applied[0]["config_revision"], json!("1"));

    // Changes after its start reach it as well.
    let next = lab.moved()?;
    graph
        .tables
        .send_batch(fleet_last(lab.plan_changes(&next)?))
        .await?;
    graph.running("2").await?;

    // Stopped, it misses a plan; started again, it has it from its inputs.
    let simulator = graph
        .core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new("simulator")?)?;
    simulator.stop().await?;
    let mut third = lab.clone();
    third.plan_version = 3;
    graph
        .tables
        .send_batch(fleet_last(next.plan_changes(&third)?))
        .await?;
    graph
        .rows("held-tables", |rows| {
            rows.len() == 1 && rows[0]["plan_version"].as_f64() == Some(3.0)
        })
        .await?;
    simulator.start().await?;
    graph.running("3").await?;
    let timeline = graph
        .rows("timeline", |rows| {
            rows.iter()
                .filter(|row| row["kind"] == json!("applied"))
                .count()
                >= 2
        })
        .await?;
    assert!(timeline
        .iter()
        .all(|row| row["component"] == json!("simulator") || row["event_id"] == json!("db/1")));

    graph.core.shutdown().await.result?;
    Ok(())
}
