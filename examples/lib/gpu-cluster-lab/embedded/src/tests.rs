// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The host's plugins cover the lab's graph, and the graph, run in process
//! with the database's rows fed by the test, plans a fleet: its proposals
//! satisfy the control service's own evaluation and its UI queries the
//! control service's readiness rule.

use super::*;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::application::{ApplicationContext, ApplicationSource, ApplicationSourceHandle};
use drasi_lib::graph::ConstructedComponent;
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::test_support::results;
use gpu_contracts::fixtures::{self, Fixture, Row};
use gpu_contracts::{policy, Assignment, FleetState, FLEET_ID};
use gpu_control::proposal::{self, Proposal, Verdict};
use gpu_control::readiness::{self, Ready, Views};
use serde_json::Value;
use std::sync::{Mutex, Once};
use uuid::Uuid;

/// How long the graph may take to reach a state. GPUs report every second.
const WAIT: Duration = Duration::from_secs(60);
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// Where the test that builds the host's own instance keeps its store.
fn state_directory() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("gpu-runtime-tests-{}", std::process::id()))
}

/// The environment the definition reads. Every test sets the same values
/// before it reads any.
fn environment() {
    static SET: Once = Once::new();
    SET.call_once(|| {
        let state = state_directory();
        for (name, value) in [
            ("PGHOST", "localhost"),
            ("REPLICATION_PASSWORD", "replication-password"),
            ("GPU_STATE_DIR", &*state.to_string_lossy()),
            (
                "PLAN_ENDPOINT",
                "http://localhost:5400/internal/placement-proposals",
            ),
            ("INTERNAL_TOKEN", TOKEN),
        ] {
            std::env::set_var(name, value);
        }
    });
}

/// The Drasi Server example that runs the same graph with the stock Server.
fn server_directory() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../drasi-server/examples/gpu-cluster-lab/server")
}

/// The definition as both hosts run it compiles against the plugins this
/// host links, the PostgreSQL source and the stores included. The Drasi
/// Server example's configuration names the same file.
#[test]
fn the_definition_compiles_with_the_linked_plugins() -> Result<()> {
    environment();
    let directory = server_directory();
    let mut config: Value =
        serde_yaml::from_str(&std::fs::read_to_string(directory.join("server.yaml"))?)?;
    // The Server reads the file relative to its working directory, which is
    // the example's directory.
    let instance = &mut config["instances"][0];
    let file = instance["definitionFile"]
        .as_str()
        .context("the example names a definition file")?;
    let file = directory.join(file).canonicalize()?;
    ensure!(
        std::fs::read_to_string(&file)? == DEFINITION,
        "the Server example runs another definition than this host: {}",
        file.display()
    );
    instance["definitionFile"] = json!(file);
    let config: drasi_server::config::DrasiServerConfig = serde_json::from_value(config)?;
    config.validate()?;
    let reports = drasi_server::config::validation::check_definitions(&config, &plugins()?);
    ensure!(reports.len() == 1, "one instance, one report");
    let report = &reports[0];
    ensure!(report.error.is_none(), "{:?}", report.error);
    assert_eq!(report.instance_id.as_deref(), Some(INSTANCE));
    let definition: Value = serde_yaml::from_str(DEFINITION)?;
    let declared: usize = [
        "sources",
        "bootstrapProviders",
        "continuousModels",
        "reactions",
    ]
    .iter()
    .filter_map(|section| definition[*section].as_object())
    .map(serde_json::Map::len)
    .sum();
    assert_eq!(report.components, declared);
    Ok(())
}

/// This host builds its instance from the definition as it is, with the
/// stores, the PostgreSQL source and the reactions. Nothing is started, so
/// nothing connects.
#[tokio::test(flavor = "multi_thread")]
async fn the_host_builds_its_instance() -> Result<()> {
    environment();
    let core = builder(&plugins()?, GraphDefinition::from_yaml(DEFINITION)?)?
        .build()
        .await?;
    let shutdown = core.shutdown().await;
    std::fs::remove_dir_all(state_directory())?;
    Ok(shutdown?)
}

/// The policy the graph evaluates is the reference policy the control
/// service checks decisions against.
#[test]
fn the_policy_modules_are_the_reference_policy() -> Result<()> {
    let definition: Value = serde_yaml::from_str(DEFINITION)?;
    let modules = definition["continuousModels"]["policy"]["config"]["modules"]
        .as_array()
        .context("the policy's modules")?;
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shared/policies");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&directory)? {
        files.push(entry?.file_name().to_string_lossy().into_owned());
    }
    files.sort();
    let mut names = Vec::new();
    for module in modules {
        let name = module["name"].as_str().context("a module's name")?;
        assert_eq!(
            module["source"].as_str(),
            Some(std::fs::read_to_string(directory.join(name))?.as_str()),
            "{name}"
        );
        names.push(name.to_owned());
    }
    names.sort();
    assert_eq!(names, files);
    Ok(())
}

/// The bodies the `plan-proposals` reaction posted, oldest first.
type Posted = Arc<Mutex<Vec<Vec<u8>>>>;

/// A stand-in for the control service's proposal endpoint: it keeps every
/// body posted with the internal token. Returns its URL.
async fn proposal_endpoint(posted: Posted) -> Result<String> {
    use axum::http::{header::AUTHORIZATION, HeaderMap, StatusCode};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!(
        "http://{}/internal/placement-proposals",
        listener.local_addr()?
    );
    let receive = move |headers: HeaderMap, body: axum::body::Bytes| async move {
        let authorized = headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            == Some(&format!("Bearer {TOKEN}"));
        if !authorized {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "forbidden"})));
        }
        if let Ok(mut posted) = posted.lock() {
            posted.push(body.to_vec());
        }
        (
            StatusCode::OK,
            Json(json!({"outcome": "current", "decision_id": null, "plan_version": 1})),
        )
    };
    let app = Router::new().route(
        "/internal/placement-proposals",
        axum::routing::post(receive),
    );
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            eprintln!("the proposal endpoint failed: {error}");
        }
    });
    Ok(url)
}

/// The lab's definition with the database replaced by an application source
/// the test feeds, state kept in memory, proposals posted to `endpoint` and
/// no UI stream.
fn definition(endpoint: &str) -> Result<Value> {
    let mut definition: Value = serde_yaml::from_str(DEFINITION)?;
    let object = definition.as_object_mut().context("the definition")?;
    object.remove("stateStores");
    object.remove("bootstrapProviders");
    object.insert(
        "sources".into(),
        json!({"postgres": {"kind": "drasi.source/application"}}),
    );
    definition["continuousModels"]["tables"]
        .as_object_mut()
        .context("the relay")?
        .remove("stateStore");
    let reactions = definition["reactions"]
        .as_object_mut()
        .context("the reactions")?;
    reactions.remove("gpu-demo-ui").context("the UI stream")?;
    definition["reactions"]["plan-proposals"]["config"]["url"] = json!(endpoint);
    Ok(definition)
}

/// A running lab: the instance, the database's side of the application
/// source and what the graph posted.
struct Lab {
    core: DrasiLib,
    database: ApplicationSourceHandle,
    posted: Posted,
}

impl Lab {
    /// Starts an instance of `components`, a function of the test's
    /// definition that may leave components out.
    async fn start(shape: impl FnOnce(&mut Value)) -> Result<(Self, Value)> {
        environment();
        let posted = Posted::default();
        let full = definition(&proposal_endpoint(posted.clone()).await?)?;
        let mut first = full.clone();
        shape(&mut first);
        let slot: Arc<Mutex<Option<ApplicationSourceHandle>>> = Arc::default();
        let constructed = slot.clone();
        let core = builder(
            &plugins()?,
            GraphDefinition::from_yaml(&serde_json::to_string(&first)?)?,
        )?
        .with_application_component("postgres", move |context: ApplicationContext| {
            let (source, handle) = ApplicationSource::channel_for(
                &context,
                const { std::num::NonZeroUsize::new(1024).unwrap() },
            )?;
            if let Ok(mut slot) = constructed.lock() {
                *slot = Some(handle);
            }
            Ok(ConstructedComponent::source(Box::new(source)))
        })
        .build()
        .await?;
        core.start().await?;
        let database = slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .context("the database source was not built")?;
        Ok((
            Self {
                core,
                database,
                posted,
            },
            full,
        ))
    }

    /// Commits `rows`. The application source sends one change at a time,
    /// where the database's source sends a commit whole, so the fleet's
    /// stamps go last: no reader sees them before the rows they describe.
    async fn commit(&self, mut rows: Vec<SourceChange>) -> Result<()> {
        rows.sort_by_key(|change| match change {
            SourceChange::Insert { element } | SourceChange::Replace { element } => element
                .metadata()
                .labels
                .iter()
                .any(|label| &**label == "fleet_state"),
            _ => false,
        });
        Ok(self.database.send_batch(rows).await?)
    }

    async fn rows(&self, query: &str, reached: impl Fn(&[Value]) -> bool) -> Result<Vec<Value>> {
        results::wait_query_rows_by_name(&self.core, query, WAIT, reached).await
    }

    /// What the control service decides about the graph's latest proposals:
    /// the first verdict `wanted` accepts, for a database that holds
    /// `fixture` with `fleet` as its stamps. As the service does, it leaves
    /// answers for older stamps and answers that are not consistent yet to
    /// the ones that follow.
    async fn verdict(
        &self,
        fixture: &Fixture,
        fleet: &FleetState,
        saved: &[Assignment],
        wanted: impl Fn(&Verdict) -> bool,
    ) -> Result<Verdict> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let bodies = self
                .posted
                .lock()
                .map_err(|_| anyhow::anyhow!("the posted bodies"))?
                .clone();
            let mut verdicts = Vec::new();
            for body in &bodies {
                let proposal = Proposal::parse(body)
                    .with_context(|| format!("posted: {}", String::from_utf8_lossy(body)))?;
                let verdict =
                    proposal::evaluate(&fixture.configuration, fleet, saved, None, &proposal);
                if wanted(&verdict) {
                    return Ok(verdict);
                }
                verdicts.push(verdict.outcome());
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "no such verdict among {verdicts:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// How many proposals the graph has posted.
    fn posts(&self) -> usize {
        self.posted.lock().map_or(0, |posted| posted.len())
    }

    /// Waits until the UI queries satisfy the control service's readiness
    /// rule for `fleet`.
    async fn ready(&self, fleet: &FleetState) -> Result<Ready> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            // A query added a moment ago has no result to read yet.
            let mut rows: [Vec<Value>; 6] = Default::default();
            let mut state = Ok(());
            for (rows, query) in rows.iter_mut().zip(readiness::QUERIES) {
                match results::query_rows_by_name(&self.core, query, WAIT).await {
                    Ok(read) => *rows = read,
                    Err(error) => state = Err(format!("{query}: {error:#}")),
                }
            }
            match state.and_then(|()| readiness::assess(fleet, &Views::new(rows))) {
                Ok(ready) => return Ok(ready),
                Err(reason) => ensure!(
                    tokio::time::Instant::now() < deadline,
                    "the lab did not become ready: {reason}"
                ),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn element(row: &Row) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("postgres", &format!("{}:{}", row.table, row.key)),
            labels: Arc::from([Arc::from(row.table)]),
            effective_from: 1,
        },
        properties: ElementPropertyMap::from(&row.columns),
    }
}

fn inserts(rows: &[Row]) -> Vec<SourceChange> {
    rows.iter()
        .map(|row| SourceChange::Insert {
            element: element(row),
        })
        .collect()
}

/// The fleet's stamps after `revision` configuration changes, with plan
/// `version` saved for that configuration.
fn fleet(scenario: &str, revision: u64, version: u64) -> FleetState {
    FleetState {
        fleet_id: FLEET_ID.into(),
        scenario: scenario.into(),
        config_revision: revision,
        plan_version: version,
        plan_decision_id: Some(Uuid::new_v4()),
        plan_config_revision: revision,
    }
}

/// The scenario's rows as the scenario load commits them: with the decision
/// and the timeline event of its plan.
fn loaded(fixture: &Fixture, fleet: &FleetState) -> Result<Vec<SourceChange>> {
    let mut rows = fixture.rows(fleet)?;
    let decision = fleet.plan_decision_id.context("a loaded plan's decision")?;
    rows.push(Row {
        table: "placement_decisions",
        key: decision.to_string(),
        columns: json!({
            "decision_id": decision, "sequence": 1, "fleet_id": FLEET_ID,
            "stage": "committed", "outcome": "feasible",
            "plan_version": fleet.plan_version, "config_revision": fleet.config_revision,
            "scheduling_signature": "", "summary": "The scenario's plan.",
            "reason_codes": ["fixture-setup"], "moved_replicas": null, "new_replicas": null,
            "retained_replicas": null, "pre_plan_free_memory_mib": null,
            "pre_plan_largest_gap_mib": null,
        }),
    });
    rows.push(Row {
        table: "fleet_events",
        key: "db/1".into(),
        columns: json!({
            "event_id": "db/1", "sequence": 1, "fleet_id": FLEET_ID, "time_ms": 1,
            "component": "control", "kind": "scenario-loaded", "message": "Loaded.",
            "decision_id": decision, "plan_version": fleet.plan_version,
        }),
    });
    Ok(inserts(&rows))
}

/// The whole loop without PostgreSQL: the scenario's saved plan is confirmed
/// and proposed again; a GPU taken out of scheduling gets its replica moved
/// by a proposal the control service would commit; the committed plan is
/// applied and confirmed.
#[tokio::test(flavor = "multi_thread")]
async fn the_graph_plans_and_confirms_a_fleet() -> Result<()> {
    let (lab, _) = Lab::start(|_| {}).await?;
    let fixture = fixtures::load("baseline")?;
    let config = &fixture.configuration;
    let mut state = fleet("baseline", 1, 1);
    lab.commit(loaded(&fixture, &state)?).await?;

    assert_eq!(lab.ready(&state).await?, Ready::Confirmed);
    let hash = policy::bundle_hash();
    let decisions = lab.rows("ui-policy", |rows| !rows.is_empty()).await?;
    assert_eq!(
        decisions.len(),
        config.workloads.len() * config.clusters.len()
    );
    for decision in &decisions {
        assert_eq!(decision["policy_hash"], json!(hash), "{decision}");
    }
    // The solver, moving as little as it can, proposes the saved plan.
    lab.verdict(&fixture, &state, &fixture.assignments, |verdict| {
        *verdict == Verdict::Current
    })
    .await?;

    // A GPU that runs replicas leaves scheduling: one transaction changes
    // its row and the configuration revision.
    let retired = fixture.assignments[0].gpu_id;
    let mut changed = fixture.clone();
    let gpu = changed
        .configuration
        .gpus
        .get_mut(&retired)
        .context("the replica's GPU")?;
    gpu.scheduling_enabled = false;
    gpu.revision += 1;
    // The rows of `rows` that differ from the rows of `before`, replaced.
    let replaced = |before: &[Row], rows: &[Row]| -> Vec<SourceChange> {
        rows.iter()
            .filter(|row| !before.contains(row))
            .map(|row| SourceChange::Replace {
                element: element(row),
            })
            .collect()
    };
    let loaded_rows = fixture.rows(&state)?;
    state.config_revision += 1;
    let edited_rows = changed.rows(&state)?;
    let changes = replaced(&loaded_rows, &edited_rows);
    assert_eq!(changes.len(), 2, "the GPU's row and the stamps");
    lab.commit(changes).await?;
    let Verdict::Commit { assignments, .. } = lab
        .verdict(&changed, &state, &fixture.assignments, |verdict| {
            matches!(verdict, Verdict::Commit { .. })
        })
        .await?
    else {
        anyhow::bail!("a verdict other than the one waited for");
    };
    // Only the replicas of the retired GPU move.
    assert!(assignments.iter().all(|a| a.gpu_id != retired));
    let on_retired = |a: &&Assignment| a.gpu_id == retired;
    let moved = fixture.assignments.iter().filter(on_retired).count();
    let differs = |a: &&Assignment| !fixture.assignments.contains(a);
    assert_eq!(assignments.iter().filter(differs).count(), moved);
    // Until that plan is saved, the lab is not ready: the saved plan is no
    // longer the solver's answer.
    lab.rows(
        "ui-placements",
        |rows| matches!(rows, [row] if row["status"] == "awaiting-plan"),
    )
    .await?;
    let views = Views::new([
        lab.rows("ui-status", |_| true).await?,
        lab.rows("ui-resilience", |_| true).await?,
        lab.rows("ui-policy", |_| true).await?,
        lab.rows("ui-workloads", |_| true).await?,
        lab.rows("ui-placements", |_| true).await?,
        lab.rows("ui-decisions", |_| true).await?,
    ]);
    assert!(readiness::assess(&state, &views).is_err(), "{views:?}");

    // The control service saves it: the plan rows that changed and the stamps.
    state.plan_version += 1;
    state.plan_config_revision = state.config_revision;
    state.plan_decision_id = Some(Uuid::new_v4());
    changed.assignments = assignments;
    let changes = replaced(&edited_rows, &changed.rows(&state)?);
    assert_eq!(
        changes.len(),
        moved + 1,
        "the moved replicas and the stamps"
    );
    lab.commit(changes).await?;
    assert_eq!(lab.ready(&state).await?, Ready::Confirmed);
    lab.verdict(&changed, &state, &changed.assignments, |verdict| {
        *verdict == Verdict::Current
    })
    .await?;

    // Every answer the graph posted was a whole one: the solver's status
    // row carries its solution, so no proposal holds part of a plan.
    let required: usize = config.workloads.values().map(|w| w.replicas as usize).sum();
    for body in lab
        .posted
        .lock()
        .map_err(|_| anyhow::anyhow!("posted"))?
        .iter()
    {
        let proposal = Proposal::parse(body)?;
        if proposal.status == "optimal" {
            assert_eq!(proposal.assignments.len(), required, "{proposal:?}");
        }
    }
    assert!(
        lab.posts() < 20,
        "{} proposals for three plans",
        lab.posts()
    );
    lab.core.shutdown().await?;
    Ok(())
}

/// Components that start after the database's rows arrived take them as
/// their starting state: the relay runs alone first, then the rest of the
/// graph is added, as after a restart of the host with a full store.
#[tokio::test(flavor = "multi_thread")]
async fn the_graph_starts_from_rows_the_relay_already_holds() -> Result<()> {
    let (lab, full) = Lab::start(|definition| {
        if let Some(models) = definition["continuousModels"].as_object_mut() {
            models.retain(|name, _| name == "tables");
            // The test's own view of the row committed last.
            models.insert(
                "committed-stamps".into(),
                json!({
                    "kind": "drasi.continuous-model/query",
                    "inputs": ["tables"],
                    "config": {"query": "MATCH (f:fleet_state) RETURN f.fleet_id AS fleet_id"},
                }),
            );
        }
        if let Some(definition) = definition.as_object_mut() {
            definition.remove("reactions");
        }
    })
    .await?;
    let fixture = fixtures::load("regional-boundary")?;
    let state = fleet("regional-boundary", 4, 2);
    lab.commit(loaded(&fixture, &state)?).await?;
    lab.rows("committed-stamps", |rows| rows.len() == 1).await?;

    lab.core
        .apply_definition(
            &GraphDefinition::from_yaml(&serde_json::to_string(&full)?)?,
            ApplyOptions {
                mode: ApplyMode::Merge,
                ..Default::default()
            },
        )
        .await?;
    assert_eq!(lab.ready(&state).await?, Ready::Confirmed);
    lab.verdict(&fixture, &state, &fixture.assignments, |verdict| {
        *verdict == Verdict::Current
    })
    .await?;
    lab.core.shutdown().await?;
    Ok(())
}
