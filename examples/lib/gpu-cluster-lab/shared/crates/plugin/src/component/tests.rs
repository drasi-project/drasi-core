// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::rows::table;
use crate::tests::lab::{self, delete, edit, inserts, replaces, Lab, POLICY, TABLES};
use crate::TelemetrySimulatorContinuousModelFactory;
use drasi_plugin_sdk::contracts::{
    BootstrapCompletion, BootstrapWatermark, ComponentId, OutputCursor, OutputReadError,
    SnapshotProvider, StreamId,
};
use drasi_plugin_sdk::types::models::Element;
use drasi_plugin_sdk::{
    lifecycle::{DisposeReason, StateIntent, StopMode},
    testing::contexts,
    Factory,
};

const ID: &str = "0d6f4c1e-8a3b-4f0e-9c55-2f1b7a9e6d11";
/// The wall-clock time at which every test starts.
const UTC: u64 = 1_800_000_000_000;

/// Wall-clock time that follows the test's own (paused) time.
struct TestClock(Instant);

impl Clock for TestClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn utc_ms(&self) -> Result<u64> {
        Ok(UTC + u64::try_from(self.0.elapsed().as_millis())?)
    }
}

/// One input of the simulator: a producer with its own stream and sequence.
struct Feed {
    identity: GraphProducerIdentity,
    stream: StreamId,
    sequence: u64,
}

impl Feed {
    fn new(id: &str, stream: &str) -> Result<Self> {
        let stream = StreamId::try_new(stream)?;
        Ok(Self {
            identity: GraphProducerIdentity::volatile(
                "instance".into(),
                "graph".into(),
                ComponentId::try_new(id)?,
                stream.clone(),
                1,
            )?,
            stream,
            sequence: 0,
        })
    }

    fn at(&self, sequence: u64, changes: &[SourceChange]) -> Result<InputEnvelope> {
        let mut envelope =
            GraphChangeCodec::encode_changes(changes, self.stream.clone(), sequence, None)?;
        GraphProducerProgress::annotate(&mut envelope, &self.identity, sequence)?;
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope,
        })
    }

    fn next(&mut self, changes: &[SourceChange]) -> Result<InputEnvelope> {
        self.sequence += 1;
        self.at(self.sequence, changes)
    }

    /// Where a starting state read now ends on this input.
    fn cut(&self) -> Result<BootstrapWatermark> {
        Ok(BootstrapWatermark::from_output(&OutputCursor::try_new(
            self.identity.clone(),
            self.sequence,
        )?))
    }
}

/// The output as a subscriber holds it: element id to label and properties.
type View = BTreeMap<String, (String, Value)>;

fn properties(element: &Element) -> Value {
    Value::Object(
        element
            .properties()
            .map_iter(|name, value| (name.to_string(), Value::from(value)))
            .collect(),
    )
}

/// The records of `label` that `changes` insert or replace, by key.
fn put(changes: &[SourceChange], label: &str) -> Vec<(String, Value)> {
    let prefix = format!("{label}/");
    changes
        .iter()
        .filter_map(|change| match change {
            SourceChange::Insert { element } | SourceChange::Replace { element } => element
                .metadata()
                .reference
                .element_id
                .strip_prefix(&prefix)
                .map(|key| (key.to_owned(), properties(element))),
            _ => None,
        })
        .collect()
}

/// The keys of the records of `label` that `changes` delete.
fn deleted(changes: &[SourceChange], label: &str) -> Vec<String> {
    let prefix = format!("{label}/");
    changes
        .iter()
        .filter_map(|change| match change {
            SourceChange::Delete { metadata } => {
                assert_eq!(metadata.labels.len(), 1);
                metadata
                    .reference
                    .element_id
                    .strip_prefix(&prefix)
                    .map(str::to_owned)
            }
            _ => None,
        })
        .collect()
}

/// The kind and message of every event in `changes`, in order.
fn events(changes: &[SourceChange]) -> Vec<(String, String)> {
    put(changes, label::EVENTS)
        .into_iter()
        .map(|(_, event)| (text(&event["kind"]), text(&event["message"])))
        .collect()
}

fn kinds(changes: &[SourceChange]) -> Vec<String> {
    events(changes).into_iter().map(|(kind, _)| kind).collect()
}

fn statuses(changes: &[SourceChange]) -> Vec<String> {
    events(changes)
        .into_iter()
        .filter(|(kind, _)| kind == "component-status")
        .map(|(_, message)| message)
        .collect()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

struct Harness {
    simulator: TelemetrySimulatorContinuousModel,
    /// When the test, and with it the simulator's clock, started.
    origin: Instant,
    tables: Feed,
    policy: Feed,
    view: View,
    sequence: u64,
    wakeups: usize,
}

impl Harness {
    fn new(bootstrap: bool) -> Result<Self> {
        let origin = Instant::now();
        Ok(Self {
            simulator: TelemetrySimulatorContinuousModel::with_clock(
                TelemetrySimulatorContinuousModelFactory
                    .metadata()
                    .descriptor(ComponentId::try_new(ID)?)?,
                TelemetrySimulatorContinuousModelConfig::parse(
                    json!({"stream": "simulator/out", "bootstrap": bootstrap}),
                )?,
                Some(&Scope {
                    instance_id: "instance".into(),
                    graph_id: "graph".into(),
                    generation: 1,
                }),
                Arc::new(TestClock(origin)),
            ),
            origin,
            tables: Feed::new("11111111-1111-4111-8111-111111111111", "tables/out")?,
            policy: Feed::new("22222222-2222-4222-8222-222222222222", "policy/out")?,
            view: View::new(),
            sequence: 0,
            wakeups: 0,
        })
    }

    /// Milliseconds since the test started.
    fn elapsed(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// When the simulator next wakes, in milliseconds since the test started.
    fn next_wakeup(&self) -> Option<u64> {
        self.simulator.wake().deadline().map(|deadline| {
            u64::try_from(deadline.saturating_duration_since(self.origin).as_millis())
                .unwrap_or(u64::MAX)
        })
    }

    /// Checks the outputs as a subscriber would and applies them to the view.
    fn absorb(&mut self, outputs: Vec<OutputEnvelope>) -> Result<Vec<SourceChange>> {
        let mut all = Vec::new();
        for output in outputs {
            assert_eq!(output.port.as_str(), "out");
            let progress = GraphProducerProgress::from_envelope(&output.envelope)?
                .context("an output carries its producer's progress")?;
            assert_eq!(progress.sequence(), output.envelope.system().sequence());
            assert_eq!(progress.identity().component_id().as_str(), ID);
            assert_eq!(progress.sequence(), self.sequence + 1);
            self.sequence = progress.sequence();
            let changes = GraphChangeCodec::decode_changes(&output.envelope)?;
            assert!(!changes.is_empty(), "an output carries changes");
            for change in &changes {
                match change {
                    SourceChange::Insert { element } | SourceChange::Replace { element } => {
                        let metadata = element.metadata();
                        assert_eq!(&*metadata.reference.namespace, ID);
                        let id = metadata.reference.element_id.to_string();
                        let known = self.view.insert(
                            id.clone(),
                            (metadata.labels[0].to_string(), properties(element)),
                        );
                        assert_eq!(
                            known.is_some(),
                            matches!(change, SourceChange::Replace { .. }),
                            "{id} is inserted once and then replaced"
                        );
                    }
                    SourceChange::Delete { metadata } => {
                        let id = metadata.reference.element_id.to_string();
                        assert!(self.view.remove(&id).is_some(), "{id} was emitted");
                    }
                    other => anyhow::bail!("unexpected change {other:?}"),
                }
            }
            all.extend(changes);
        }
        Ok(all)
    }

    async fn send_tables(&mut self, changes: Vec<SourceChange>) -> Result<Vec<SourceChange>> {
        let input = self.tables.next(&changes)?;
        let outputs = self.simulator.transform(input).await?;
        self.absorb(outputs)
    }

    async fn send_policy(&mut self, changes: Vec<SourceChange>) -> Result<Vec<SourceChange>> {
        let input = self.policy.next(&changes)?;
        let outputs = self.simulator.transform(input).await?;
        self.absorb(outputs)
    }

    /// Lets `duration` pass, handling every wakeup that falls within it.
    async fn run(&mut self, duration: Duration) -> Result<Vec<SourceChange>> {
        let end = Instant::now() + duration;
        let wake = self.simulator.wakeup_source().context("wakeup source")?;
        let mut changes = Vec::new();
        let mut rounds = 0;
        while tokio::time::timeout_at(end, wake.wait()).await.is_ok() {
            rounds += 1;
            ensure!(rounds < 1_000, "the wakeup does not move forward");
            self.wakeups += 1;
            let outputs = self.simulator.on_wakeup().await?;
            changes.extend(self.absorb(outputs)?);
        }
        Ok(changes)
    }

    async fn run_ms(&mut self, milliseconds: u64) -> Result<Vec<SourceChange>> {
        self.run(Duration::from_millis(milliseconds)).await
    }

    /// Starts a simulator that follows live changes only, gives it the
    /// scenario and runs until the simulation runs. The time is then 100 ms.
    async fn live(lab: &Lab) -> Result<Self> {
        let mut harness = Self::new(false)?;
        harness.simulator.start(&mut contexts::start()).await?;
        harness.send_policy(inserts(lab.decisions()?)).await?;
        harness.send_tables(inserts(lab.tables()?)).await?;
        harness.run_ms(100).await?;
        assert_eq!(harness.status(), "simulator: running");
        Ok(harness)
    }

    /// The snapshot a new subscriber of `out` starts from.
    async fn snapshot(&self) -> Result<View> {
        let reader: Arc<dyn SnapshotProvider> = self
            .simulator
            .output_readers()
            .ports()
            .get(&PortId::output())
            .and_then(|readers| readers.snapshot())
            .cloned()
            .context("snapshot reader")?;
        let snapshot = reader.snapshot().await?;
        assert_eq!(snapshot.cursor().sequence(), self.sequence);
        snapshot
            .records()
            .values()
            .map(|record| {
                let element = Element::try_from(GraphChangeCodec::decode_element(record)?)?;
                let metadata = element.metadata();
                assert_eq!(&*metadata.reference.namespace, ID);
                Ok((
                    metadata.reference.element_id.to_string(),
                    (metadata.labels[0].to_string(), properties(&element)),
                ))
            })
            .collect()
    }

    /// The snapshot is what a subscriber of every change holds.
    async fn check_snapshot(&self) -> Result<()> {
        assert_eq!(self.snapshot().await?, self.view);
        Ok(())
    }

    /// The records of `label` in the view, by key.
    fn records(&self, label: &str) -> BTreeMap<String, Value> {
        let prefix = format!("{label}/");
        self.view
            .iter()
            .filter(|(_, (row_label, _))| row_label == label)
            .filter_map(|(id, (_, properties))| {
                id.strip_prefix(&prefix)
                    .map(|key| (key.to_owned(), properties.clone()))
            })
            .collect()
    }

    fn applied_plan(&self) -> Value {
        self.records(label::APPLIED_PLAN)
            .remove("demo")
            .unwrap_or_default()
    }

    fn execution(&self, workload_id: Uuid, replica_index: u32) -> Value {
        self.records(label::POLICY_ENFORCEMENT)
            .remove(&format!("{workload_id}/{replica_index}"))
            .unwrap_or_default()
    }

    fn states(&self) -> Vec<String> {
        self.records(label::POLICY_ENFORCEMENT)
            .values()
            .map(|execution| text(&execution["state"]))
            .collect()
    }

    fn sample(&self, gpu_id: Uuid) -> Value {
        self.records(label::GPU_SAMPLE)
            .remove(&gpu_id.to_string())
            .unwrap_or_default()
    }

    /// The message of the newest status event.
    fn status(&self) -> String {
        let mut events = self
            .records(label::EVENTS)
            .into_values()
            .filter(|event| event["kind"] == json!("component-status"))
            .collect::<Vec<_>>();
        events.sort_by_key(|event| event["sequence"].as_u64());
        events
            .last()
            .map(|event| text(&event["message"]))
            .unwrap_or_default()
    }
}

fn read_error(result: Result<View>) -> Option<OutputReadError> {
    result
        .err()
        .and_then(|error| error.downcast::<OutputReadError>().ok())
}

// ------------------------------------------------------------ starting state

#[tokio::test(start_paused = true)]
async fn a_simulator_started_after_its_inputs_hold_rows_runs_from_them() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::new(true)?;
    let status = harness.simulator.bootstrap_status()?;
    assert!(status.configured && !status.complete && !status.reset_allowed);
    harness.simulator.start(&mut contexts::start()).await?;
    assert!(!harness.simulator.bootstrap_status()?.complete);

    // Nothing runs, and no live input is taken, until the state is loaded.
    assert!(!harness.simulator.wake().has_pending().await?);
    assert!(matches!(
        read_error(harness.snapshot().await),
        Some(OutputReadError::NotReady(_))
    ));
    let early = harness.tables.at(1, &[])?;
    assert!(harness.simulator.transform(early).await.is_err());

    // The current rows of both inputs, in several envelopes.
    let tables = lab.tables()?;
    let (first, second) = tables.split_at(tables.len() / 2);
    for rows in [first, second] {
        let input = harness.tables.next(&inserts(rows.to_vec()))?;
        harness.simulator.bootstrap(input).await?;
    }
    let input = harness.policy.next(&inserts(lab.decisions()?))?;
    harness.simulator.bootstrap(input).await?;
    let cuts = BoundedBootstrapCuts::try_from(BootstrapCompletion {
        watermarks: vec![harness.tables.cut()?, harness.policy.cut()?],
        state: None,
    })?;
    harness.simulator.bootstrap_completed(cuts).await?;
    assert!(harness.simulator.bootstrap_status()?.complete);
    assert!(harness.snapshot().await?.is_empty());
    assert_eq!(harness.next_wakeup(), Some(0));

    // An input the starting state already holds is not applied again: this
    // one would remove the fleet.
    let covered = harness.tables.at(
        harness.tables.sequence,
        &[delete(TABLES, table::FLEET, "demo")],
    )?;
    assert!(harness.simulator.transform(covered).await?.is_empty());

    // The first wakeup reads the fleet; the policy follows after it settles.
    let changes = harness.run_ms(0).await?;
    assert_eq!(statuses(&changes), ["simulator: awaiting-policy-bootstrap"]);
    assert_eq!(harness.next_wakeup(), Some(100));
    let changes = harness.run_ms(100).await?;
    assert_eq!(harness.wakeups, 2);
    assert_eq!(statuses(&changes), ["simulator: running"]);
    assert_eq!(put(&changes, label::GPU_SAMPLE).len(), 6);
    assert_eq!(put(&changes, label::POLICY_ENFORCEMENT).len(), 8);
    assert_eq!(harness.states(), ["running"; 8]);
    let plan = harness.applied_plan();
    assert_eq!(plan["source_ready"], json!(true));
    assert_eq!(plan["application"]["applied_plan_version"], json!("1"));
    assert_eq!(harness.next_wakeup(), Some(1_100));
    harness.check_snapshot().await?;

    // Live input after the cut is applied.
    let gpu_id = lab.gpu_id("inference-a/0")?;
    let mut faster = lab.clone();
    faster
        .settings
        .get_mut(&gpu_id)
        .context("telemetry")?
        .interval_ms = 500;
    let changes = harness
        .send_tables(replaces([faster.telemetry(gpu_id)?]))
        .await?;
    assert_eq!(put(&changes, label::GPU_SAMPLE).len(), 1);
    assert_eq!(harness.next_wakeup(), Some(200));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_simulator_started_on_empty_inputs_runs_once_the_rows_arrive() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::new(false)?;
    let status = harness.simulator.bootstrap_status()?;
    assert!(!status.configured && status.complete);
    harness.simulator.start(&mut contexts::start()).await?;
    // The host completes a start without a starting state the same way.
    harness
        .simulator
        .bootstrap_completed(BoundedBootstrapCuts::default())
        .await?;
    assert!(harness.snapshot().await?.is_empty());

    let changes = harness.run_ms(0).await?;
    assert_eq!(
        put(&changes, label::EVENTS),
        [(
            "sim/1".to_owned(),
            json!({
                "event_id": "sim/1",
                "sequence": 1,
                "fleet_id": "demo",
                "time_ms": UTC,
                "component": "simulator",
                "kind": "component-status",
                "message": "simulator: awaiting-source-bootstrap",
                "decision_id": null,
                "plan_version": null,
            })
        )]
    );
    assert_eq!(harness.next_wakeup(), None);

    // Decisions without a fleet wait; rows of tables that are not read do
    // nothing.
    assert!(harness
        .send_policy(inserts(lab.decisions()?))
        .await?
        .is_empty());
    assert!(harness.run_ms(150).await?.is_empty());
    let unread = lab::node(TABLES, "placement_decisions", "d1", json!({"summary": "s"}));
    assert!(harness.send_tables(inserts([unread])).await?.is_empty());
    assert_eq!(harness.next_wakeup(), None);

    // The whole scenario in one envelope, as its transaction commits.
    let changes = harness.send_tables(inserts(lab.tables()?)).await?;
    assert_eq!(statuses(&changes), ["simulator: awaiting-policy-bootstrap"]);
    assert_eq!(harness.next_wakeup(), Some(250));
    let changes = harness.run_ms(100).await?;
    assert_eq!(
        kinds(&changes),
        [
            vec!["component-status"],
            vec!["execution-running"; 8],
            vec!["applied"]
        ]
        .concat()
    );
    assert_eq!(harness.status(), "simulator: running");
    assert_eq!(harness.records(label::GPU_SAMPLE).len(), 6);
    harness.check_snapshot().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_records_keep_the_shapes_their_readers_use() -> Result<()> {
    let lab = Lab::baseline()?;
    let harness = Harness::live(&lab).await?;

    // A report: counters and revisions are decimal strings.
    let gpu_id = lab.gpu_id("inference-a/0")?;
    let sample = harness.sample(gpu_id);
    let payload: Value = serde_json::from_str(sample["payload"].as_str().context("payload")?)?;
    let expected = json!({
        "schema_version": 1,
        "gpu_id": gpu_id.to_string(),
        "report_sequence": "1",
        "report_time_ms": UTC + 100,
        "inventory_revision": "1",
        "telemetry_revision": "1",
        "applied_plan_version": "1",
        "background_compute_units": 10,
        "managed_compute_units": 55,
        "total_compute_units": 65,
        "busy_percent": 65,
        "managed_memory_mib": 77824,
        "background_memory_requested_mib": 0,
        "background_memory_allocated_mib": 0,
        "modeled_memory_used_mib": 77824,
    });
    assert_eq!(payload, expected);
    let mut with_key = expected.clone();
    with_key["id"] = json!(gpu_id.to_string());
    with_key["payload"] = sample["payload"].clone();
    assert_eq!(sample, with_key);

    // An execution: the assignment's fields beside the enforcement's.
    let workload_id = lab.workload_id("assistant")?;
    let execution = harness.execution(workload_id, 0);
    let assignment = json!({
        "workload_id": workload_id.to_string(),
        "replica_index": 0,
        "gpu_id": gpu_id.to_string(),
        "model_ref": "Qwen/Qwen2.5-32B-Instruct",
        "profile_id": "assistant-v1",
        "data_profile_id": "demo-open",
        "purpose": "demo",
        "memory_mib": 77824,
        "compute_units": 55,
        "workload_revision": "1",
    });
    let mut expected = assignment.clone();
    for (name, value) in [
        ("id", json!(format!("{workload_id}/0"))),
        ("assignment", assignment),
        ("state", json!("running")),
        ("input_fingerprint", execution["input_fingerprint"].clone()),
        ("reason", json!("current-plan-allowed")),
        ("acknowledged_monotonic_ms", json!(100)),
        ("policy_error", Value::Null),
        ("applied_plan_version", json!("1")),
        ("acknowledged_at_ms", json!(UTC + 100)),
        ("payload", execution["payload"].clone()),
    ] {
        expected[name] = value;
    }
    assert_eq!(execution, expected);
    assert!(
        text(&execution["input_fingerprint"]).starts_with(&format!("{workload_id}/eu-primary@"))
    );

    // The plan: the fleet's record, with the revision of the configuration
    // the simulator holds.
    let plan = harness.applied_plan();
    assert_eq!(plan["id"], json!("demo"));
    assert_eq!(plan["fleet_id"], json!("demo"));
    assert_eq!(plan["schema_version"], json!(1));
    assert_eq!(plan["source_ready"], json!(true));
    assert_eq!(plan["config_revision"], json!("1"));
    assert_eq!(
        plan["application"],
        json!({"applied_plan_version": "1", "attempted_plan_version": "1", "error": null})
    );
    let executions = plan["execution"].as_array().context("execution")?;
    assert_eq!(executions.len(), 8);
    let mut listed = executions
        .iter()
        .find(|listed| listed["id"] == execution["id"])
        .cloned()
        .context("the execution in the plan")?;
    listed["payload"] = execution["payload"].clone();
    assert_eq!(listed, execution);
    assert!(!plan
        .as_object()
        .context("plan")?
        .contains_key("config_fingerprint"));

    // Events: the columns of the database's table, with integers where it
    // has them.
    let events = harness.records(label::EVENTS);
    assert_eq!(events.len(), 12);
    let decision_id = lab.decision_id.context("decision")?.to_string();
    assert_eq!(
        events["sim/12"],
        json!({
            "event_id": "sim/12",
            "sequence": 12,
            "fleet_id": "demo",
            "time_ms": UTC + 100,
            "component": "simulator",
            "kind": "applied",
            "message": "Simulator applied the complete plan. Fresh GPU reports are still required.",
            "decision_id": decision_id,
            "plan_version": 1,
        })
    );
    let running = events
        .values()
        .find(|event| {
            event["message"] == json!("assistant replica 1 is running on inference-a / GPU 0.")
        })
        .context("the event of the first assistant replica")?;
    assert_eq!(running["kind"], json!("execution-running"));
    assert_eq!(running["decision_id"], json!(decision_id));
    assert_eq!(running["plan_version"], json!(1));
    assert_eq!(running["time_ms"], json!(UTC + 100));
    Ok(())
}

// ------------------------------------------------------------------- samples

#[tokio::test(start_paused = true)]
async fn each_gpu_reports_on_its_interval_and_one_wakeup_serves_the_next_report() -> Result<()> {
    let mut lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    assert_eq!(harness.elapsed(), 100);
    assert_eq!(harness.next_wakeup(), Some(1_100));
    let wakeups = harness.wakeups;

    // One second, one wakeup, one report per GPU.
    let changes = harness.run_ms(1_000).await?;
    assert_eq!(harness.wakeups, wakeups + 1);
    let samples = put(&changes, label::GPU_SAMPLE);
    assert_eq!(samples.len(), 6);
    assert_eq!(changes.len(), 6);
    for (_, sample) in &samples {
        assert_eq!(sample["report_sequence"], json!("2"));
        assert_eq!(sample["report_time_ms"], json!(UTC + 1_100));
    }
    assert_eq!(harness.next_wakeup(), Some(2_100));

    // A GPU that reports four times as often reports at once, then on its
    // new interval; the others keep theirs.
    let fast = lab.gpu_id("inference-a/0")?;
    let settings = lab.settings.get_mut(&fast).context("telemetry")?;
    settings.interval_ms = 250;
    settings.revision = 2;
    let changes = harness
        .send_tables(replaces([lab.telemetry(fast)?]))
        .await?;
    let samples = put(&changes, label::GPU_SAMPLE);
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].0, fast.to_string());
    assert_eq!(samples[0].1["report_sequence"], json!("3"));
    assert_eq!(samples[0].1["telemetry_revision"], json!("2"));
    assert_eq!(harness.next_wakeup(), Some(1_200));
    let changes = harness.run_ms(1_000).await?;
    let samples = put(&changes, label::GPU_SAMPLE);
    assert_eq!(
        samples
            .iter()
            .filter(|(key, _)| *key == fast.to_string())
            .map(|(_, sample)| sample["report_time_ms"].as_u64().unwrap_or_default() - UTC)
            .collect::<Vec<_>>(),
        [1_350, 1_600, 1_850, 2_100]
    );
    assert_eq!(samples.len(), 4 + 5);
    assert_eq!(harness.sample(fast)["report_sequence"], json!("7"));
    assert_eq!(harness.next_wakeup(), Some(2_350));

    // A GPU that stops reporting keeps its last report and has no timer.
    let settings = lab.settings.get_mut(&fast).context("telemetry")?;
    settings.reporting_enabled = false;
    settings.revision = 3;
    let changes = harness
        .send_tables(replaces([lab.telemetry(fast)?]))
        .await?;
    assert!(put(&changes, label::GPU_SAMPLE).is_empty());
    assert_eq!(harness.next_wakeup(), Some(2_200));
    let changes = harness.run_ms(1_000).await?;
    assert_eq!(put(&changes, label::GPU_SAMPLE).len(), 5);
    assert_eq!(harness.sample(fast)["report_sequence"], json!("7"));
    assert_eq!(harness.next_wakeup(), Some(4_100));

    // Reporting again, it reports at once.
    let settings = lab.settings.get_mut(&fast).context("telemetry")?;
    settings.reporting_enabled = true;
    settings.revision = 4;
    let changes = harness
        .send_tables(replaces([lab.telemetry(fast)?]))
        .await?;
    assert_eq!(put(&changes, label::GPU_SAMPLE).len(), 1);
    assert_eq!(harness.sample(fast)["report_sequence"], json!("8"));
    assert_eq!(harness.status(), "simulator: running");
    harness.check_snapshot().await?;
    Ok(())
}

// ---------------------------------------------------------------------- plan

#[tokio::test(start_paused = true)]
async fn a_plan_replaced_in_one_envelope_is_applied_as_a_whole() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    harness.run_ms(400).await?;

    let next = lab.moved()?;
    let changes = harness.send_tables(lab.plan_changes(&next)?).await?;
    assert_eq!(changes.len(), 8 + 1 + 9);
    let embeddings = lab.workload_id("embeddings")?;
    let moved = harness.execution(embeddings, 1);
    assert_eq!(
        moved["gpu_id"],
        json!(lab.gpu_id("inference-a/1")?.to_string())
    );
    assert_eq!(moved["applied_plan_version"], json!("2"));
    assert_eq!(moved["acknowledged_at_ms"], json!(UTC + 500));
    assert_eq!(harness.states(), ["running"; 8]);
    let events = events(&changes);
    assert_eq!(events.len(), 9);
    assert!(events.contains(&(
        "replica-moved".to_owned(),
        "embeddings replica 2 moved from inference-c / GPU 1 to inference-a / GPU 1.".to_owned()
    )));
    assert_eq!(
        events
            .iter()
            .filter(|(kind, _)| kind == "execution-running")
            .count(),
        7
    );
    assert_eq!(events[8].0, "applied");
    let applied = &put(&changes, label::EVENTS)[8].1;
    assert_eq!(applied["plan_version"], json!(2));
    assert_eq!(
        applied["decision_id"],
        json!(next.decision_id.context("decision")?.to_string())
    );
    let plan = harness.applied_plan();
    assert_eq!(plan["application"]["applied_plan_version"], json!("2"));
    assert_eq!(plan["application"]["error"], Value::Null);

    // The next report shows the move.
    harness.run_ms(600).await?;
    let before = harness.sample(lab.gpu_id("inference-c/1")?);
    assert_eq!(before["managed_memory_mib"], json!(0));
    assert_eq!(before["applied_plan_version"], json!("2"));
    let after = harness.sample(lab.gpu_id("inference-a/1")?);
    assert_eq!(after["managed_memory_mib"], json!(24576 + 4096));
    assert_eq!(after["managed_compute_units"], json!(30 + 20));

    // A plan whose rows do not fit the configuration is not applied, and
    // says why; what runs keeps running.
    let mut unknown = next.clone();
    unknown.assignments[0].gpu_id = Uuid::new_v4();
    unknown.plan_version = 3;
    let changes = harness.send_tables(next.plan_changes(&unknown)?).await?;
    assert_eq!(
        statuses(&changes),
        ["simulator: application-rejected. unknown GPU"]
    );
    assert!(put(&changes, label::POLICY_ENFORCEMENT).is_empty());
    assert_eq!(
        harness.applied_plan()["application"],
        json!({
            "applied_plan_version": "2",
            "attempted_plan_version": "3",
            "error": "unknown GPU",
        })
    );
    assert_eq!(harness.states(), ["running"; 8]);

    // An older plan is not taken at all: the one offered last stays the
    // one the simulator tries to apply.
    let changes = harness.send_tables(unknown.plan_changes(&lab)?).await?;
    assert_eq!(
        statuses(&changes),
        [
            "simulator: application-rejected. superseded plan",
            "simulator: application-rejected. unknown GPU"
        ]
    );
    assert_eq!(
        harness.applied_plan()["application"]["attempted_plan_version"],
        json!("3")
    );

    // The same rows under the next version apply again.
    let mut back = lab.clone();
    back.plan_version = 4;
    let changes = harness.send_tables(lab.plan_changes(&back)?).await?;
    assert_eq!(statuses(&changes), ["simulator: running"]);
    assert_eq!(
        harness.applied_plan()["application"]["applied_plan_version"],
        json!("4")
    );
    harness.check_snapshot().await?;
    Ok(())
}

// -------------------------------------------------------------------- policy

#[tokio::test(start_paused = true)]
async fn a_deny_decision_fences_and_an_allow_decision_resumes() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let chat = lab.workload_id("chat")?;

    let deny = lab.decision(
        chat,
        "eu-primary",
        "decided",
        Some("deny"),
        &["region-not-permitted"],
    )?;
    // The decision is read once it has settled.
    assert!(harness.send_policy(replaces([deny])).await?.is_empty());
    assert_eq!(harness.next_wakeup(), Some(200));
    let changes = harness.run_ms(100).await?;
    let fenced = put(&changes, label::POLICY_ENFORCEMENT);
    assert_eq!(fenced.len(), 2);
    for (key, execution) in &fenced {
        assert!(key.starts_with(&chat.to_string()));
        assert_eq!(execution["state"], json!("fenced"));
        assert_eq!(execution["reason"], json!("policy-denied"));
        assert_eq!(execution["acknowledged_at_ms"], json!(UTC + 200));
    }
    assert_eq!(
        events(&changes),
        [
            (
                "component-status".to_owned(),
                "simulator: application-rejected. target prohibited by policy".to_owned()
            ),
            (
                "fenced".to_owned(),
                "chat replica 1 stopped by policy on inference-a / GPU 1; resources released."
                    .to_owned()
            ),
            (
                "fenced".to_owned(),
                "chat replica 2 stopped by policy on inference-c / GPU 0; resources released."
                    .to_owned()
            ),
        ]
    );
    let plan = harness.applied_plan();
    assert_eq!(plan["application"]["applied_plan_version"], json!("1"));
    assert_eq!(
        plan["application"]["error"],
        json!("target prohibited by policy")
    );

    // A fenced replica holds nothing.
    harness.run_ms(900).await?;
    let sample = harness.sample(lab.gpu_id("inference-a/1")?);
    assert_eq!(sample["managed_memory_mib"], json!(0));
    assert_eq!(sample["managed_compute_units"], json!(0));

    // Allowed again, the two replicas resume; the other six are untouched.
    let allow = lab.decision(chat, "eu-primary", "decided", Some("allow"), &[])?;
    harness.send_policy(replaces([allow])).await?;
    let changes = harness.run_ms(100).await?;
    let resumed = put(&changes, label::POLICY_ENFORCEMENT);
    assert_eq!(resumed.len(), 2);
    for (_, execution) in &resumed {
        assert_eq!(execution["state"], json!("running"));
        assert_eq!(execution["reason"], json!("current-assignment-authorized"));
        assert_eq!(execution["acknowledged_at_ms"], json!(UTC + 1_200));
    }
    assert_eq!(
        kinds(&changes),
        ["component-status", "execution-running", "execution-running"]
    );
    assert_eq!(harness.status(), "simulator: running");
    assert_eq!(harness.applied_plan()["application"]["error"], Value::Null);
    let assistant = harness.execution(lab.workload_id("assistant")?, 0);
    assert_eq!(assistant["acknowledged_at_ms"], json!(UTC + 100));
    assert_eq!(assistant["reason"], json!("current-plan-allowed"));
    harness.check_snapshot().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn executions_are_suspended_while_a_decision_is_pending() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let reranker = lab.workload_id("reranker")?;

    // One decision is being re-evaluated.
    let pending = lab.decision(reranker, "eu-primary", "pending", None, &[])?;
    harness.send_policy(replaces([pending])).await?;
    let changes = harness.run_ms(100).await?;
    let suspended = put(&changes, label::POLICY_ENFORCEMENT);
    assert_eq!(suspended.len(), 2);
    for (_, execution) in &suspended {
        assert_eq!(execution["state"], json!("suspended"));
        assert_eq!(execution["reason"], json!("policy-pending"));
    }
    assert_eq!(
        events(&changes)[1],
        (
            "suspended".to_owned(),
            "reranker replica 1 paused on inference-b / GPU 1; memory retained.".to_owned()
        )
    );
    assert_eq!(
        harness.status(),
        "simulator: application-rejected. policy batch contains unknown authorization"
    );
    // A suspended replica keeps its memory and gives up its compute.
    harness.run_ms(900).await?;
    let sample = harness.sample(lab.gpu_id("inference-b/1")?);
    assert_eq!(sample["managed_memory_mib"], json!(4096 + 4096));
    assert_eq!(sample["managed_compute_units"], json!(20));

    // A decision is missing altogether: nothing may run.
    let key = format!("{reranker}/eu-primary");
    harness
        .send_policy(vec![delete(POLICY, crate::rows::ELIGIBILITY, &key)])
        .await?;
    let changes = harness.run_ms(100).await?;
    assert_eq!(put(&changes, label::POLICY_ENFORCEMENT).len(), 6);
    assert_eq!(harness.states(), ["suspended"; 8]);
    assert_eq!(harness.status(), "simulator: awaiting-policy");
    assert_eq!(harness.applied_plan()["source_ready"], json!(true));

    // Every decision made: everything resumes.
    let decided = lab.decision(reranker, "eu-primary", "decided", Some("allow"), &[])?;
    harness.send_policy(inserts([decided])).await?;
    let changes = harness.run_ms(100).await?;
    assert_eq!(put(&changes, label::POLICY_ENFORCEMENT).len(), 8);
    assert_eq!(harness.states(), ["running"; 8]);
    assert_eq!(harness.status(), "simulator: running");
    harness.check_snapshot().await?;
    Ok(())
}

// ------------------------------------------------------------- configuration

#[tokio::test(start_paused = true)]
async fn a_removed_gpu_loses_its_report_and_its_executions() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let gone = lab.gpu_id("inference-c/1")?;
    let embeddings = lab.workload_id("embeddings")?;
    assert_eq!(harness.records(label::GPU_SAMPLE).len(), 6);

    let mut smaller = lab.clone();
    smaller.configuration.gpus.remove(&gone);
    smaller.settings.remove(&gone);
    smaller.config_revision = 2;
    let changes = harness
        .send_tables(vec![
            delete(TABLES, table::GPUS, &gone.to_string()),
            delete(TABLES, table::TELEMETRY, &gone.to_string()),
            SourceChange::Replace {
                element: smaller.fleet_state(),
            },
        ])
        .await?;
    assert_eq!(deleted(&changes, label::GPU_SAMPLE), [gone.to_string()]);
    assert_eq!(
        deleted(&changes, label::POLICY_ENFORCEMENT),
        [format!("{embeddings}/1")]
    );
    assert_eq!(
        statuses(&changes),
        ["simulator: application-rejected. unknown GPU"]
    );
    let plan = harness.applied_plan();
    assert_eq!(plan["config_revision"], json!("2"));
    assert_eq!(plan["execution"].as_array().map(Vec::len), Some(7));
    assert_eq!(harness.states(), ["running"; 7]);

    // The removed GPU never reports again.
    let changes = harness.run_ms(1_000).await?;
    assert_eq!(put(&changes, label::GPU_SAMPLE).len(), 5);
    assert_eq!(harness.records(label::GPU_SAMPLE).len(), 5);

    // A plan for the smaller fleet applies.
    let next = smaller.moved()?;
    let changes = harness.send_tables(smaller.plan_changes(&next)?).await?;
    assert_eq!(statuses(&changes), ["simulator: running"]);
    assert_eq!(harness.states(), ["running"; 8]);
    harness.check_snapshot().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn rows_that_are_not_a_fleet_make_the_source_unavailable_until_they_are() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let gpu_id = lab.gpu_id("inference-a/0")?;

    // An ill-typed column is not an error of the component.
    let broken = edit(&lab.telemetry(gpu_id)?, |columns| {
        columns.insert("interval_ms".into(), json!("fast"));
    });
    let changes = harness.send_tables(replaces([broken])).await?;
    let status = statuses(&changes);
    assert_eq!(status.len(), 1);
    assert!(
        status[0].starts_with("simulator: unavailable. gpu_telemetry row "),
        "{status:?}"
    );
    assert_eq!(harness.states(), ["suspended"; 8]);
    let plan = harness.applied_plan();
    assert_eq!(plan["source_ready"], json!(false));
    assert_eq!(plan["execution"][0]["reason"], json!("policy-pending"));
    assert_eq!(kinds(&changes).len(), 1 + 8);
    // Reports go on.
    assert_eq!(
        put(&harness.run_ms(1_000).await?, label::GPU_SAMPLE).len(),
        6
    );

    // The row corrected: the simulation follows the fleet again once the
    // policy is assessed afresh.
    let changes = harness
        .send_tables(replaces([lab.telemetry(gpu_id)?]))
        .await?;
    assert_eq!(
        statuses(&changes),
        ["simulator: awaiting-source-reauthorization. source/policy unavailable"]
    );
    assert_eq!(harness.applied_plan()["source_ready"], json!(false));
    harness.run_ms(100).await?;
    assert_eq!(harness.status(), "simulator: running");
    assert_eq!(harness.states(), ["running"; 8]);
    assert_eq!(harness.applied_plan()["source_ready"], json!(true));

    // The fleet's own row removed.
    let changes = harness
        .send_tables(vec![delete(TABLES, table::FLEET, "demo")])
        .await?;
    assert_eq!(
        statuses(&changes),
        ["simulator: unavailable. the fleet_state row was removed"]
    );
    harness.send_tables(inserts([lab.fleet_state()])).await?;
    assert_eq!(harness.states(), ["suspended"; 8]);
    harness.run_ms(100).await?;
    assert_eq!(harness.states(), ["running"; 8]);
    assert_eq!(harness.status(), "simulator: running");
    harness.check_snapshot().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_input_that_cannot_be_applied_fails_and_changes_nothing() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let view = harness.view.clone();
    let gpu_id = lab.gpu_id("inference-a/0")?;

    // Some properties of a row the simulator never held, after a change
    // that would otherwise apply.
    let mut off = lab.clone();
    off.settings
        .get_mut(&gpu_id)
        .context("telemetry")?
        .powered_on = false;
    let input = harness.tables.next(&[
        SourceChange::Replace {
            element: off.telemetry(gpu_id)?,
        },
        SourceChange::update(lab::node(
            TABLES,
            table::GPUS,
            "unknown",
            json!({"name": "n"}),
        )),
    ])?;
    assert!(harness.simulator.transform(input).await.is_err());
    let wrong_port = InputEnvelope {
        port: PortId::try_new("other")?,
        ..harness.tables.next(&[])?
    };
    assert!(harness.simulator.transform(wrong_port).await.is_err());

    assert!(harness.run_ms(900).await?.is_empty());
    assert_eq!(harness.view, view);
    assert_eq!(put(&harness.run_ms(100).await?, label::GPU_SAMPLE).len(), 6);
    assert_eq!(harness.states(), ["running"; 8]);
    harness.check_snapshot().await?;
    Ok(())
}

// ----------------------------------------------------------------- lifecycle

#[tokio::test(start_paused = true)]
async fn pause_stops_the_timers_and_resume_makes_the_missed_reports_once() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let wakeups = harness.wakeups;

    harness.simulator.pause(&contexts::pause()).await?;
    assert!(!harness.simulator.wake().has_pending().await?);
    assert_eq!(harness.next_wakeup(), None);
    assert!(harness.run_ms(3_500).await?.is_empty());
    assert_eq!(harness.wakeups, wakeups);
    assert!(harness.simulator.on_wakeup().await?.is_empty());
    // The snapshot stays readable while paused.
    harness.check_snapshot().await?;

    harness.simulator.resume(&contexts::resume()).await?;
    assert!(harness.simulator.wake().has_pending().await?);
    let changes = harness.run_ms(0).await?;
    assert_eq!(harness.wakeups, wakeups + 1);
    let samples = put(&changes, label::GPU_SAMPLE);
    assert_eq!(samples.len(), 6);
    for (_, sample) in &samples {
        assert_eq!(sample["report_sequence"], json!("2"));
        assert_eq!(sample["report_time_ms"], json!(UTC + 3_600));
    }
    assert_eq!(harness.next_wakeup(), Some(4_600));
    assert_eq!(harness.states(), ["running"; 8]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_stopped_simulator_starts_again_from_its_inputs() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::new(true)?;
    harness.simulator.start(&mut contexts::start()).await?;
    let mut rows = lab.tables()?;
    rows.extend(lab.decisions()?);
    // One producer serves both labels here.
    let input = harness.tables.next(&inserts(rows))?;
    harness.simulator.bootstrap(input).await?;
    harness
        .simulator
        .bootstrap_completed(BoundedBootstrapCuts::default())
        .await?;
    harness.run_ms(1_100).await?;
    assert_eq!(harness.status(), "simulator: running");
    let embeddings = lab.workload_id("embeddings")?;
    assert_eq!(
        harness.sample(lab.gpu_id("inference-a/0")?)["report_sequence"],
        json!("2")
    );
    let sequence = harness.sequence;

    harness
        .simulator
        .stop(&contexts::stop(StopMode::Drain))
        .await?;
    assert!(matches!(
        read_error(harness.snapshot().await),
        Some(OutputReadError::NotReady(_))
    ));
    assert!(!harness.simulator.wake().has_pending().await?);
    assert!(harness.run_ms(5_000).await?.is_empty());
    let refused = harness.tables.next(&[])?;
    assert!(harness.simulator.transform(refused).await.is_err());
    assert!(harness.simulator.on_wakeup().await?.is_empty());

    // While it was stopped a new plan was saved. The next start loads the
    // inputs' rows afresh.
    let next = lab.moved()?;
    harness.simulator.start(&mut contexts::start()).await?;
    assert!(harness
        .simulator
        .start(&mut contexts::start())
        .await
        .is_err());
    assert!(!harness.simulator.bootstrap_status()?.complete);
    assert!(!harness.simulator.wake().has_pending().await?);
    let mut rows = next.tables()?;
    rows.extend(next.decisions()?);
    let input = harness.tables.next(&inserts(rows))?;
    harness.simulator.bootstrap(input).await?;
    harness
        .simulator
        .bootstrap_completed(BoundedBootstrapCuts::default())
        .await?;
    // What subscribers held before the stop is still what they hold.
    harness.check_snapshot().await?;

    // The source is back; the executions wait for a fresh policy assessment.
    let changes = harness.run_ms(0).await?;
    assert_eq!(harness.sequence, sequence + 1);
    let stopped = &put(&changes, label::EVENTS)[0].1;
    assert_eq!(stopped["message"], json!("simulator: stopped"));
    assert_eq!(stopped["time_ms"], json!(UTC + 1_100));
    assert_eq!(
        statuses(&changes)[1],
        "simulator: awaiting-source-reauthorization. source/policy unavailable"
    );
    assert_eq!(harness.states(), ["suspended"; 8]);
    let execution = harness.execution(embeddings, 1);
    assert_eq!(execution["reason"], json!("policy-pending"));
    assert_eq!(execution["acknowledged_at_ms"], json!(UTC + 6_100));
    assert_eq!(harness.applied_plan()["source_ready"], json!(false));
    // Reports missed while stopped are made once, and their numbering goes on.
    let samples = put(&changes, label::GPU_SAMPLE);
    assert_eq!(samples.len(), 6);
    assert!(samples
        .iter()
        .all(|(_, sample)| sample["report_sequence"] == json!("3")));

    // Assessed afresh, the simulation resumes with the plan saved meanwhile.
    let changes = harness.run_ms(100).await?;
    assert_eq!(harness.states(), ["running"; 8]);
    assert_eq!(harness.status(), "simulator: running");
    let plan = harness.applied_plan();
    assert_eq!(plan["source_ready"], json!(true));
    assert_eq!(plan["application"]["applied_plan_version"], json!("2"));
    assert!(events(&changes).contains(&(
        "replica-moved".to_owned(),
        "embeddings replica 2 moved from inference-c / GPU 1 to inference-a / GPU 1.".to_owned()
    )));
    assert_eq!(
        harness.execution(embeddings, 1)["gpu_id"],
        json!(lab.gpu_id("inference-a/1")?.to_string())
    );
    harness.check_snapshot().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn without_a_starting_state_a_restart_keeps_the_rows_it_held() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    harness
        .simulator
        .stop(&contexts::stop(StopMode::Abort))
        .await?;
    harness
        .simulator
        .stop(&contexts::stop(StopMode::Abort))
        .await?;
    harness.simulator.start(&mut contexts::start()).await?;
    let changes = harness.run_ms(100).await?;
    assert_eq!(
        statuses(&changes),
        [
            "simulator: stopped",
            "simulator: awaiting-source-reauthorization. source/policy unavailable",
            "simulator: running"
        ]
    );
    assert_eq!(harness.states(), ["running"; 8]);
    assert_eq!(
        harness.applied_plan()["application"]["applied_plan_version"],
        json!("1")
    );
    harness.check_snapshot().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn erase_removes_the_state_and_the_snapshot() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    let erase = || contexts::dispose(DisposeReason::Removal, StateIntent::Erase, 1);
    assert!(harness.simulator.dispose(&erase()?).await.is_err());
    harness
        .simulator
        .stop(&contexts::stop(StopMode::Drain))
        .await?;
    // Preserve keeps everything.
    harness
        .simulator
        .dispose(&contexts::dispose(
            DisposeReason::Shutdown,
            StateIntent::Preserve,
            1,
        )?)
        .await?;
    assert!(matches!(
        read_error(harness.snapshot().await),
        Some(OutputReadError::NotReady(_))
    ));
    harness.simulator.dispose(&erase()?).await?;
    harness.simulator.dispose(&erase()?).await?;
    assert!(matches!(
        read_error(harness.snapshot().await),
        Some(OutputReadError::Retired)
    ));
    assert!(harness
        .simulator
        .start(&mut contexts::start())
        .await
        .is_err());
    assert!(!harness.simulator.wake().has_pending().await?);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_start_starts_nothing() -> Result<()> {
    let mut harness = Harness::new(false)?;
    assert!(harness
        .simulator
        .start(&mut contexts::cancelled_start())
        .await
        .is_err());
    assert!(!harness.simulator.wake().has_pending().await?);
    harness.simulator.start(&mut contexts::start()).await?;
    assert!(harness.simulator.wake().has_pending().await?);
    Ok(())
}

// -------------------------------------------------------------------- events

#[tokio::test(start_paused = true)]
async fn the_timeline_keeps_the_newest_events() -> Result<()> {
    let lab = Lab::baseline()?;
    let mut harness = Harness::live(&lab).await?;
    assert_eq!(harness.records(label::EVENTS).len(), 12);

    // Every applied plan is nine events: one per replica and one for the plan.
    let mut current = lab.clone();
    let mut dropped = Vec::new();
    for round in 0..14 {
        let mut next = if round % 2 == 0 {
            lab.moved()?
        } else {
            lab.clone()
        };
        next.plan_version = current.plan_version + 1;
        let changes = harness.send_tables(current.plan_changes(&next)?).await?;
        assert_eq!(put(&changes, label::EVENTS).len(), 9);
        dropped.extend(deleted(&changes, label::EVENTS));
        current = next;
    }
    let events = harness.records(label::EVENTS);
    assert_eq!(events.len(), MAX_EVENTS);
    let mut sequences = events
        .values()
        .map(|event| event["sequence"].as_u64().unwrap_or_default())
        .collect::<Vec<_>>();
    sequences.sort_unstable();
    assert_eq!(sequences, (11..=138).collect::<Vec<u64>>());
    assert_eq!(
        dropped,
        (1..=10).map(|n| format!("sim/{n}")).collect::<Vec<_>>()
    );
    for (key, event) in &events {
        assert_eq!(event["event_id"], json!(key));
        assert_eq!(event["component"], json!("simulator"));
        assert_eq!(event["fleet_id"], json!("demo"));
        assert!(event["time_ms"].is_u64() && event["sequence"].is_u64());
    }
    assert_eq!(events["sim/138"]["plan_version"], json!(15));
    harness.check_snapshot().await?;
    Ok(())
}
