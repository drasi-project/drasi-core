// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Scheduler (`drasi-continuous-model-scheduler`) in a
//! DrasiLib instance, on persistent RocksDB storage and a test clock
//! (`ContinuousModelTestControl`). A plugin crate never depends on DrasiLib,
//! so the scheduler's graph-level tests live here. A durable
//! application source carries the schedules, and an application reaction
//! with `completion: handled` reads the fires, as a writer that must act on
//! every fire does, over a persistent `qos` pipe: the scheduler's
//! output is appended to the pipe's journal before the scheduler is
//! confirmed, and the writer's cursor advances only when it has handled an
//! output, so after a crash the journal gives it again every output it had
//! not handled. Restarts reopen the same storage.
//!
//! The lifecycle test drives scheduler objects directly through the Host
//! SDK, as the graph drives them, on RocksDB.

use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_host_sdk::plugins::{PluginComponentProxy, PluginProcessingResource};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{ApplicationContext, ApplicationReaction, ApplicationSource};
use drasi_lib::graph::{
    AdmissionRejection, ComponentId, ComponentName, ConstructedComponent, GraphChangeCodec,
    GraphProducerIdentity, GraphProducerProgress, InputEnvelope, OutputSnapshot, PipeError, PortId,
    ProducerSession, QueryPublicationMode, SourceAdmission, StreamId,
};
use drasi_lib::graph::{Component as _, ContinuousModel as _};
use drasi_lib::test_support::{
    lifecycle_contexts as hooks, ContinuousModelTestControl, DrainReport,
};
use drasi_lib::DrasiLib;
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_plugin_sdk::wire::Scope;
use serde_json::{json, Value};
use tokio::sync::{Notify, Semaphore};

const WAIT: Duration = Duration::from_secs(30);
/// The client that admits schedules: its session and sequence survive a
/// restart in the source's journal.
const CLIENT: &str = "6f1d2c3b-4a5e-5f60-8172-93a4b5c6d7e8";

fn t(text: &str) -> u64 {
    u64::try_from(
        chrono::DateTime::parse_from_rfc3339(text)
            .expect("RFC 3339 time")
            .timestamp_millis(),
    )
    .expect("after 1970")
}

/// The instance's graph: the writer reads the scheduler through a
/// persistent `qos` pipe holding at most `capacity` outputs it has not
/// handled.
fn definition(config: &Value, capacity: usize) -> String {
    format!(
        r#"
version: 1
stateStores:
  main: {{kind: drasi.state-store/application}}
sources:
  schedules: {{kind: drasi.source/application, admission: {{stateStore: main}}}}
continuousModels:
  scheduler:
    kind: drasi.continuous-model/scheduler
    stateStore: main
    bootstrap: none
    inputs: [schedules]
    config: {config}
reactions:
  writer:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{{from: scheduler, pipe: {{kind: qos, stateStore: main, capacity: {capacity}}}}}]
"#
    )
}

fn schedule(id: &str, effective: &str, properties: Value) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("schedules", id),
                labels: Arc::from([Arc::from("Schedule")]),
                effective_from: t(effective),
            },
            properties: ElementPropertyMap::from(properties),
        },
    }
}

/// The writer: an application reaction that handles each output of the
/// scheduler, then confirms it.
#[derive(Clone, Default)]
struct Writer {
    changes: Arc<Mutex<Vec<SourceChange>>>,
    changed: Arc<Notify>,
    /// When set, each output waits for a permit before it is handled.
    gate: Arc<Mutex<Option<Arc<Semaphore>>>>,
    /// Outputs the writer has begun to handle.
    entered: Arc<AtomicUsize>,
    /// Fail an output that adds a fire, without handling it.
    fail_fires: Arc<AtomicBool>,
    /// The fire IDs of the outputs it failed.
    failed: Arc<Mutex<Vec<String>>>,
    fire_failed: Arc<Notify>,
}

fn label(element: &Element) -> String {
    element
        .metadata()
        .labels
        .first()
        .map(|label| label.to_string())
        .unwrap_or_default()
}

/// `+Fire id`, `~ScheduleStatus id`, `-Fire id`.
fn summary(change: &SourceChange) -> String {
    match change {
        SourceChange::Insert { element } => {
            format!("+{} {}", label(element), element.reference().element_id)
        }
        SourceChange::Replace { element } | SourceChange::Update { element, .. } => {
            format!("~{} {}", label(element), element.reference().element_id)
        }
        SourceChange::Delete { metadata } => format!(
            "-{} {}",
            metadata
                .labels
                .first()
                .map(|label| label.to_string())
                .unwrap_or_default(),
            metadata.reference.element_id
        ),
        SourceChange::Future { .. } => "future".into(),
    }
}

fn fire_ids(changes: &[SourceChange]) -> Vec<String> {
    changes
        .iter()
        .filter_map(|change| match change {
            SourceChange::Insert { element } if label(element) == "Fire" => {
                Some(element.reference().element_id.to_string())
            }
            _ => None,
        })
        .collect()
}

impl Writer {
    async fn handle(&self, input: InputEnvelope) -> Result<()> {
        self.entered.fetch_add(1, Ordering::AcqRel);
        let gate = self.gate.lock().expect("gate").clone();
        if let Some(gate) = gate {
            gate.acquire().await?.forget();
        }
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        if self.fail_fires.load(Ordering::Acquire) && !fire_ids(&changes).is_empty() {
            self.failed
                .lock()
                .expect("failed")
                .extend(fire_ids(&changes));
            self.fire_failed.notify_one();
            anyhow::bail!("the writer failed before handling a fire");
        }
        self.changes.lock().expect("changes").extend(changes);
        self.changed.notify_waiters();
        Ok(())
    }

    fn summary(&self) -> Vec<String> {
        self.changes
            .lock()
            .expect("changes")
            .iter()
            .map(summary)
            .collect()
    }

    fn fires(&self) -> Vec<String> {
        fire_ids(&self.changes.lock().expect("changes"))
    }

    /// The fire with element ID `id`.
    fn fire(&self, id: &str) -> Element {
        self.changes
            .lock()
            .expect("changes")
            .iter()
            .rev()
            .find_map(|change| match change {
                SourceChange::Insert { element } if *element.reference().element_id == *id => {
                    Some(element.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no fire {id}"))
    }

    async fn wait(&self, condition: impl Fn(&[String]) -> bool) -> Result<()> {
        tokio::time::timeout(WAIT, async {
            loop {
                let notified = self.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if condition(&self.summary()) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .with_context(|| format!("the writer received {:?}", self.summary()))
    }
}

fn integer(element: &Element, name: &str) -> i64 {
    match element.properties().get(name) {
        Some(ElementValue::Integer(value)) => *value,
        other => panic!("{name}: {other:?}"),
    }
}

struct Instance {
    core: DrasiLib,
    control: ContinuousModelTestControl,
    admission: Arc<SourceAdmission>,
    session: ProducerSession,
    sequence: u64,
}

impl Instance {
    /// Builds and starts the instance on `directory`, its scheduler on a test
    /// clock at `now`.
    async fn start(directory: &Path, config: &Value, now: u64, writer: &Writer) -> Result<Self> {
        Self::start_with(directory, config, 64, now, writer).await
    }

    async fn start_with(
        directory: &Path,
        config: &Value,
        capacity: usize,
        now: u64,
        writer: &Writer,
    ) -> Result<Self> {
        let mut plugins = PluginRegistry::new();
        plugins.register_plugin(PluginLibrary::from_definition(
            drasi_continuous_model_scheduler::plugin()?,
        )?)?;
        let resources = HostManagementResources::new(
            &plugins,
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        let control = ContinuousModelTestControl::new(now);
        let admission = Arc::new(Mutex::new(None));
        let core = DrasiLib::builder()
            .with_component_factories(plugins.factory_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_state_store(
                "main",
                Arc::new(drasi_state_store_rocksdb::testing::provider(directory)),
            )
            .with_predictable_component_ids(true)
            .with_continuous_model_test_control_by_name(
                ComponentName::try_new("scheduler")?,
                control.clone(),
            )
            .with_application_component("schedules", {
                let admission = admission.clone();
                move |context: ApplicationContext| {
                    *admission.lock().expect("admission") = context.admission.clone();
                    let source = ApplicationSource::durable_for(&context)?;
                    Ok(ConstructedComponent::source(Box::new(source)))
                }
            })
            .with_application_component("writer", {
                let writer = writer.clone();
                move |context: ApplicationContext| {
                    let writer = writer.clone();
                    let reaction = ApplicationReaction::callback_for(&context, move |input| {
                        let writer = writer.clone();
                        async move { writer.handle(input).await }
                    })?;
                    Ok(ConstructedComponent::reaction(Box::new(reaction)))
                }
            })
            .with_definition_yaml(definition(config, capacity))
            .build()
            .await?;
        tokio::time::timeout(WAIT, core.start()).await??;
        for name in ["schedules", "scheduler", "writer"] {
            tokio::time::timeout(
                WAIT,
                core.graph_control()?
                    .component_handle_by_name(&ComponentName::try_new(name)?)?
                    .wait_started(),
            )
            .await??;
        }
        let admission = admission
            .lock()
            .expect("admission")
            .take()
            .context("the source's admission")?;
        admission.wait_active().await?;
        let session = admission
            .register_producer(ComponentId::try_new(CLIENT)?)
            .await?;
        let next = admission.producer_status(&session).await?.next_sequence;
        Ok(Self {
            core,
            control,
            admission,
            session,
            sequence: next.map_or(0, |next| next - 1),
        })
    }

    /// Admits the changes as one envelope, retrying while the admission is
    /// busy.
    async fn admit(&mut self, changes: Vec<SourceChange>) -> Result<()> {
        self.sequence += 1;
        let envelope = GraphChangeCodec::encode_changes(
            &changes,
            StreamId::try_new("client/out")?,
            self.sequence,
            None,
        )?;
        loop {
            match self
                .admission
                .admit(&self.session, self.sequence, &envelope)
                .await
            {
                Err(PipeError::Backend(error))
                    if error.downcast_ref::<AdmissionRejection>()
                        == Some(&AdmissionRejection::Busy) =>
                {
                    tokio::task::yield_now().await;
                }
                result => {
                    result?;
                    return Ok(());
                }
            }
        }
    }

    async fn advance(&self, now: &str) -> Result<DrainReport> {
        Ok(self.control.advance_to(t(now), WAIT).await?)
    }
}

fn statuses(count: usize) -> impl Fn(&[String]) -> bool {
    move |summary| {
        summary
            .iter()
            .filter(|change| change.starts_with("+ScheduleStatus"))
            .count()
            >= count
    }
}

/// A drain confirms that its outputs reached the writer's journal, not that
/// the writer handled them: wait for the writer to have `count` fires.
fn fired(count: usize) -> impl Fn(&[String]) -> bool {
    move |summary| {
        summary
            .iter()
            .filter(|change| change.starts_with("+Fire "))
            .count()
            >= count
    }
}

/// The site's time examples: weekdays at 9 a.m. in Los Angeles, `at` and
/// `after`, on the test clock and across a restart.
#[tokio::test(flavor = "multi_thread")]
async fn schedules_fire_on_the_test_clock_and_after_a_restart() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let writer = Writer::default();
    let config = json!({"defaultTimeZone": "America/Los_Angeles"});
    let mut first = Instance::start(
        directory.path(),
        &config,
        t("2026-12-08T16:00:00Z"),
        &writer,
    )
    .await?;
    first
        .admit(vec![
            schedule(
                "weekdays",
                "2026-12-08T16:00:00Z",
                json!({"cron": "0 9 * * 1-5"}),
            ),
            schedule(
                "once",
                "2026-12-08T16:00:00Z",
                json!({"at": "2026-12-08T09:00"}),
            ),
            schedule(
                "soon",
                "2026-12-08T16:00:00Z",
                json!({"after": "15m", "timeZone": "UTC"}),
            ),
        ])
        .await?;
    writer.wait(statuses(3)).await?;

    let quiet = first.advance("2026-12-08T16:14:59Z").await?;
    assert!(writer.fires().is_empty());
    let report = first.advance("2026-12-08T16:15:00Z").await?;
    writer.wait(fired(1)).await?;
    assert_eq!(writer.fires(), ["soon@2026-12-08T16:15:00Z"]);
    assert_eq!(report.physical_time_ms, t("2026-12-08T16:15:00Z"));
    assert!(report.output_sequence > quiet.output_sequence);
    assert!(report.output_persistent);
    assert_eq!(report.publication, QueryPublicationMode::Atomic);

    let report = first.advance("2026-12-08T17:00:00Z").await?;
    writer.wait(fired(3)).await?;
    let mut fires = writer.fires();
    fires.sort();
    assert_eq!(
        fires,
        [
            "once@2026-12-08T17:00:00Z",
            "soon@2026-12-08T16:15:00Z",
            "weekdays@2026-12-08T17:00:00Z"
        ]
    );
    let generation = report.output_generation;
    tokio::time::timeout(WAIT, first.core.shutdown())
        .await?
        .result?;
    drop(first);

    // A day later, on the same storage: the weekday schedule fires again,
    // the one-time schedules do not, and nothing fires twice.
    let second = Instance::start(
        directory.path(),
        &config,
        t("2026-12-09T16:59:00Z"),
        &writer,
    )
    .await?;
    let report = second.advance("2026-12-09T17:00:00Z").await?;
    assert_eq!(
        report.output_generation, generation,
        "the output keeps its epoch"
    );
    writer.wait(fired(4)).await?;
    let fires = writer.fires();
    assert_eq!(fires.len(), 4, "{fires:?}");
    assert_eq!(fires[3], "weekdays@2026-12-09T17:00:00Z");
    let fire = writer.fire("weekdays@2026-12-09T17:00:00Z");
    assert_eq!(integer(&fire, "missed"), 0);
    tokio::time::timeout(WAIT, second.core.shutdown())
        .await?
        .result?;
    Ok(())
}

/// A new `defaultTimeZone` at a restart computes again the next time of a
/// schedule without its own zone, and the scheduler publishes its changed
/// status at once, before the schedule fires.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_default_zone_publishes_each_changed_status_at_once() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let writer = Writer::default();
    let mut first = Instance::start(
        directory.path(),
        &json!({}),
        t("2026-12-08T08:00:00Z"),
        &writer,
    )
    .await?;
    first
        .admit(vec![schedule(
            "daily",
            "2026-12-08T08:00:00Z",
            json!({"cron": "0 9 * * *"}),
        )])
        .await?;
    writer.wait(statuses(1)).await?;
    tokio::time::timeout(WAIT, first.core.shutdown())
        .await?
        .result?;
    drop(first);

    let second = Instance::start(
        directory.path(),
        &json!({"defaultTimeZone": "America/New_York"}),
        t("2026-12-08T08:30:00Z"),
        &writer,
    )
    .await?;
    second.advance("2026-12-08T08:30:00Z").await?;
    writer
        .wait(|summary| {
            summary
                .iter()
                .any(|change| change == "~ScheduleStatus daily")
        })
        .await?;
    assert!(writer.fires().is_empty(), "nothing is due yet");
    let status = writer
        .changes
        .lock()
        .expect("changes")
        .iter()
        .rev()
        .find_map(|change| match change {
            SourceChange::Replace { element } if label(element) == "ScheduleStatus" => {
                Some(element.clone())
            }
            _ => None,
        })
        .context("the replaced status")?;
    assert_eq!(
        status.properties().get("timeZone"),
        Some(&ElementValue::String(Arc::from("America/New_York")))
    );
    tokio::time::timeout(WAIT, second.core.shutdown())
        .await?
        .result?;
    Ok(())
}

/// The journal holds at most one output the writer has not handled, so a
/// slow writer holds the scheduler's next fire back, and none is lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_writer_holds_back_the_next_fire() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let writer = Writer::default();
    let mut instance = Instance::start_with(
        directory.path(),
        &json!({"maxFiresPerOutput": 1}),
        1,
        t("2026-12-08T08:00:00Z"),
        &writer,
    )
    .await?;
    instance
        .admit(
            ["a", "b", "c"]
                .into_iter()
                .map(|id| schedule(id, "2026-12-08T08:00:00Z", json!({"cron": "0 9 * * *"})))
                .collect(),
        )
        .await?;
    writer.wait(statuses(3)).await?;
    let entered = writer.entered.load(Ordering::Acquire);
    let gate = Arc::new(Semaphore::new(0));
    *writer.gate.lock().expect("gate") = Some(gate.clone());

    // The first fire waits for the writer, the second for room in the
    // journal, and the drain with them.
    assert!(instance
        .control
        .advance_to(t("2026-12-08T09:00:00Z"), Duration::from_secs(2))
        .await
        .is_err());
    assert_eq!(writer.entered.load(Ordering::Acquire), entered + 1);
    assert!(writer.fires().is_empty());
    // Handling the first makes room for the next, one output at a time.
    gate.add_permits(1);
    writer
        .wait(|summary| summary.iter().any(|change| change.starts_with("+Fire")))
        .await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(writer.fires().len(), 1);
    assert_eq!(writer.entered.load(Ordering::Acquire), entered + 2);
    gate.add_permits(100);
    instance.control.wake(WAIT).await?;
    writer.wait(fired(3)).await?;
    let mut fires = writer.fires();
    fires.sort();
    assert_eq!(
        fires,
        [
            "a@2026-12-08T09:00:00Z",
            "b@2026-12-08T09:00:00Z",
            "c@2026-12-08T09:00:00Z"
        ]
    );
    tokio::time::timeout(WAIT, instance.core.shutdown())
        .await?
        .result?;
    Ok(())
}

/// Stopped for three hours, each schedule's catch-up policy decides which
/// of the 17 missed times fire.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_hours_follows_each_catch_up_policy() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let writer = Writer::default();
    let config = json!({"maxCatchUp": 3});
    let mut first = Instance::start(
        directory.path(),
        &config,
        t("2026-12-08T08:00:00Z"),
        &writer,
    )
    .await?;
    first
        .admit(
            ["latest", "all", "none"]
                .into_iter()
                .map(|policy| {
                    schedule(
                        policy,
                        "2026-12-08T08:00:00Z",
                        json!({"cron": "*/10 * * * *", "catchUp": policy}),
                    )
                })
                .collect(),
        )
        .await?;
    writer.wait(statuses(3)).await?;
    first.advance("2026-12-08T08:10:00Z").await?;
    writer.wait(fired(3)).await?;
    assert_eq!(writer.fires().len(), 3);
    tokio::time::timeout(WAIT, first.core.shutdown())
        .await?
        .result?;
    drop(first);

    let second = Instance::start(
        directory.path(),
        &config,
        t("2026-12-08T11:05:30Z"),
        &writer,
    )
    .await?;
    second.control.wake(WAIT).await?;
    writer.wait(fired(7)).await?;
    let fires = writer.fires();
    let mut after: Vec<&str> = fires[3..].iter().map(String::as_str).collect();
    after.sort();
    assert_eq!(
        after,
        [
            "all@2026-12-08T10:40:00Z",
            "all@2026-12-08T10:50:00Z",
            "all@2026-12-08T11:00:00Z",
            "latest@2026-12-08T11:00:00Z"
        ]
    );
    assert_eq!(
        integer(&writer.fire("latest@2026-12-08T11:00:00Z"), "missed"),
        16
    );
    assert_eq!(
        integer(&writer.fire("all@2026-12-08T10:40:00Z"), "missed"),
        14
    );
    assert_eq!(
        integer(&writer.fire("all@2026-12-08T10:50:00Z"), "missed"),
        0
    );
    // `none` fires its next time, reporting what it skipped.
    second.advance("2026-12-08T11:10:00Z").await?;
    writer
        .wait(|summary| {
            summary
                .iter()
                .any(|change| change == "+Fire none@2026-12-08T11:10:00Z")
        })
        .await?;
    assert_eq!(
        integer(&writer.fire("none@2026-12-08T11:10:00Z"), "missed"),
        17
    );
    tokio::time::timeout(WAIT, second.core.shutdown())
        .await?
        .result?;
    Ok(())
}

/// A fire the writer failed to handle before the instance stopped reaches it
/// again after the restart, with the same ID, and the schedule does not fire
/// that time again.
#[tokio::test(flavor = "multi_thread")]
async fn an_unconfirmed_fire_replays_with_its_id_after_a_restart() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let writer = Writer::default();
    let config = json!({});
    let mut first = Instance::start(
        directory.path(),
        &config,
        t("2026-12-08T08:00:00Z"),
        &writer,
    )
    .await?;
    first
        .admit(vec![schedule(
            "s",
            "2026-12-08T08:00:00Z",
            json!({"cron": "0 9 * * *"}),
        )])
        .await?;
    writer.wait(statuses(1)).await?;
    writer.fail_fires.store(true, Ordering::Release);
    // The clock can confirm publication to the journal before the writer fails.
    // A failure observed while the drain is still pending also fails the drain.
    if let Err(error) = first.advance("2026-12-08T09:00:00Z").await {
        if !format!("{error:#}").contains("the writer failed before handling a fire") {
            return Err(error);
        }
    }
    tokio::time::timeout(WAIT, writer.fire_failed.notified())
        .await
        .context("the writer did not attempt the unconfirmed fire")?;
    assert!(writer.fires().is_empty());
    assert_eq!(
        writer
            .failed
            .lock()
            .expect("failed")
            .first()
            .map(String::as_str),
        Some("s@2026-12-08T09:00:00Z")
    );
    // The process ends before the writer confirms the fire.
    tokio::time::timeout(WAIT, first.core.shutdown())
        .await
        .context("shutdown with an unconfirmed fire timed out")?
        .result
        .expect_err("the writer has not acknowledged the fire");
    drop(first);

    writer.fail_fires.store(false, Ordering::Release);
    let second = Instance::start(
        directory.path(),
        &config,
        t("2026-12-08T09:30:00Z"),
        &writer,
    )
    .await?;
    writer
        .wait(|summary| {
            summary
                .iter()
                .any(|change| change == "+Fire s@2026-12-08T09:00:00Z")
        })
        .await?;
    second.control.wake(WAIT).await?;
    assert_eq!(writer.fires(), ["s@2026-12-08T09:00:00Z"]);
    second.advance("2026-12-09T09:00:00Z").await?;
    writer.wait(fired(2)).await?;
    assert_eq!(
        writer.fires(),
        ["s@2026-12-08T09:00:00Z", "s@2026-12-09T09:00:00Z"]
    );
    tokio::time::timeout(WAIT, second.core.shutdown())
        .await?
        .result?;
    Ok(())
}

/// The scheduler object of the lifecycle test.
const SCHEDULER: &str = "4b0f8c1e-2d3a-4e5f-8a6b-7c8d9e0f1a2b";
/// The construction scope of the lifecycle test.
const SCOPE: &str = "scheduler-lifecycle";

/// A scheduler object on the RocksDB store in `directory`, initialized and
/// started.
async fn started(directory: &Path) -> Result<PluginComponentProxy> {
    let library = PluginLibrary::from_definition(drasi_continuous_model_scheduler::plugin()?)?;
    let factory = library
        .factories()
        .first()
        .cloned()
        .context("the scheduler's factory")?;
    let mut scheduler = factory.create_component_with_processing_resource(
        ComponentId::try_new(SCHEDULER)?,
        json!({"stream": "scheduler/out"}),
        Scope {
            instance_id: SCOPE.into(),
            graph_id: SCOPE.into(),
            generation: 1,
        },
        &PluginProcessingResource::new(Arc::new(drasi_state_store_rocksdb::testing::provider(
            directory,
        ))),
        None,
    )?;
    scheduler.initialize(&hooks::initialize()).await?;
    scheduler.start(&hooks::start()).await?;
    Ok(scheduler)
}

/// `changes` as input from a persistent producer.
fn input(changes: &[SourceChange], sequence: u64) -> Result<InputEnvelope> {
    let producer: GraphProducerIdentity = serde_json::from_value(json!({
        "construction_scope": SCOPE,
        "graph_id": SCOPE,
        "component_id": CLIENT,
        "stream": "schedules/out",
        "incarnation": 1,
        "persistent": true,
    }))?;
    let mut envelope =
        GraphChangeCodec::encode_changes(changes, producer.stream().clone(), sequence, None)?;
    GraphProducerProgress::annotate(&mut envelope, &producer, sequence)?;
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
}

/// The scheduler's output rows, as its snapshot reader serves them.
async fn snapshot(scheduler: &PluginComponentProxy) -> Result<OutputSnapshot> {
    Ok(scheduler
        .output_readers()
        .ports()
        .get(&PortId::try_new("out")?)
        .and_then(|port| port.snapshot().cloned())
        .context("the scheduler's snapshot reader")?
        .snapshot()
        .await?)
}

/// A restart of the same object keeps its schedules and its output.
/// `Preserve` keeps them for the next object on the same store. `Erase` is
/// refused while the scheduler runs, repeats safely and retires the object,
/// and the next object starts with no schedules, no rows and a new output
/// epoch. The schedule is a year away, so the status row is its only row.
#[tokio::test(flavor = "multi_thread")]
async fn dispose_preserves_or_erases_the_schedules() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let next_year = chrono::Utc::now() + chrono::Duration::days(365);
    let effective = next_year.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    let mut first = started(directory.path()).await?;
    let output = first
        .transform(input(
            &[schedule(
                "yearly",
                &effective,
                json!({"after": "1d", "timeZone": "UTC"}),
            )],
            1,
        )?)
        .await?;
    first.delivery_completed(&output).await?;
    let held = snapshot(&first).await?;
    assert_eq!(held.records().len(), 1, "the schedule's status row");
    first.stop(&hooks::stop()).await?;
    first.start(&hooks::start()).await?;
    let restarted = snapshot(&first).await?;
    assert_eq!(restarted.records(), held.records());
    assert_eq!(restarted.cursor(), held.cursor());
    first.stop(&hooks::stop()).await?;
    first.dispose(&hooks::dispose()).await?;
    drop(first);

    let mut second = started(directory.path()).await?;
    let preserved = snapshot(&second).await?;
    assert_eq!(preserved.records(), held.records());
    assert_eq!(preserved.cursor().epoch(), held.cursor().epoch());
    assert!(
        second.dispose(&hooks::erase()).await.is_err(),
        "a running scheduler is not erased"
    );
    second.stop(&hooks::stop()).await?;
    second.dispose(&hooks::erase()).await?;
    second.dispose(&hooks::erase()).await?;
    assert!(
        second.start(&hooks::start()).await.is_err(),
        "an erased scheduler stays retired"
    );
    second.dispose(&hooks::dispose()).await?;
    drop(second);

    let mut third = started(directory.path()).await?;
    let erased = snapshot(&third).await?;
    assert!(erased.records().is_empty(), "{:?}", erased.records());
    assert_ne!(erased.cursor().epoch(), held.cursor().epoch());
    third.stop(&hooks::stop()).await?;
    third.dispose(&hooks::erase()).await?;
    Ok(())
}
