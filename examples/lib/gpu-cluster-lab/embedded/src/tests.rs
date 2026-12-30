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

/// The names of the sources, continuous models and reactions the lab's
/// definition declares: the components DrasiLib lists. Its bootstrap
/// provider is not among them.
fn declared_components() -> Result<Vec<String>> {
    let definition: Value = serde_yaml::from_str(DEFINITION)?;
    let mut names: Vec<String> = ["sources", "continuousModels", "reactions"]
        .iter()
        .filter_map(|section| definition[*section].as_object())
        .flat_map(|section| section.keys().cloned())
        .collect();
    names.sort();
    Ok(names)
}

/// The definition compiles against the plugins this host links, the
/// PostgreSQL source and the stores included: an instance with those
/// plugins finds no fault in it, and nothing in it would wait.
#[tokio::test(flavor = "multi_thread")]
async fn the_definition_compiles_with_the_linked_plugins() -> Result<()> {
    environment();
    let core = DrasiLib::builder()
        .with_id("gpu-demo")
        .with_plugins(&plugins()?)
        .with_predictable_component_ids(true)
        .build()
        .await?;
    let validation = core
        .validate(&GraphDefinition::from_yaml(DEFINITION)?)
        .await?;
    core.shutdown().await.result?;
    ensure!(
        validation.faults.is_empty(),
        "faults: {}",
        validation
            .faults
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    );
    ensure!(
        validation.will_wait.is_empty(),
        "would wait: {:?}",
        validation.will_wait
    );
    Ok(())
}

/// This host builds its instance from the definition as it is, with the
/// stores, the PostgreSQL source and the reactions, and the instance lists
/// every source, continuous model and reaction the definition declares.
/// Nothing is started, so nothing connects.
#[tokio::test(flavor = "multi_thread")]
async fn the_host_builds_its_instance() -> Result<()> {
    environment();
    let core = builder(&plugins()?, GraphDefinition::from_yaml(DEFINITION)?)?
        .build()
        .await?;
    let mut built: Vec<String> = core
        .components(ComponentFilter::all())
        .await?
        .into_iter()
        .map(|component| component.name)
        .collect();
    built.sort();
    let shutdown = core.shutdown().await.result;
    // The store opens its directory when a component first uses it.
    match std::fs::remove_dir_all(state_directory()) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error)?,
        _ => {}
    }
    shutdown?;
    assert_eq!(built, declared_components()?);
    Ok(())
}

/// What each component of the lab's definition reads, and the kinds that
/// make the lab work: only the relay reads the database's source, which it
/// republishes one committed transaction at a time; only the solver's
/// proposal is posted to the control service; the page's stream carries
/// every UI query.
#[test]
fn the_definition_wires_the_lab() -> Result<()> {
    let definition: Value = serde_yaml::from_str(DEFINITION)?;
    let producers = |entry: &Value| -> Vec<String> {
        entry["inputs"]
            .as_array()
            .map(|inputs| {
                inputs
                    .iter()
                    .filter_map(|input| input.as_str().or_else(|| input["from"].as_str()))
                    .map(|from| from.split('.').next().unwrap_or(from).to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut readers = Vec::new();
    for section in ["continuousModels", "reactions"] {
        for (name, entry) in definition[section]
            .as_object()
            .context("a section of components")?
        {
            if producers(entry)
                .iter()
                .any(|producer| producer == "postgres")
            {
                readers.push(name.clone());
            }
        }
    }
    assert_eq!(readers, ["tables"], "only the relay reads the database");
    let kind = |section: &str, name: &str| definition[section][name]["kind"].clone();
    assert_eq!(
        kind("sources", "postgres"),
        "drasi.source/postgres-transactions"
    );
    assert_eq!(
        kind("continuousModels", "tables"),
        "drasi.continuous-model/stateful-middleware"
    );
    assert_eq!(kind("reactions", "plan-proposals"), "drasi.reaction/http");
    assert_eq!(
        producers(&definition["reactions"]["plan-proposals"]),
        ["placement-proposal"]
    );
    assert_eq!(kind("reactions", "gpu-demo-ui"), "drasi.reaction/sse");
    let stream = producers(&definition["reactions"]["gpu-demo-ui"]);
    for query in gpu_contracts::UI_QUERIES {
        assert!(stream.iter().any(|input| input == query), "{query}");
        assert_eq!(
            kind("continuousModels", query),
            "drasi.continuous-model/query"
        );
    }
    Ok(())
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
    lab.core.shutdown().await.result?;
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
        .apply(GraphDefinition::from_yaml(&serde_json::to_string(&full)?)?)
        .options(ApplyOptions {
            mode: ApplyMode::Merge,
            ..Default::default()
        })
        .await?;
    assert_eq!(lab.ready(&state).await?, Ready::Confirmed);
    lab.verdict(&fixture, &state, &fixture.assignments, |verdict| {
        *verdict == Verdict::Current
    })
    .await?;
    lab.core.shutdown().await.result?;
    Ok(())
}

/// A small graph that needs no database: an application source the test
/// holds and a query over it, and, with `waiting`, a query whose input is
/// not in the graph.
const SMALL: &str = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id"}
"#;
const WAITING: &str = r#"
  late-orders:
    kind: drasi.continuous-model/query
    inputs: [shipments]
    config: {query: "MATCH (s:Shipment) RETURN s.id AS id"}
"#;

/// The host's routes over a started instance of `definition`, served on a
/// port of their own: the instance, the source's handle and the address.
async fn serve(
    definition: &str,
) -> Result<(Arc<DrasiLib>, ApplicationSourceHandle, std::net::SocketAddr)> {
    let slot: Arc<Mutex<Option<ApplicationSourceHandle>>> = Arc::default();
    let constructed = slot.clone();
    let core = Arc::new(
        DrasiLib::builder()
            .with_plugins(&plugins()?)
            .with_definition(GraphDefinition::from_yaml(definition)?)
            .with_application_component("orders", move |context: ApplicationContext| {
                let (source, handle) = ApplicationSource::channel_for(
                    &context,
                    const { std::num::NonZeroUsize::new(16).unwrap() },
                )?;
                if let Ok(mut slot) = constructed.lock() {
                    *slot = Some(handle);
                }
                Ok(ConstructedComponent::source(Box::new(source)))
            })
            .build()
            .await?,
    );
    core.start().await?;
    let source = slot
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .context("the source was not built")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = router(core.clone());
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            eprintln!("the host's routes failed: {error}");
        }
    });
    Ok((core, source, address))
}

/// One GET of `path`: the status and the JSON body.
async fn get(address: std::net::SocketAddr, path: &str) -> Result<(u16, Value)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    let response = String::from_utf8(response)?;
    let (head, body) = response
        .split_once("\r\n\r\n")
        .context("an HTTP response")?;
    let status = head.split(' ').nth(1).context("a status line")?.parse()?;
    Ok((status, serde_json::from_str(body)?))
}

/// Reads `/graph` until `reached` accepts it.
async fn graph_until(
    address: std::net::SocketAddr,
    reached: impl Fn(&Value) -> bool,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let (status, body) = get(address, "/graph").await?;
        assert_eq!(status, 200, "{body}");
        if reached(&body) {
            return Ok(body);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "/graph did not reach the state: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The component `name` of a `/graph` body.
fn component<'a>(graph: &'a Value, name: &str) -> &'a Value {
    graph["components"]
        .as_array()
        .and_then(|components| components.iter().find(|c| c["name"] == name))
        .unwrap_or(&Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn health_answers() -> Result<()> {
    let (core, _source, address) = serve(SMALL).await?;
    assert_eq!(
        get(address, "/health").await?,
        (200, json!({"status": "ok"}))
    );
    core.shutdown().await.result?;
    Ok(())
}

/// A running graph: the instance runs, the graph is Settled and every
/// component runs with nothing in its way, in the form the page parses.
#[tokio::test(flavor = "multi_thread")]
async fn graph_shows_a_running_graph() -> Result<()> {
    let (core, _source, address) = serve(SMALL).await?;
    let graph = graph_until(address, |graph| {
        graph["settled"] == true
            && graph["components"].as_array().is_some_and(|components| {
                !components.is_empty() && components.iter().all(|c| c["state"] == "Running")
            })
    })
    .await?;
    assert_eq!(graph["running"], true);
    assert_eq!(
        graph["components"],
        json!([
            {"name": "big-orders", "role": "continuousModel",
             "kind": "drasi.continuous-model/query", "state": "Running", "problem": null},
            {"name": "orders", "role": "source",
             "kind": "drasi.source/application", "state": "Running", "problem": null},
        ])
    );
    core.shutdown().await.result?;
    Ok(())
}

/// A component that waits shows why, in DrasiLib's words: it is not
/// running, and its problem names what it waits for. The rest runs.
#[tokio::test(flavor = "multi_thread")]
async fn graph_shows_why_a_component_waits() -> Result<()> {
    let (core, _source, address) = serve(&format!("{SMALL}{WAITING}")).await?;
    let graph = graph_until(address, |graph| {
        graph["settled"] == true && component(graph, "big-orders")["state"] == "Running"
    })
    .await?;
    let waiting = component(&graph, "late-orders");
    assert_ne!(waiting["state"], "Running", "{graph}");
    assert_eq!(waiting["role"], "continuousModel");
    let problem = waiting["problem"].as_str().context("a problem")?;
    assert!(problem.contains("shipments"), "{problem}");
    let names: Vec<_> = core
        .needs_fixing()
        .await?
        .into_iter()
        .filter(|cause| cause.holds_back.iter().any(|name| name == "late-orders"))
        .map(|cause| cause.to_string())
        .collect();
    assert!(
        names.iter().any(|cause| problem.contains(cause.as_str())),
        "{problem} names none of {names:?}"
    );
    assert_eq!(component(&graph, "orders")["problem"], Value::Null);
    core.shutdown().await.result?;
    Ok(())
}
