// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged graph has all its data in one store (M1, L1, L2): `orders` -> `big-orders` ->
//! `email`, with the store `disk`. The configuration of each instance here is in memory, with
//! the permission of `HostFacts::has_the_ids_in_memory`.

use std::{
    future::{Future, IntoFuture as _},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use drasi_contracts::{contract::prelude::*, sync::MutexExt as _};
use drasi_core::{
    graph::{IndexBundle, StateStore, StoreInventory},
    interface::{GraphLog, GraphLogError, GraphLogStore, IndexError, LogPart, StorageDurability},
};
use drasi_core_types::StorageScope;
use drasi_scripted_components::{
    Gate, Hook, Keep, Script, ScriptedBootstrapProvider, ScriptedReaction, ScriptedSource,
    ScriptedStateStore, Scripts,
};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use ordered_float::OrderedFloat;

use crate::{
    definition::{
        GraphDefinition, GraphDefinitionExt, ProviderDescriptor, ProviderRegistry, ResourceRole,
    },
    graph::{
        instance::components::INSTANCE_GRAPH_ID, ComponentTypeRegistry, ConfigurationResolver,
        ConfigurationResolverResource, ConfigurationSchema, DesiredTopology,
        ImplementationIdentity, LifecycleState, ResourceEntry, ResourceHandle, ResourceId,
        ResourceSpecification, StoreInMemory,
    },
    management::{memory::MemoryConfigStore, Concern, ManagementResourceResolver, Request},
    observability::{
        MetricRegistrationContext, TelemetryOptions, TelemetryProfile, TelemetrySettings,
    },
    status::{Activity, Cause, ChangeStatus, Flow, Problem},
    test_fixtures::{
        creation::BuilderFixtures as _,
        metrics::RecordingMetrics,
        scripted::{self, handle, wait_state, NoSettings},
    },
    DrasiLib, DrasiLibBuilder,
};

mod losses;
mod places;
mod room;

const LIMIT: Duration = Duration::from_secs(20);
const NAMES: [&str; 3] = ["orders", "big-orders", "email"];
const DISK: &str = "stateStores: { disk: { kind: drasi.state-store/application } }\n";
const KIND: &str = "kind: test.continuous-model/scripted";

/// Keeps the count of the orders in its state and in its index.
struct Counted {
    index: IndexHandle,
}

#[derive(Settings)]
struct CountedSettings {
    #[setting(keeps_data)]
    size: Option<i64>,
}

#[component("test/counted")]
impl ContinuousModel for Counted {
    type Settings = CountedSettings;

    fn build(_: CountedSettings, build: &Build) -> Result<Self> {
        let index = build.index()?;
        Ok(Self { index })
    }

    fn ports(_: &CountedSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        ports.needs(Need::StateStore);
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::empty())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let results = &self.index.results;
        results
            .increment_value_count(0, OrderedFloat(1.0), 1)
            .await?;
        let count: i64 = step.state().get("count").await?.unwrap_or(0);
        step.state().put("count", count + 1).await?;
        step.push("out", record.changes().to_vec())?;
        Ok(())
    }
}

/// Another plugin of the kind of [`Counted`]: its OUT port has another name.
struct OtherPort;

#[component("test/counted")]
impl ContinuousModel for OtherPort {
    type Settings = CountedSettings;

    fn build(_: CountedSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn ports(_: &CountedSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("other");
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::empty())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

/// Another plugin of the kind of [`Counted`]: it refuses the size 0.
struct Picky;

#[component("test/counted")]
impl ContinuousModel for Picky {
    type Settings = CountedSettings;

    fn build(_: CountedSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn ports(settings: &CountedSettings, ports: &mut Ports) -> Result<()> {
        if settings.size == Some(0) {
            return Err(Error::permanent("the size 0 is too small"));
        }
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::empty())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        step.push("out", record.changes().to_vec())?;
        Ok(())
    }
}

/// Another plugin of the kind of `email`: its IN port has another name.
struct OtherReader;

#[component("test/scripted")]
impl Reaction for OtherReader {
    type Settings = NoSettings;

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("other");
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

async fn flow_of(core: &DrasiLib, name: &str) -> Flow {
    core.component(name).await.unwrap().flow
}

/// The three components, with this entry of `big-orders`. Each starts empty.
fn components(big_orders: &str) -> String {
    format!(
        "version: 1
sources: {{ orders: {{ kind: test.source/scripted }} }}
continuousModels: {{ big-orders: {{ {big_orders}, inputs: [orders], bootstrap: none }} }}
reactions: {{ email: {{ kind: test.reaction/scripted, inputs: [big-orders], bootstrap: none }} }}
"
    )
}

fn logged(steps_behind: usize) -> String {
    format!("graph: {{ kind: logged, stateStore: disk, stepsBehind: {steps_behind} }}\n")
}

fn yaml(text: &str) -> GraphDefinition {
    GraphDefinition::from_yaml(text).unwrap()
}

fn builder(scripts: &Scripts, disk: Arc<dyn StateStore>, text: &str) -> DrasiLibBuilder {
    let mut builder = scripted::builder(scripts)
        .with_component::<Counted>()
        .with_state_store("disk", disk)
        .with_definition_yaml(text);
    builder.has_the_ids_in_memory = true;
    builder
}

/// A started instance with this store.
async fn started(scripts: &Scripts, disk: Arc<dyn StateStore>, text: &str) -> DrasiLib {
    let core = in_time(builder(scripts, disk, text).build()).await.unwrap();
    in_time(core.start()).await.unwrap();
    core
}

fn scripted_disk() -> (Script, Arc<ScriptedStateStore>) {
    let script = Scripts::new().script("disk");
    let store = ScriptedStateStore::new(&script);
    (script, Arc::new(store))
}

fn on_disk(path: &Path, has_archive: bool) -> Arc<RocksDbGraphStateStore> {
    let budget = RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).unwrap();
    let options = RocksIndexOptions::new(has_archive, false, budget);
    Arc::new(RocksDbGraphStateStore::new(path, options))
}

async fn in_time<T>(work: impl Future<Output = T>) -> T {
    // The calls of a whole instance are large.
    let done = tokio::time::timeout(LIMIT, Box::pin(work)).await;
    done.expect("it ends in its time")
}

async fn all_are(core: &DrasiLib, state: LifecycleState) {
    for name in NAMES {
        wait_state(core, name, state).await;
    }
}

fn states(core: &DrasiLib) -> [LifecycleState; 3] {
    NAMES.map(|name| handle(core, name).observed().unwrap().state())
}

/// The log of the graph of this instance.
async fn log_of(store: &dyn GraphLogStore, scripts: &Scripts) -> Result<Arc<dyn GraphLog>, String> {
    let graph = StorageScope::new(INSTANCE_GRAPH_ID);
    let name = StorageScope::new(scripts.instance().as_str())
        .nested(&graph)
        .storage_key();
    let log = store.open_log(&name).await;
    log.map_err(|error| match error {
        GraphLogError::AlreadyOpen(_) => "it is open".to_owned(),
        error => error.to_string(),
    })
}

fn line(core: &DrasiLib) -> Option<drasi_graph_runner::LineNow> {
    let graph = core.graph_control().unwrap();
    graph.registry_snapshot().flow.line()
}

/// Waits until the line is so. It is no longer than `most` before that.
async fn line_is(core: &DrasiLib, most: usize, is: impl Fn(&drasi_graph_runner::LineNow) -> bool) {
    in_time(async {
        loop {
            let line = line(core).expect("the runner is a logged one");
            assert!(line.not_stored <= most, "{line:?}");
            if is(&line) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
}

fn order(name: &str) -> Change {
    Change::insert(Node::new("Order", name))
}

async fn push(scripts: &Scripts, name: &str) {
    let orders = scripts.script("orders");
    orders.wait_run().await.unwrap();
    let out = orders.outputs().await.unwrap();
    in_time(async { out.push("out", order(name)).await })
        .await
        .unwrap();
}

/// `orders` sends one order, and `email` gets it.
async fn order_reaches_email(scripts: &Scripts, name: &str) {
    let email = scripts.script("email");
    let records = email.records().len() + 1;
    push(scripts, name).await;
    email.wait_records(records).await.unwrap();
    assert_eq!(email.received().last().unwrap().id(), name);
}

async fn applied(core: &DrasiLib, text: &str) {
    let change = core.apply(Request::merge(yaml(text))).await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
}

async fn shut_down(core: DrasiLib) {
    in_time(core.shutdown()).await.result.unwrap();
}

/// The needs of the graph that nothing gives, as (component, reason). Each names `graph` and
/// the store.
fn needs_of_the_graph(causes: &[Cause]) -> Vec<(String, String)> {
    let need = |cause: &Cause| match &cause.problem {
        Problem::NeedNotMet {
            key, part, reason, ..
        } => {
            assert_eq!(&**key, "graph");
            assert_eq!(part.as_deref(), Some("store `disk`"));
            (cause.component.clone(), reason.clone())
        }
        other => panic!("no need of the graph: {other:?}"),
    };
    causes.iter().map(need).collect()
}

/// Every component is Pending for the same need of the graph, and none has failed.
async fn all_wait(core: &DrasiLib, reason: &str) {
    all_are(core, LifecycleState::Pending).await;
    let causes = core.needs_fixing().await.unwrap();
    let needs = needs_of_the_graph(&causes);
    assert_eq!(needs.len(), NAMES.len(), "{causes:?}");
    for (_, why) in needs {
        assert!(why.contains(reason), "{why}");
    }
}

#[tokio::test]
async fn m1_a_memory_graph_opens_no_log() {
    let folder = tempfile::tempdir().unwrap();
    let store = on_disk(folder.path(), true);
    let scripts = Scripts::new();
    let own = format!("{KIND}, config: {{ needs: [indexStore] }}, stateStore: disk");
    let core = started(&scripts, store.clone(), &(components(&own) + DISK)).await;
    all_are(&core, LifecycleState::Running).await;
    order_reaches_email(&scripts, "first").await;
    assert!(line(&core).is_none());
    // Nobody has it open, and it has nothing.
    let log = log_of(&*store, &scripts).await.unwrap();
    assert_eq!(log.stored_through(), 0);
    drop(log);
    let big_orders = handle(&core, "big-orders").id().clone();
    assert!(has_its_own_store(&*store, &big_orders).await);
    shut_down(core).await;
}

async fn has_its_own_store(store: &dyn StateStore, id: &ComponentId) -> bool {
    match store.inventory().await.unwrap() {
        StoreInventory::Listed { owners, .. } => owners.iter().any(|it| it.owner == *id),
        StoreInventory::Unlisted => panic!("the store lists its owners"),
    }
}

#[tokio::test]
async fn m1_every_component_of_a_logged_graph_is_in_the_store_of_the_log() {
    let (disk, store) = scripted_disk();
    let scripts = Scripts::new();
    let text = components("kind: test.continuous-model/counted") + DISK + &logged(0);
    let core = started(&scripts, store.clone(), &text).await;
    all_are(&core, LifecycleState::Running).await;
    order_reaches_email(&scripts, "first").await;
    in_time(core.idle()).await.unwrap();
    assert!(disk.writes() > 0);
    assert_eq!(line(&core).unwrap().steps_behind, 0);
    let ids = NAMES.map(|name| handle(&core, name).id().clone());
    // The store refuses to open indexes for a component.
    for component in core.graph().await.unwrap().components {
        assert_eq!(component.slots, [], "{}", component.name);
    }
    shut_down(core).await;
    let log = log_of(&*store, &scripts).await.unwrap();
    assert!(rows(&*log, &ids[1]).await > 0);
}

/// How many rows the log has of the component alone.
async fn rows(log: &dyn GraphLog, id: &ComponentId) -> usize {
    all_rows(log, id).await.len()
}

/// What the store has of `big-orders` after one order: the rows of its state, the count in its
/// index and the writes since the order came. `fails`: the write of its step fails.
async fn stored_of_a_step(fails: bool) -> (usize, isize, u64) {
    let (disk, store) = scripted_disk();
    let scripts = Scripts::new();
    let text = components("kind: test.continuous-model/counted") + DISK + &logged(0);
    let core = started(&scripts, store.clone(), &text).await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    let before = disk.writes();
    if fails {
        // The first write is the step of `orders`.
        disk.fail_write(2);
    }
    let id = handle(&core, "big-orders").id().clone();
    push(&scripts, "first").await;
    match fails {
        true => {
            let step = core.idle();
            in_time(step).await.unwrap_err();
        }
        false => {
            let email = scripts.script("email");
            email.wait_records(1).await.unwrap();
            in_time(core.idle()).await.unwrap();
        }
    }
    // The end of a graph whose store failed is step 16.
    let ended = in_time(core.shutdown()).await.result;
    assert!(fails || ended.is_ok(), "{ended:?}");
    drop(core);
    let log = log_of(&*store, &scripts).await.unwrap();
    (
        rows(&*log, &id).await,
        indexed(&*log, &id).await,
        log.stored_through() - before,
    )
}

/// Each series of the data is registered once: the runner that only tries the graph has nobody who
/// counts. A step ends before its store has it, so it has no time of a commit.
#[tokio::test]
async fn l1_a_logged_graph_counts_its_records_and_its_steps() {
    let metrics = RecordingMetrics::default();
    let context = MetricRegistrationContext::new(Arc::new(metrics.clone()), Default::default());
    let settings = TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false);
    let telemetry = TelemetryOptions::new(settings).with_metric_context(context.unwrap());
    let (_, store) = scripted_disk();
    let scripts = Scripts::new();
    let text = components("kind: test.continuous-model/counted") + DISK + &logged(1);
    let builder = builder(&scripts, store, &text).with_telemetry(telemetry);
    let core = in_time(builder.build()).await.unwrap();
    in_time(core.start()).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    for name in ["first", "second"] {
        order_reaches_email(&scripts, name).await;
    }
    in_time(core.idle()).await.unwrap();
    // Two components send, and two others get that in a step for each.
    let (step, commit) = ([("operation", "step")], [("operation", "commit")]);
    for (series, labels) in [
        ("drasi.component.outputs_emitted", &[][..]),
        ("drasi.component.inputs_processed", &[][..]),
        ("drasi.component.calls", &step[..]),
    ] {
        let of_data = metrics.matching(series, labels);
        let counts: Vec<_> = of_data.iter().map(|it| it.counter).collect();
        assert_eq!(counts, [2, 2], "{series}");
        assert!(of_data.iter().all(|it| it.registrations == 1), "{series}");
    }
    let times = metrics.histogram("drasi.component.operation.duration", &step);
    assert_eq!(times.len(), 4);
    assert!(metrics
        .matching("drasi.component.calls", &commit)
        .is_empty());
    shut_down(core).await;
}

#[tokio::test]
async fn l1_a_step_is_stored_with_its_state_its_index_and_its_records() {
    let (state, index, writes) = stored_of_a_step(false).await;
    assert!(state > 0 && writes > 1, "{state} rows, {writes} writes");
    assert_eq!(index, 1);
    // Only the step of `orders` is there: nothing that `big-orders` kept, and no record of it. The
    // one row says with which settings its data is made, and it came when `big-orders` began.
    assert_eq!(stored_of_a_step(true).await, (1, 0, 1));
}

#[tokio::test]
async fn l2_the_graph_is_no_more_than_steps_behind_ahead() {
    for steps_behind in [0, 2] {
        let (disk, store) = scripted_disk();
        let scripts = Scripts::new();
        scripts.script("big-orders").keep(Keep::Count);
        let text = components(KIND) + DISK + &logged(steps_behind);
        let core = started(&scripts, store, &text).await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(line(&core).unwrap().steps_behind, steps_behind);
        let gate = disk.hold_stored();
        let out = scripts.script("orders").outputs().await.unwrap();
        let pushes = async {
            for name in ["first", "second", "third"] {
                out.push("out", order(name)).await.unwrap();
            }
        };
        let most = steps_behind.max(1);
        let looks = async {
            gate.entered().await.unwrap();
            line_is(&core, most, |line| {
                line.not_stored == most && !line.waiting.is_empty()
            })
            .await;
            // L3: a reaction gets only what the store has.
            assert_eq!(scripts.script("email").records().len(), 0);
            gate.release();
        };
        in_time(async { tokio::join!(pushes, looks) }).await;
        let email = scripts.script("email");
        in_time(core.idle()).await.unwrap();
        assert!(!email.records().is_empty());
        assert_eq!(line(&core).unwrap().not_stored, 0);
        shut_down(core).await;
    }
}

/// U4: `big-orders` refuses a setting while the store does not answer, so its work cannot end, and
/// a stop cuts it at its limit. The graph is Changing until the refusal is on record (P12), and
/// the component is Failed with it when the `stop` has ended: its object is not started again.
#[tokio::test(start_paused = true)]
async fn u4_a_stop_that_cuts_the_end_of_the_work_loses_no_refusal() {
    for of_the_instance in [false, true] {
        let (disk, store) = scripted_disk();
        let scripts = Scripts::new();
        let text = |setting: u32| {
            components(&format!("{KIND}, config: {{ liveSetting: {setting} }}"))
                + DISK
                + &logged(0)
                + "instance: { constructionTimeoutMs: 500, cleanupTimeoutMs: 500 }\n"
        };
        let core = started(&scripts, store, &text(0)).await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        let script = scripts.script("big-orders");
        script.fail_next(Hook::SettingsChanged, Error::permanent("not this"));
        // The write of an order takes the one place that the line has.
        let gate = disk.hold_stored();
        let sends = scripts.clone();
        let sent = tokio::spawn(async move { push(&sends, "first").await });
        gate.entered().await.unwrap();
        let change = core.apply(yaml(&text(1))).await.unwrap();
        script.wait_count(Hook::SettingsChanged, 1).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(core.status().await.unwrap().change, ChangeStatus::Changing);

        let answers = async {
            // The drain has reached its limit, and the `stop` has not.
            tokio::time::sleep(Duration::from_millis(750)).await;
            gate.release();
        };
        let stops = async {
            match of_the_instance {
                true => core.stop().await.is_ok(),
                false => core.stop_component("big-orders").await.is_ok(),
            }
        };
        in_time(async { tokio::join!(stops, answers) }).await;
        sent.await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        let causes = core.needs_fixing().await.unwrap();
        let refused = |it: &Cause| matches!(it.problem, Problem::UpdateRefused { .. });
        assert!(matches!(&causes[..], [it] if refused(it)), "{causes:?}");
        match of_the_instance {
            true => drop(core.start().await),
            false => drop(core.start_component("big-orders").await.unwrap_err()),
        }
        wait_state(&core, "big-orders", LifecycleState::Failed).await;
        assert_eq!(script.count(Hook::Start), 1);
        shut_down(core).await;
    }
}

#[tokio::test]
async fn t2_a_logged_graph_waits_for_a_store_that_is_absent() {
    let (disk, store) = scripted_disk();
    let scripts = Scripts::new();
    let core = started(&scripts, store, &(components(KIND) + &logged(0))).await;
    all_are(&core, LifecycleState::Pending).await;
    let causes = core.needs_fixing().await.unwrap();
    let names_disk = |cause: &Cause| matches!(&cause.problem, Problem::ResourceMissing { resource, .. } if resource.contains("disk"));
    assert!(
        !causes.is_empty() && causes.iter().all(names_disk),
        "{causes:?}"
    );
    assert!(line(&core).is_none());
    assert_eq!(disk.writes(), 0);

    applied(&core, &format!("version: 1\n{DISK}")).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    order_reaches_email(&scripts, "first").await;
    assert!(line(&core).is_some());
    shut_down(core).await;
}

#[tokio::test]
async fn t2_a_log_that_does_not_open_fails_no_component() {
    let (_, store) = scripted_disk();
    let scripts = Scripts::new();
    let other = log_of(&*store, &scripts).await.unwrap();
    let text = components(KIND) + DISK + &logged(0);
    let core = started(&scripts, store, &text).await;
    all_wait(&core, "the log of the graph does not open").await;

    drop(other);
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    order_reaches_email(&scripts, "first").await;
    shut_down(core).await;
}

#[tokio::test]
async fn d2_a_store_that_cannot_keep_a_log_is_named() {
    let scripts = Scripts::new();
    let text = components(KIND) + DISK + &logged(0);
    let core = started(&scripts, StoreInMemory::shared(true), &text).await;
    all_wait(&core, "store `disk` cannot keep a log").await;
    let validated = core.validate(&yaml(&text)).await.unwrap();
    assert_eq!(
        needs_of_the_graph(&validated.will_wait),
        needs_of_the_graph(&core.needs_fixing().await.unwrap())
    );
    shut_down(core).await;
}

/// The store that is always there is one of them.
#[tokio::test]
async fn d2_the_store_in_memory_of_every_instance_cannot_keep_a_log() {
    let (_, store) = scripted_disk();
    let text = components(KIND) + "graph: { kind: logged, stateStore: memory }\n";
    let core = started(&Scripts::new(), store, &text).await;
    all_are(&core, LifecycleState::Pending).await;
    let causes = core.needs_fixing().await.unwrap();
    assert_eq!(causes.len(), NAMES.len(), "{causes:?}");
    for cause in causes {
        let Problem::NeedNotMet { part, reason, .. } = cause.problem else {
            panic!("{cause:?}");
        };
        assert_eq!(part.as_deref(), Some("store `memory`"));
        assert!(reason.contains("cannot keep a log"), "{reason}");
    }
    shut_down(core).await;
}

#[tokio::test]
async fn c7_the_log_meets_the_need_of_a_state_store() {
    let (_, store) = scripted_disk();
    let scripts = Scripts::new();
    let needs = format!("{KIND}, config: {{ needs: [stateStore, indexStore, archive] }}");
    let text = components(&needs) + DISK + &logged(0);
    let core = started(&scripts, store, &text).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    let validated = core.validate(&yaml(&text)).await.unwrap();
    assert_eq!((validated.faults, validated.will_wait), (vec![], vec![]));
    shut_down(core).await;
}

#[tokio::test]
async fn c7_a_log_without_an_archive_leaves_the_query_waiting() {
    let folder = tempfile::tempdir().unwrap();
    let scripts = Scripts::new();
    let needs = format!("{KIND}, config: {{ needs: [archive] }}");
    let text = components(&needs) + DISK + &logged(0);
    let core = started(&scripts, on_disk(folder.path(), false), &text).await;
    wait_state(&core, "orders", LifecycleState::Running).await;
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    let validated = core.validate(&yaml(&text)).await.unwrap();
    for causes in [core.needs_fixing().await.unwrap(), validated.will_wait] {
        let needs = needs_of_the_graph(&causes);
        let [(component, reason)] = &needs[..] else {
            panic!("{needs:?}");
        };
        assert_eq!(component, "big-orders");
        assert!(reason.contains("store `disk`"), "{reason}");
        assert!(reason.contains("keeps no archive"), "{reason}");
    }
    shut_down(core).await;
}

/// Gives secret stores, and a kind of store that is not built and whose data goes with a change
/// of it.
struct Host;

/// Every secret is there.
struct Vault;

#[async_trait::async_trait]
impl ConfigurationResolver for Vault {
    fn validate_reference(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resolve(&self, _: &str) -> anyhow::Result<serde_json::Value> {
        Ok("made up for this test".into())
    }
}

impl crate::PluginSet for Host {
    fn component_types(&self) -> anyhow::Result<ComponentTypeRegistry> {
        Ok(ComponentTypeRegistry::default())
    }

    fn provider_factories(&self) -> anyhow::Result<ProviderRegistry> {
        ProviderRegistry::with([ProviderDescriptor {
            role: ResourceRole::StateStore,
            implementation: ImplementationIdentity::try_new("test.state-store/other", "1")?,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: Default::default(),
                allow_additional: true,
            },
            json_schema: None,
            kind_capabilities: drasi_contracts::KindCapabilities::new(),
            declare: None,
            validate: None,
        }])
    }

    fn management_resources(&self) -> anyhow::Result<Arc<dyn ManagementResourceResolver>> {
        Ok(Arc::new(Self))
    }
}

#[async_trait::async_trait]
impl ManagementResourceResolver for Host {
    fn plan_update(
        &self,
        _: &ResourceId,
        _: &DesiredTopology,
        _: &DesiredTopology,
    ) -> anyhow::Result<Loss> {
        Ok(Loss::Data)
    }

    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        match entry {
            ResourceEntry::SecretStore { .. } => {
                let resolver = ConfigurationResolverResource(Arc::new(Vault));
                Ok(ResourceHandle::new(
                    specification.purpose,
                    Arc::new(resolver),
                ))
            }
            _ => anyhow::bail!("no test opens it"),
        }
    }
}

const OTHER: &str = "stateStores: { disk: { kind: test.state-store/other } }\n";

/// Whether a store can keep a log is known when its plugin has opened it.
#[tokio::test]
async fn d2_a_store_that_is_not_open_yet_is_a_warning() {
    let (_, store) = scripted_disk();
    let core = builder(&Scripts::new(), store, "version: 1\n").with_plugins(&Host);
    let core = in_time(core.build()).await.unwrap();
    let warnings = async |text: String| {
        let preview = core.preview(Request::replace(yaml(&text))).await.unwrap();
        let of_the_log = |concern: &Concern| matches!(concern, Concern::LogNotKnownYet { store } if store == "disk");
        let warnings = preview.findings.warnings.into_iter();
        warnings.filter(|it| of_the_log(&it.concern)).count()
    };
    assert_eq!(warnings(components(KIND) + OTHER).await, 0);
    assert_eq!(warnings(components(KIND) + OTHER + &logged(0)).await, 3);
    shut_down(core).await;
}

/// `orders` -> `big-orders` -> `email`, whose definition and whose log outlive the process.
/// The definition is in the configuration store (LG5), so the components of the next process
/// have the same IDs.
struct Shop {
    scripts: Scripts,
    disk: Script,
    store: Arc<ScriptedStateStore>,
    configuration: Arc<MemoryConfigStore>,
    text: String,
}

impl Shop {
    fn new(big_orders: &str) -> Self {
        let (disk, store) = scripted_disk();
        Self {
            scripts: Scripts::new(),
            disk,
            store,
            configuration: Arc::default(),
            text: components(big_orders) + DISK + &logged(0),
        }
    }

    /// `big-orders` keeps the count of the orders in its state, and sends it.
    fn that_counts() -> Self {
        let shop = Self::new(KIND);
        shop.scripts.script("big-orders").keep(Keep::Count);
        shop
    }

    async fn starts(&self) -> DrasiLib {
        self.starts_as(builder(&self.scripts, self.store.clone(), &self.text))
            .await
    }

    async fn starts_as(&self, builder: DrasiLibBuilder) -> DrasiLib {
        let core = self.builds(builder).await;
        in_time(core.start()).await.unwrap();
        core
    }

    /// As [`Self::starts_as`], when the creation of a component fails.
    async fn starts_in_part(&self, builder: DrasiLibBuilder) -> DrasiLib {
        let core = self.builds(builder).await;
        let started = in_time(core.start()).await;
        assert!(
            matches!(started, Err(crate::DrasiError::PartialStart { .. })),
            "{started:?}"
        );
        core
    }

    async fn builds(&self, builder: DrasiLibBuilder) -> DrasiLib {
        let builder = builder.with_configuration_store(self.configuration.clone());
        in_time(builder.build()).await.unwrap()
    }

    /// The process ends, as a crash ends it: nothing of it reaches the store any more.
    async fn crashes(&self, core: DrasiLib) {
        self.disk.restart();
        // It says that its store is gone, or had nothing more to write.
        let _ = in_time(core.shutdown()).await;
    }

    async fn log(&self) -> Arc<dyn GraphLog> {
        log_of(&*self.store, &self.scripts).await.unwrap()
    }

    /// `orders` sends an order, and `email` has got `records` records then.
    async fn sends(&self, name: &str, records: usize) {
        push(&self.scripts, name).await;
        let email = self.scripts.script("email");
        email.wait_records(records).await.unwrap();
        assert_eq!(email.records().len(), records);
    }

    /// The counts that `email` got.
    fn counts(&self) -> Vec<i64> {
        let changes = self.scripts.script("email").received().into_iter();
        changes
            .map(|change| change.whole_number("count").unwrap())
            .collect()
    }

    /// The epoch of the records that this component got. Their numbers go on from 1, and none
    /// came twice.
    fn epoch_of(&self, name: &str) -> u64 {
        let records = self.scripts.script(name).records();
        let places = records.iter().map(|record| record.id().position());
        let places: Vec<_> = places.map(|it| (it.epoch(), it.number())).collect();
        let epoch = places[0].0;
        let expected: Vec<_> = (1..=places.len() as u64).map(|it| (epoch, it)).collect();
        assert_eq!(places, expected, "{name}");
        epoch
    }
}

/// The ID of each component, by its place in [`NAMES`].
fn ids(core: &DrasiLib) -> [ComponentId; 3] {
    NAMES.map(|name| handle(core, name).id().clone())
}

/// The first bytes of the rows of the flow that belong to a component.
const COMPONENT: u8 = 1;
const BUFFER: u8 = 3;
const RECORD: u8 = 4;
const READING: u8 = 5;

type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// The rows of the flow of this kind that the log has of the component.
async fn of_the_flow(log: &dyn GraphLog, kind: u8, id: &ComponentId) -> Rows {
    let prefix = [&[kind][..], id.as_uuid().as_bytes()].concat();
    let rows = log.scan(&LogPart::Flow, &prefix, None, 100).await;
    rows.unwrap()
}

#[tokio::test]
async fn lg4_a_start_with_data_goes_on() {
    for crashes in [false, true] {
        let shop = Shop::that_counts();
        let core = shop.starts().await;
        let before = ids(&core);
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        let epochs = ["big-orders", "email"].map(|name| shop.epoch_of(name));
        match crashes {
            true => shop.crashes(core).await,
            false => shut_down(core).await,
        }

        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(core.needs_fixing().await.unwrap(), []);
        assert_eq!(ids(&core), before);
        shop.sends("second", 2).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.counts(), [1, 2]);
        let now = ["big-orders", "email"].map(|name| shop.epoch_of(name));
        assert_eq!(now, epochs);
        for name in NAMES {
            assert_eq!(shop.scripts.script(name).objects().len(), 2, "{name}");
        }
        shut_down(core).await;
    }
}

/// The log has the data of `big-orders` before anything runs in the next process, so a preview says
/// there too that the data goes with `orders`.
#[tokio::test]
async fn b6_lg4_a_preview_knows_the_data_that_an_earlier_process_left() {
    let shop = Shop::that_counts();
    shop.counts_the_first().await;
    let core = shop.builds(builder(&shop.scripts, shop.store.clone(), &shop.text));
    let core = core.await;
    all_are(&core, LifecycleState::Stopped).await;
    let orders = "orders: { kind: test.source/scripted }";
    let preview = core.preview(yaml(&shop.text.replace(orders, "")));
    let preview = in_time(preview.into_future()).await.unwrap();
    let loses = preview.loses.iter().map(|it| (&*it.component, it.loss));
    let all = ["big-orders", "email", "orders"].map(|name| (name, Loss::Data));
    assert_eq!(loses.collect::<Vec<_>>(), all);
    shut_down(core).await;
}

/// `big-orders` starts from the present state of `orders`, and the process ends at the write
/// that says so, or after it.
#[tokio::test]
async fn lg4_a_load_that_was_cut_begins_again() {
    let mut epochs = Vec::new();
    for is_cut in [false, true] {
        let mut shop = Shop::that_counts();
        shop.text = shop.text.replacen(", bootstrap: none", "", 1);
        let orders = shop.scripts.script("orders");
        orders.present_state([order("old"), order("older")]);
        let starts = || {
            // The epochs begin at the time of this clock (C9).
            let begin = GraphTime::from_millis(1_000);
            let builder = builder(&shop.scripts, shop.store.clone(), &shop.text);
            shop.starts_as(builder.with_graph_clock(Arc::new(move || begin)))
        };
        let gate = orders.hold(Hook::DataEnd);
        let core = starts().await;
        let [_, id, _] = ids(&core);
        gate.entered().await.unwrap();
        all_are(&core, LifecycleState::Running).await;
        line_is(&core, 1, |line| line.not_stored == 0).await;
        if is_cut {
            shop.disk.crash_at_write(1);
        }
        gate.release();
        let ended = in_time(core.idle()).await;
        assert_eq!((ended.is_err(), shop.disk.crashed()), (is_cut, is_cut));
        shop.crashes(core).await;
        // One row says with which settings its data is made, and nothing else is there.
        assert_eq!(rows(&*shop.log().await, &id).await == 1, is_cut);

        let core = starts().await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        let loads = 1 + usize::from(is_cut);
        assert_eq!(orders.count(Hook::PresentState), loads);
        shop.sends("new", 1).await;
        // The two of the load are counted once.
        assert_eq!(shop.counts(), [3]);
        epochs.push(["big-orders", "email"].map(|name| {
            let records = shop.scripts.script(name).records();
            records.last().unwrap().id().position().epoch()
        }));
        shut_down(core).await;
    }
    assert_eq!(epochs[0], epochs[1]);
}

const COUNTED: &str = "kind: test.continuous-model/counted";

/// The switch is set while the store does not say that it has it. So a crash can take it from the
/// log, and the configuration store has it all the same.
#[tokio::test]
async fn lg5_a_switch_that_is_off_stays_off() {
    for (crashes, steps_behind) in [(false, 0), (true, 0), (true, 2)] {
        let mut shop = Shop::that_counts();
        shop.text = components(KIND) + DISK + &logged(steps_behind);
        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        if crashes {
            let _never_opens = shop.disk.hold_stored();
            in_time(core.set_flow("big-orders", Flow::Off))
                .await
                .unwrap();
            shop.crashes(core).await;
        } else {
            in_time(core.set_flow("big-orders", Flow::Off))
                .await
                .unwrap();
            shut_down(core).await;
        }

        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(flow_of(&core, "big-orders").await, Flow::Off);
        push(&shop.scripts, "second").await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.counts(), [1]);
        in_time(core.set_flow("big-orders", Flow::On))
            .await
            .unwrap();
        shop.sends("third", 3).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.counts(), [1, 2, 3], "{crashes}, {steps_behind}");
        shop.epoch_of("email");
        shut_down(core).await;
    }
}

/// The store has no room for the command of `email`. A host reads it at once, and a drain that has
/// still to begin is no switch that is off. The flow has it when the store has gone on.
#[tokio::test]
async fn l2_set_flow_returns_while_the_store_is_behind() {
    for flow in [Flow::Off, Flow::Drain] {
        let shop = Shop::that_counts();
        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        let gate = shop.disk.hold_stored();
        let out = shop.scripts.script("orders").outputs().await.unwrap();
        let pushes = async { out.push("out", order("first")).await };
        let sets = async {
            gate.entered().await.unwrap();
            line_is(&core, 1, |line| line.not_stored == 1).await;
            core.set_flow("email", flow).await.unwrap();
            assert_eq!(flow_of(&core, "email").await, flow);
            // The flow has still to follow (LG1, P12).
            while core.status().await.unwrap().change != ChangeStatus::Changing {
                tokio::task::yield_now().await;
            }
            assert_eq!(line(&core).unwrap().not_stored, 1);
            gate.release();
        };
        in_time(async { tokio::join!(pushes, sets).0 })
            .await
            .unwrap();
        in_time(core.idle()).await.unwrap();
        in_time(async {
            while flow_of(&core, "email").await != Flow::Off {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let sender = core.component("big-orders").await.unwrap();
        assert_eq!(sender.readers[0].activity, Activity::Stopped);
        let before = shop.counts();
        push(&shop.scripts, "second").await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.counts(), before);
        in_time(core.set_flow("email", Flow::On)).await.unwrap();
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.counts(), [1, 2], "{flow:?}");
        shut_down(core).await;
    }
}

/// The runner is not there yet, because the store of the log is absent.
#[tokio::test]
async fn lg5_a_switch_that_is_set_before_the_log_is_open_counts() {
    let (_, store) = scripted_disk();
    let scripts = Scripts::new();
    let core = started(&scripts, store, &(components(KIND) + &logged(0))).await;
    all_are(&core, LifecycleState::Pending).await;
    in_time(core.set_flow("big-orders", Flow::Off))
        .await
        .unwrap();
    assert_eq!(flow_of(&core, "big-orders").await, Flow::Off);
    assert!(line(&core).is_none());

    applied(&core, &format!("version: 1\n{DISK}")).await;
    all_are(&core, LifecycleState::Running).await;
    push(&scripts, "first").await;
    in_time(core.idle()).await.unwrap();
    assert_eq!(scripts.script("email").records().len(), 0);
    in_time(core.set_flow("big-orders", Flow::On))
        .await
        .unwrap();
    order_reaches_email(&scripts, "second").await;
    shut_down(core).await;
}

/// `big-orders` came back and could not be built, so the runner takes no command for it. Its next
/// object is a write, and with that the line is full: the switch waits for the store, and the
/// component does not run before it has it.
#[tokio::test]
async fn g3_lg5_the_next_object_has_the_switch_that_was_set_without_one() {
    let shop = Shop::new(KIND);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    core.save_snapshot("before-sale").await.unwrap();
    let big_orders = shop.scripts.script("big-orders");
    let removal = core.apply(Request::removal("big-orders")).await.unwrap();
    in_time(core.settled(removal.revision)).await.unwrap();
    big_orders.fail_next(Hook::Initialize, Error::permanent("no"));
    let back = core.apply_snapshot("before-sale").await.unwrap();
    in_time(core.settled(back.revision)).await.unwrap();
    wait_state(&core, "big-orders", LifecycleState::CreationFailed).await;
    in_time(core.set_flow("big-orders", Flow::Off))
        .await
        .unwrap();
    in_time(core.retry_component("big-orders")).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    push(&shop.scripts, "first").await;
    in_time(core.idle()).await.unwrap();
    assert_eq!(big_orders.records().len(), 0);
    in_time(core.set_flow("big-orders", Flow::On))
        .await
        .unwrap();
    in_time(core.idle()).await.unwrap();
    order_reaches_email(&shop.scripts, "second").await;
    shut_down(core).await;
}

/// What the log has of a component: its own rows, its places at its inputs, and the count of its
/// index.
type Kept = (Rows, Rows, isize);

impl Shop {
    /// A builder without a component type.
    fn without_types(&self) -> DrasiLibBuilder {
        let mut builder = DrasiLib::builder()
            .with_id(self.scripts.instance().as_str())
            .with_state_store("disk", self.store.clone())
            .with_definition_yaml(&self.text);
        builder.has_the_ids_in_memory = true;
        builder
    }

    /// A process in which the plugin of `big-orders` is not installed.
    async fn starts_without_the_plugin(&self) -> DrasiLib {
        let builder = self.without_types();
        let builder = builder
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedReaction>();
        self.starts_as(builder).await
    }

    /// A process that counts one order. Returns the IDs.
    async fn counts_the_first(&self) -> [ComponentId; 3] {
        let core = self.starts().await;
        all_are(&core, LifecycleState::Running).await;
        let ids = ids(&core);
        self.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        shut_down(core).await;
        ids
    }

    async fn kept(&self, id: &ComponentId) -> Kept {
        let log = self.log().await;
        let reading = of_the_flow(&*log, READING, id).await;
        let count = indexed(&*log, id).await;
        (all_rows(&*log, id).await, reading, count)
    }

    /// The process ends, and the next one has every type. `email` gets the orders that `orders`
    /// sent meanwhile and one more, each once: `records` in all.
    async fn goes_on_with_all(&self, core: DrasiLib, records: usize) {
        shut_down(core).await;
        let core = self.starts().await;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(core.needs_fixing().await.unwrap(), []);
        self.sends("last", records).await;
        in_time(core.idle()).await.unwrap();
        self.epoch_of("email");
        let [_, id, _] = ids(&core);
        shut_down(core).await;
        assert_eq!(self.kept(&id).await.2, records as isize);
    }
}

/// `orders` and `email` run, and the one cause is that the plugin of `big-orders` is missing.
async fn only_the_plugin_is_missing(core: &DrasiLib) {
    for name in ["orders", "email"] {
        wait_state(core, name, LifecycleState::Running).await;
    }
    wait_state(core, "big-orders", LifecycleState::Pending).await;
    let causes = core.needs_fixing().await.unwrap();
    let [Cause {
        component,
        problem: Problem::PluginMissing { kind },
        ..
    }] = &causes[..]
    else {
        panic!("{causes:?}");
    };
    assert_eq!(component, "big-orders");
    assert!(COUNTED.contains(kind.as_str()), "{kind}");
}

/// The one cause of this component, as a host reads it.
async fn cause_of(core: &DrasiLib, name: &str) -> String {
    let causes = core.needs_fixing().await.unwrap();
    let its: Vec<_> = causes.iter().filter(|it| it.component == name).collect();
    let [cause] = its[..] else {
        panic!("{name}: {causes:?}");
    };
    format!("{:?}", cause.problem)
}

#[tokio::test]
async fn lg2_a_component_without_a_plan_keeps_its_data() {
    let shop = Shop::new(COUNTED);
    let [_, id, _] = shop.counts_the_first().await;
    let epoch = shop.epoch_of("email");
    let has = shop.kept(&id).await;

    let core = shop.starts_without_the_plugin().await;
    only_the_plugin_is_missing(&core).await;
    push(&shop.scripts, "second").await;
    in_time(core.idle()).await.unwrap();
    only_the_plugin_is_missing(&core).await;
    assert_eq!(shop.scripts.script("email").records().len(), 1);
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await, has);

    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    let email = shop.scripts.script("email");
    email.wait_records(2).await.unwrap();
    in_time(core.idle()).await.unwrap();
    assert_eq!(email.received().last().unwrap().id(), "second");
    assert_eq!(shop.epoch_of("email"), epoch);
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await.2, 2);
}

#[tokio::test]
async fn p4_a_reader_goes_on_beside_a_sender_without_a_plan() {
    let shop = Shop::new(COUNTED);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("first", 1).await;
    let epoch = shop.epoch_of("email");
    in_time(core.stop_component("email")).await.unwrap();
    push(&shop.scripts, "second").await;
    in_time(core.idle()).await.unwrap();
    let email = shop.scripts.script("email");
    assert_eq!(email.records().len(), 1);
    shut_down(core).await;

    let core = shop.starts_without_the_plugin().await;
    wait_state(&core, "orders", LifecycleState::Running).await;
    only_the_plugin_is_missing(&core).await;
    email.wait_records(2).await.unwrap();
    in_time(core.idle()).await.unwrap();
    assert_eq!(email.received().last().unwrap().id(), "second");
    assert_eq!(shop.epoch_of("email"), epoch);
    shut_down(core).await;
}

#[tokio::test]
async fn p10_a_component_without_a_plan_is_kept_over_two_processes() {
    let shop = Shop::new(COUNTED);
    let [_, id, _] = shop.counts_the_first().await;
    let (epoch, has) = (shop.epoch_of("email"), shop.kept(&id).await);
    for _ in 0..2 {
        let core = shop.starts_without_the_plugin().await;
        only_the_plugin_is_missing(&core).await;
        in_time(core.idle()).await.unwrap();
        shut_down(core).await;
        assert_eq!(shop.kept(&id).await, has);
    }
    let core = shop.starts_without_the_plugin().await;
    shop.goes_on_with_all(core, 2).await;
    assert_eq!(shop.epoch_of("email"), epoch);
}

#[tokio::test]
async fn lg3_a_component_without_a_plan_that_is_removed_is_erased() {
    let shop = Shop::new(COUNTED);
    let [orders, id, _] = shop.counts_the_first().await;
    let log = shop.log().await;
    let of_orders = of_the_flow(&*log, COMPONENT, &orders).await;
    assert!(rows(&*log, &id).await > 0 && !of_orders.is_empty());
    drop(log);

    let core = shop.starts_without_the_plugin().await;
    only_the_plugin_is_missing(&core).await;
    let removed = core.remove_component("big-orders").await.unwrap();
    in_time(core.settled(removed.revision)).await.unwrap();
    in_time(core.idle()).await.unwrap();
    wait_state(&core, "orders", LifecycleState::Running).await;
    shut_down(core).await;
    let log = shop.log().await;
    assert_eq!((rows(&*log, &id).await, indexed(&*log, &id).await), (0, 0));
    assert!(!of_the_flow(&*log, COMPONENT, &orders).await.is_empty());
    drop(log);

    // `email` had its place at it. The next process has neither.
    let core = shop.starts_without_the_plugin().await;
    wait_state(&core, "orders", LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    let log = shop.log().await;
    for kind in [COMPONENT, BUFFER, RECORD, READING] {
        assert_eq!(of_the_flow(&*log, kind, &id).await, [], "{kind}");
    }
    assert!(!of_the_flow(&*log, COMPONENT, &orders).await.is_empty());
}

#[tokio::test]
async fn lg5_a_component_that_the_log_lacks_comes_with_its_plan() {
    let shop = Shop::new(COUNTED);
    // The definition is accepted while the plugin is there. That log is lost.
    let (_, other) = scripted_disk();
    let core = shop.builds(builder(&shop.scripts, other, &shop.text)).await;
    shut_down(core).await;
    assert_eq!(shop.log().await.stored_through(), 0);
    let core = shop.starts_without_the_plugin().await;
    only_the_plugin_is_missing(&core).await;
    let [_, id, _] = ids(&core);
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    let log = shop.log().await;
    assert!(log.stored_through() > 0);
    assert_eq!(rows(&*log, &id).await, 0);
    drop(log);

    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    shop.sends("first", 1).await;
    shut_down(core).await;
}

#[tokio::test]
async fn u57_a_change_is_applied_while_a_component_has_no_plan() {
    let shop = Shop::new(COUNTED);
    let [_, id, _] = shop.counts_the_first().await;
    let has = shop.kept(&id).await;
    let core = shop.starts_without_the_plugin().await;
    only_the_plugin_is_missing(&core).await;
    let audit = "version: 1
reactions: { audit: { kind: test.reaction/scripted, inputs: [orders], bootstrap: none } }";
    let change = core
        .apply(Request::merge(yaml(audit)))
        .all_or_nothing(LIMIT);
    let change = change.await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    wait_state(&core, "audit", LifecycleState::Running).await;
    only_the_plugin_is_missing(&core).await;
    order_reaches(&shop.scripts, "second", "audit").await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await, has);
}

#[tokio::test]
async fn lg2_a_graph_without_any_plan_erases_nothing() {
    let shop = Shop::new(COUNTED);
    let ids = shop.counts_the_first().await;
    let epoch = shop.epoch_of("email");
    let mut has = Vec::new();
    for id in &ids {
        has.push(shop.kept(id).await);
    }

    let core = shop.starts_as(shop.without_types()).await;
    all_are(&core, LifecycleState::Pending).await;
    let causes = core.needs_fixing().await.unwrap();
    let missing = causes.iter().map(|cause| match &cause.problem {
        Problem::PluginMissing { .. } => cause.component.as_str(),
        other => panic!("{other:?}"),
    });
    let mut missing: Vec<_> = missing.collect();
    missing.sort_unstable();
    assert_eq!(missing, ["big-orders", "email", "orders"]);
    assert!(line(&core).is_some());
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    for (id, has) in ids.iter().zip(&has) {
        assert_eq!(shop.kept(id).await, *has);
    }

    let core = shop.starts_as(shop.without_types()).await;
    shop.goes_on_with_all(core, 2).await;
    assert_eq!(shop.epoch_of("email"), epoch);
}

/// The plugin of `email` has no such IN port any more.
#[tokio::test]
async fn lg2_a_reader_whose_connection_is_refused_keeps_its_data() {
    let shop = Shop::new(COUNTED);
    let [_, id, email] = shop.counts_the_first().await;
    let epoch = shop.epoch_of("email");
    let has = [shop.kept(&id).await, shop.kept(&email).await];
    assert!(!has[1].1.is_empty());

    let builder = shop.without_types();
    let builder = builder
        .with_component::<ScriptedSource>()
        .with_component::<Counted>()
        .with_component::<OtherReader>();
    let core = shop.starts_in_part(builder).await;
    for name in ["orders", "big-orders"] {
        wait_state(&core, name, LifecycleState::Running).await;
    }
    wait_state(&core, "email", LifecycleState::CreationFailed).await;
    let cause = cause_of(&core, "email").await;
    assert!(
        cause.contains("its input `in` from `big-orders`"),
        "{cause}"
    );
    assert_eq!(core.needs_fixing().await.unwrap().len(), 1);
    in_time(core.idle()).await.unwrap();
    let log_has = {
        shut_down(core).await;
        [shop.kept(&id).await, shop.kept(&email).await]
    };
    assert_eq!(log_has, has);

    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("second", 2).await;
    assert_eq!(shop.epoch_of("email"), epoch);
    shut_down(core).await;
}

/// The plugin of `big-orders` has no such OUT port any more. With its other ports it would begin
/// again, so it waits too, and nothing is erased.
#[tokio::test]
async fn lg2_a_sender_that_lost_the_port_of_a_reader_keeps_its_data() {
    let shop = Shop::new(COUNTED);
    let [_, id, email] = shop.counts_the_first().await;
    let epoch = shop.epoch_of("email");
    let has = [shop.kept(&id).await, shop.kept(&email).await];

    let builder = shop.without_types();
    let builder = builder
        .with_component::<ScriptedSource>()
        .with_component::<OtherPort>()
        .with_component::<ScriptedReaction>();
    let core = shop.starts_in_part(builder).await;
    wait_state(&core, "orders", LifecycleState::Running).await;
    for name in ["big-orders", "email"] {
        wait_state(&core, name, LifecycleState::CreationFailed).await;
    }
    let cause = cause_of(&core, "email").await;
    assert!(
        cause.contains("its input `in` from `big-orders`"),
        "{cause}"
    );
    let cause = cause_of(&core, "big-orders").await;
    let own = "its kind has no OUT port `out` now, and its data has that port";
    assert!(cause.contains(own), "{cause}");
    assert!(cause.contains("a new definition"), "{cause}");
    push(&shop.scripts, "second").await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!([shop.kept(&id).await, shop.kept(&email).await], has);

    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.scripts.script("email").wait_records(2).await.unwrap();
    in_time(core.idle()).await.unwrap();
    assert_eq!(shop.epoch_of("email"), epoch);
    shut_down(core).await;
}

#[tokio::test]
async fn lg2_a_reader_of_a_provider_without_a_plan_keeps_its_data() {
    let mut shop = Shop::new(COUNTED);
    let history = "bootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }\n";
    let from_history = "inputs: [orders], bootstrap: { provider: history }";
    let text = shop
        .text
        .replacen("inputs: [orders], bootstrap: none", from_history, 1);
    shop.text = text + history;
    let provider = shop.scripts.script("history");
    provider.provide([order("old")]);
    let with_all = || {
        let builder = builder(&shop.scripts, shop.store.clone(), &shop.text);
        shop.starts_as(builder.with_component::<ScriptedBootstrapProvider>())
    };
    let core = with_all().await;
    all_are(&core, LifecycleState::Running).await;
    let [_, id, _] = ids(&core);
    in_time(core.idle()).await.unwrap();
    let loaded = shop.scripts.script("email").records().len();
    shop.sends("first", loaded + 1).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    let has = shop.kept(&id).await;
    let loads = provider.count(Hook::Provide);
    assert_eq!((has.2, loads), (2, 1));

    let builder = builder(&shop.scripts, shop.store.clone(), &shop.text);
    let core = shop.starts_in_part(builder).await;
    for name in ["orders", "email"] {
        wait_state(&core, name, LifecycleState::Running).await;
    }
    wait_state(&core, "big-orders", LifecycleState::CreationFailed).await;
    let cause = cause_of(&core, "big-orders").await;
    assert!(
        cause.contains("its bootstrap provider `history`"),
        "{cause}"
    );
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await, has);

    let core = with_all().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("second", loaded + 2).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await.2, 3);
    assert_eq!(provider.count(Hook::Provide), loads);
}

#[tokio::test]
async fn lg2_a_place_holder_stays_one_until_the_next_process() {
    let mut shop = Shop::new(&format!("{COUNTED}, config: {{ size: 0 }}"));
    let [_, id, _] = shop.counts_the_first().await;
    let epoch = shop.epoch_of("email");
    let has = shop.kept(&id).await;
    let builder = shop.without_types();
    let builder = builder
        .with_component::<ScriptedSource>()
        .with_component::<Picky>()
        .with_component::<ScriptedReaction>();
    let core = shop.starts_in_part(builder).await;
    wait_state(&core, "big-orders", LifecycleState::CreationFailed).await;
    let cause = cause_of(&core, "big-orders").await;
    assert!(cause.contains("the size 0 is too small"), "{cause}");

    let repaired = components(&format!("{COUNTED}, config: {{ size: 1 }}"));
    shop.text = repaired + DISK + &logged(0);
    applied(&core, &shop.text).await;
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    for name in ["orders", "email"] {
        wait_state(&core, name, LifecycleState::Running).await;
    }
    let causes = core.needs_fixing().await.unwrap();
    let [(component, reason)] = &needs_of_the_graph(&causes)[..] else {
        panic!("{causes:?}");
    };
    assert_eq!(component, "big-orders");
    assert!(reason.contains("keeps its data"), "{reason}");
    assert!(
        reason.contains("at the next start of the process"),
        "{reason}"
    );
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await, has);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("second", 2).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await.2, 2);
    assert_eq!(shop.epoch_of("email"), epoch);
}

/// The reader of `big-orders` goes, then its sender.
#[tokio::test]
async fn lg2_a_place_holder_keeps_its_data_when_its_neighbours_go() {
    let shop = Shop::new(COUNTED);
    let [_, id, _] = shop.counts_the_first().await;
    let has = shop.kept(&id).await;
    let core = shop.starts_without_the_plugin().await;
    only_the_plugin_is_missing(&core).await;
    for name in ["email", "orders"] {
        let removed = core.remove_component(name).await.unwrap();
        in_time(core.settled(removed.revision)).await.unwrap();
        in_time(core.idle()).await.unwrap();
        wait_state(&core, "big-orders", LifecycleState::Pending).await;
    }
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await, has);
}

/// `big-orders` has no plan, and its bootstrap provider leaves and comes back.
#[tokio::test]
async fn lg2_a_place_holder_keeps_its_data_when_its_provider_goes() {
    let mut shop = Shop::new(COUNTED);
    let provider = "history: { kind: test.bootstrap-provider/scripted }";
    let from_history = "inputs: [orders], bootstrap: { provider: history }";
    let text = shop
        .text
        .replacen("inputs: [orders], bootstrap: none", from_history, 1);
    shop.text = format!("{text}bootstrapProviders: {{ {provider} }}\n");
    let core = builder(&shop.scripts, shop.store.clone(), &shop.text);
    let core = shop.starts_as(core.with_component::<ScriptedBootstrapProvider>());
    let core = core.await;
    all_are(&core, LifecycleState::Running).await;
    let [_, id, _] = ids(&core);
    shop.sends("first", 1).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    let has = shop.kept(&id).await;

    let builder = shop.without_types();
    let builder = builder
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedReaction>()
        .with_component::<ScriptedBootstrapProvider>();
    let core = shop.starts_as(builder).await;
    only_the_plugin_is_missing(&core).await;
    let history = handle(&core, "history").id().clone();
    let is_in_the_flow = |id: &ComponentId| {
        let graph = core.graph_control().unwrap();
        graph.registry_snapshot().flow.flow_of(id).is_some()
    };
    assert!(is_in_the_flow(&history));
    let removed = core.remove_component("history").await.unwrap();
    in_time(core.settled(removed.revision)).await.unwrap();
    assert!(!is_in_the_flow(&history));
    assert!(is_in_the_flow(&id));
    applied(
        &core,
        &format!("version: 1\nbootstrapProviders: {{ {provider} }}"),
    )
    .await;
    wait_state(&core, "history", LifecycleState::Running).await;
    wait_state(&core, "big-orders", LifecycleState::Pending).await;
    shut_down(core).await;
    assert_eq!(shop.kept(&id).await, has);
}

/// A graph in memory: `big-orders` has settings that its plugin refuses. `email` waits for its
/// data, and gets it when the settings are repaired.
#[tokio::test]
async fn p4_a_sender_whose_ports_cannot_be_read_fails_no_reader() {
    let sized = |size: u8| components(&format!("{COUNTED}, config: {{ size: {size} }}"));
    let mut shop = Shop::new(COUNTED);
    shop.text = sized(0);
    shut_down(shop.starts().await).await;
    let builder = shop.without_types();
    let builder = builder
        .with_component::<ScriptedSource>()
        .with_component::<Picky>()
        .with_component::<ScriptedReaction>();
    let core = shop.starts_in_part(builder).await;
    wait_state(&core, "big-orders", LifecycleState::CreationFailed).await;
    wait_state(&core, "email", LifecycleState::Running).await;
    let cause = cause_of(&core, "big-orders").await;
    assert!(cause.contains("the size 0 is too small"), "{cause}");
    assert_eq!(core.needs_fixing().await.unwrap().len(), 1);

    applied(&core, &sized(1)).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    in_time(core.idle()).await.unwrap();
    order_reaches_email(&shop.scripts, "first").await;
    shut_down(core).await;
}

/// The rows of the component alone.
async fn all_rows(log: &dyn GraphLog, id: &ComponentId) -> Rows {
    let part = LogPart::Component(id.clone());
    log.scan(&part, &[], None, 100).await.unwrap()
}

/// The count of the orders in the index of [`Counted`].
async fn indexed(log: &dyn GraphLog, id: &ComponentId) -> isize {
    let results = log.indexes(id).await.unwrap().result_index;
    results.get_value_count(0, OrderedFloat(1.0)).await.unwrap()
}

#[tokio::test]
async fn lg2_an_object_after_a_failure_goes_on() {
    let shop = Shop::that_counts();
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("first", 1).await;
    let big_orders = shop.scripts.script("big-orders");
    big_orders.panic_next(Hook::Step);
    push(&shop.scripts, "second").await;
    wait_state(&core, "big-orders", LifecycleState::Failed).await;
    push(&shop.scripts, "third").await;
    in_time(core.start_component("big-orders")).await.unwrap();
    wait_state(&core, "big-orders", LifecycleState::Running).await;
    let email = shop.scripts.script("email");
    email.wait_records(3).await.unwrap();
    assert_eq!(big_orders.objects().len(), 2);
    assert_eq!(email.objects().len(), 1);
    assert_eq!(shop.counts(), [1, 2, 3]);
    let ids: Vec<_> = big_orders
        .received()
        .iter()
        .map(|it| it.id().to_owned())
        .collect();
    assert_eq!(ids, ["first", "second", "third"]);
    for name in ["big-orders", "email"] {
        shop.epoch_of(name);
    }
    shut_down(core).await;
}

/// G6: only a change that loses the data makes a new object begin again, and a new process does
/// not bring that data back.
#[tokio::test]
async fn g6_a_change_that_loses_the_data_begins_again_in_a_logged_graph() {
    for (setting, counts) in [("setting", [1, 1, 2]), ("keptSetting", [1, 2, 3])] {
        let shop = Shop::that_counts();
        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        let entry = format!("{KIND}, config: {{ {setting}: 2 }}");
        let change = components(&entry) + DISK + &logged(0);
        applied(&core, &change).await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(shop.scripts.script("big-orders").objects().len(), 2);
        shop.sends("second", 2).await;
        in_time(core.idle()).await.unwrap();
        shut_down(core).await;

        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        shop.sends("third", 3).await;
        assert_eq!(shop.counts(), counts, "{setting}");
        shut_down(core).await;
    }
}

/// LG2: `big-orders` has no object while `vault` is away. The next one goes on. When it does not
/// come, and a change loses the data (G6), the one after it begins again.
#[tokio::test]
async fn lg2_an_object_after_a_resource_came_back_goes_on() {
    let vault = "secretStores: { vault: { kind: drasi.secret-store/application } }\n";
    let with = |config: &str| {
        let entry = format!("{KIND}, config: {{ password: '${{secret:vault/key}}'{config} }}");
        components(&entry) + DISK + &logged(0)
    };
    for (loses_data, counts) in [(false, [1, 2]), (true, [1, 1])] {
        let mut shop = Shop::that_counts();
        shop.text = with("") + vault;
        let builder = builder(&shop.scripts, shop.store.clone(), &shop.text);
        let core = shop.starts_as(builder.with_plugins(&Host)).await;
        all_are(&core, LifecycleState::Running).await;
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();

        let change = core.apply(Request::replace(yaml(&with("")))).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        wait_state(&core, "big-orders", LifecycleState::Pending).await;
        let big_orders = shop.scripts.script("big-orders");
        assert_eq!(big_orders.objects().len(), 1);
        if loses_data {
            big_orders.fail_next(Hook::Initialize, Error::permanent("no room"));
        }
        applied(&core, &format!("version: 1\n{vault}")).await;
        if loses_data {
            wait_state(&core, "big-orders", LifecycleState::CreationFailed).await;
            applied(&core, &with(", setting: 2")).await;
        }
        all_are(&core, LifecycleState::Running).await;
        shop.sends("second", 2).await;
        assert_eq!(shop.counts(), counts);
        shut_down(core).await;
    }
}

/// G6: the data is lost also when the change comes before the first object of the process.
#[tokio::test]
async fn g6_a_change_before_the_first_object_loses_the_data() {
    let shop = Shop::that_counts();
    let core = shop.starts().await;
    shop.sends("first", 1).await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    let big_orders = shop.scripts.script("big-orders");
    big_orders.fail_next(Hook::Initialize, Error::permanent("no room"));
    let builder = builder(&shop.scripts, shop.store.clone(), &shop.text);
    let builder = builder.with_configuration_store(shop.configuration.clone());
    let core = in_time(builder.build()).await.unwrap();
    let _ = in_time(core.start()).await;
    wait_state(&core, "big-orders", LifecycleState::CreationFailed).await;
    let entry = format!("{KIND}, config: {{ setting: 2 }}");
    applied(&core, &(components(&entry) + DISK + &logged(0))).await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("second", 2).await;
    assert_eq!(shop.counts(), [1, 1]);
    shut_down(core).await;
}

/// The definition of each process names the IDs of its components, so one of them can lack
/// `email`.
#[tokio::test]
async fn lg3_what_the_definition_lacks_is_erased_at_the_start() {
    let ids = [1, 2, 3].map(crate::test_fixtures::component_id);
    let [orders, big_orders, email] = &ids;
    let with_email = components(KIND) + DISK + &logged(0);
    let with_email = NAMES.iter().zip(&ids).fold(with_email, |text, (name, id)| {
        text.replacen(
            &format!("{name}: {{ "),
            &format!("{name}: {{ id: {id}, "),
            1,
        )
    });
    let reactions = with_email
        .lines()
        .filter(|it| !it.starts_with("reactions:"));
    let without_email: Vec<_> = reactions.collect();
    let without_email = without_email.join("\n");
    let (disk, store) = scripted_disk();
    let scripts = Scripts::new();
    scripts.script("big-orders").keep(Keep::Count);
    scripts.script("email").keep(Keep::Count);
    let opens = async |text: &str| {
        let builder = builder(&scripts, store.clone(), text).with_external_ids();
        in_time(builder.build()).await.unwrap()
    };
    let core = opens(&with_email).await;
    in_time(core.start()).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    order_reaches(&scripts, "first", "big-orders").await;
    in_time(core.idle()).await.unwrap();
    // An order that `email` has not processed is in the buffer for it.
    in_time(core.stop_component("email")).await.unwrap();
    order_reaches(&scripts, "second", "big-orders").await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;
    let log = log_of(&*store, &scripts).await.unwrap();
    let writes = log.stored_through();
    let had = kept_of_the_two(&*log, [orders, big_orders]).await;
    assert!(!of_the_flow(&*log, RECORD, big_orders).await.is_empty());
    for kind in [COMPONENT, READING] {
        assert!(!of_the_flow(&*log, kind, email).await.is_empty(), "{kind}");
    }
    drop(log);

    // The process ends at its second write, so the log has the first one and no more.
    disk.crash_at_write(2);
    let core = opens(&without_email).await;
    let _ = in_time(core.start()).await;
    in_time(async {
        while !disk.crashed() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    disk.restart();
    let _ = in_time(core.shutdown()).await;
    let log = log_of(&*store, &scripts).await.unwrap();
    assert_eq!(log.stored_through(), writes + 1);
    assert_eq!(rows(&*log, email).await, 0);
    for kind in [COMPONENT, BUFFER, RECORD, READING] {
        assert_eq!(of_the_flow(&*log, kind, email).await, [], "{kind}");
    }
    // Nobody reads that order any more.
    assert_eq!(of_the_flow(&*log, RECORD, big_orders).await, []);
    assert_eq!(kept_of_the_two(&*log, [orders, big_orders]).await, had);
    drop(log);

    let core = opens(&without_email).await;
    in_time(core.start()).await.unwrap();
    for name in ["orders", "big-orders"] {
        wait_state(&core, name, LifecycleState::Running).await;
    }
    order_reaches(&scripts, "third", "big-orders").await;
    in_time(core.idle()).await.unwrap();
    let records = scripts.script("big-orders").records();
    let places = records.iter().map(|record| record.id().position());
    let numbers: Vec<_> = places.map(|place| place.number()).collect();
    assert_eq!(numbers, [1, 2, 3]);
    shut_down(core).await;
}

/// What each of `orders` and `big-orders` keeps in the log beside its buffer: its own rows, its
/// row in the flow, and the place of `big-orders` at its input.
async fn kept_of_the_two(log: &dyn GraphLog, ids: [&ComponentId; 2]) -> Vec<Rows> {
    let mut kept = Vec::new();
    for id in ids {
        kept.push(all_rows(log, id).await);
        kept.push(of_the_flow(log, COMPONENT, id).await);
    }
    kept.push(of_the_flow(log, READING, ids[1]).await);
    assert!(kept.iter().all(|rows| !rows.is_empty()), "{kept:?}");
    kept
}

/// `orders` sends one order, and this component gets it.
async fn order_reaches(scripts: &Scripts, name: &str, reader: &str) {
    let reader = scripts.script(reader);
    let records = reader.records().len() + 1;
    push(scripts, name).await;
    reader.wait_records(records).await.unwrap();
}

/// How `open_log` of [`OpensBadly`] ends.
#[derive(Clone, Copy)]
enum Opening {
    Never,
    Panics,
}

/// The store `disk`, whose log does not open while `bad` says how.
struct OpensBadly {
    store: Arc<ScriptedStateStore>,
    bad: Mutex<Option<Opening>>,
    /// The openings that somebody waits for.
    open_calls: AtomicUsize,
}

struct Call<'a>(&'a AtomicUsize);

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl StateStore for OpensBadly {
    async fn create_indexes(&self, _: &str, _: &ComponentId) -> Result<IndexBundle, IndexError> {
        Err(IndexError::NotSupported)
    }

    fn durability(&self) -> StorageDurability {
        self.store.durability()
    }

    fn has_archive(&self) -> bool {
        true
    }

    fn graph_log_store(&self) -> Option<&dyn GraphLogStore> {
        Some(self)
    }
}

#[async_trait::async_trait]
impl GraphLogStore for OpensBadly {
    async fn open_log(&self, graph: &str) -> Result<Arc<dyn GraphLog>, GraphLogError> {
        self.open_calls.fetch_add(1, Ordering::SeqCst);
        let _call = Call(&self.open_calls);
        let bad = *self.bad.lock_recover();
        match bad {
            Some(Opening::Never) => std::future::pending().await,
            Some(Opening::Panics) => panic!("the disk is on fire"),
            None => self.store.open_log(graph).await,
        }
    }
}

/// The graph waits for `disk` with this reason while its log does not open, and goes on when it
/// does. No component fails, and no try is left behind.
async fn goes_on_after(bad: Opening, reason: &str) {
    let (disk, store) = scripted_disk();
    let store = Arc::new(OpensBadly {
        store,
        bad: Mutex::new(Some(bad)),
        open_calls: AtomicUsize::default(),
    });
    let scripts = Scripts::new();
    let text =
        components(KIND) + DISK + &logged(0) + "instance: { resourceConstructionTimeoutMs: 300 }\n";
    let core = started(&scripts, store.clone(), &text).await;
    // While it is tried again, the reason is that it is not open yet.
    let waits = async {
        loop {
            assert_eq!(states(&core), [LifecycleState::Pending; 3]);
            let causes = core.needs_fixing().await.unwrap();
            let needs = needs_of_the_graph(&causes);
            assert_eq!(needs.len(), NAMES.len(), "{causes:?}");
            if needs.iter().all(|(_, why)| why.contains(reason)) {
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    in_time(waits).await;
    assert_eq!(store.open_calls.load(Ordering::SeqCst), 0);
    assert_eq!(disk.writes(), 0);

    *store.bad.lock_recover() = None;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    order_reaches_email(&scripts, "first").await;
    for name in NAMES {
        assert_eq!(scripts.script(name).objects().len(), 1, "{name}");
    }
    shut_down(core).await;
}

#[tokio::test]
async fn t2_a_log_that_opens_too_late_is_tried_again() {
    goes_on_after(Opening::Never, "the store did not open it within 300ms").await;
}

#[tokio::test]
async fn t2_a_panic_of_open_log_fails_no_component() {
    goes_on_after(Opening::Panics, "the disk is on fire").await;
}

#[tokio::test]
async fn l4_a_new_process_over_rocksdb_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    let shop = Shop::new("kind: test.continuous-model/counted");
    let mut id = None;
    for (order, records) in [("first", 1), ("second", 2)] {
        let store = on_disk(folder.path(), true);
        let core = shop
            .starts_as(builder(&shop.scripts, store.clone(), &shop.text))
            .await;
        all_are(&core, LifecycleState::Running).await;
        shop.sends(order, records).await;
        in_time(core.idle()).await.unwrap();
        let [_, big_orders, _] = ids(&core);
        shut_down(core).await;
        assert_eq!(*id.get_or_insert(big_orders.clone()), big_orders);
        let log = log_of(&*store, &shop.scripts).await.unwrap();
        assert_eq!(indexed(&*log, &big_orders).await, records as isize);
        drop(log);
        // The next process opens the folder anew.
        drop(Arc::into_inner(store).expect("the graph has released it"));
    }
    shop.epoch_of("email");
}

#[tokio::test]
async fn d2_every_component_is_a_user_of_the_store_of_the_log() {
    let (_, store) = scripted_disk();
    let text = components(KIND) + DISK + &logged(0);
    let core = started(&Scripts::new(), store, &text).await;
    all_are(&core, LifecycleState::Running).await;
    let graph = core.graph().await.unwrap();
    let mut resources = graph.resources.iter();
    let disk = resources.find(|resource| resource.name == "disk").unwrap();
    assert_eq!(disk.used_by, ["big-orders", "email", "orders"]);
    assert_eq!(graph.resources.len(), 1, "{:?}", graph.resources);

    // A merge that does not mention it keeps it.
    let more = "version: 1\nsources: { returns: { kind: test.source/scripted } }";
    applied(&core, more).await;
    wait_state(&core, "returns", LifecycleState::Running).await;
    let graph = core.graph().await.unwrap();
    assert_eq!(graph.resources[0].used_by.len(), 4);
    shut_down(core).await;
}

#[tokio::test]
async fn t4_a_change_of_the_store_of_the_log_is_refused() {
    let (_, store) = scripted_disk();
    let scripts = Scripts::new();
    let text = components(KIND) + DISK + &logged(0);
    let core = builder(&scripts, store, &text).with_plugins(&Host);
    let core = in_time(core.build()).await.unwrap();
    in_time(core.start()).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    let other = yaml(&format!("version: 1\n{OTHER}"));
    let refused = core.apply(Request::merge(other)).await.unwrap_err();
    let refused = format!("{:#}", anyhow::Error::from(refused));
    assert!(
        refused.contains("discards the data that its users keep in it"),
        "{refused}"
    );
    order_reaches_email(&scripts, "first").await;
    shut_down(core).await;
}

#[tokio::test]
async fn t2_a_component_of_a_fresh_logged_graph_is_built_started_and_stopped() {
    let (disk, store) = scripted_disk();
    let scripts = Scripts::new();
    let text = components(KIND) + DISK + &logged(0);
    let never_failed = |core: &DrasiLib| {
        for state in states(core) {
            assert!(
                !matches!(
                    state,
                    LifecycleState::Failed | LifecycleState::CreationFailed
                ),
                "{state:?}"
            );
        }
    };

    // The first write is the one of the beginning, and every call waits for it.
    let gate = disk.hold_stored();
    let core = in_time(builder(&scripts, store, &text).build())
        .await
        .unwrap();
    let held = async {
        line_is(&core, 1, |line| line.not_stored == 1).await;
        assert!(!states(&core).contains(&LifecycleState::Running));
        never_failed(&core);
    };
    waits_at(gate, core.start(), held).await;
    all_are(&core, LifecycleState::Running).await;

    for _ in 0..2 {
        in_time(core.idle()).await.unwrap();
        let gate = disk.hold_stored();
        waits_at(gate, core.stop(), async { never_failed(&core) }).await;
        all_are(&core, LifecycleState::Stopped).await;
        let gate = disk.hold_stored();
        // A component is Running when its `start` has returned, and the flow follows it (P12):
        // the start of the instance ends before that, and the graph is Changing.
        in_time(core.start()).await.unwrap();
        in_time(gate.entered()).await.unwrap();
        never_failed(&core);
        assert_eq!(core.status().await.unwrap().change, ChangeStatus::Changing);
        gate.release();
        in_time(core.idle()).await.unwrap();
        assert_eq!(core.status().await.unwrap().change, ChangeStatus::Settled);
        all_are(&core, LifecycleState::Running).await;
    }
    order_reaches_email(&scripts, "first").await;
    shut_down(core).await;
}

/// The call ends only when the store has the write that waits at the gate. `held` is done
/// before that.
async fn waits_at(
    gate: Gate,
    call: impl Future<Output = crate::Result<()>>,
    held: impl Future<Output = ()>,
) {
    tokio::pin!(call);
    let held = async {
        gate.entered().await.unwrap();
        held.await;
    };
    tokio::select! {
        ended = &mut call => panic!("the call did not wait: {ended:?}"),
        () = in_time(held) => {}
    }
    gate.release();
    in_time(call).await.unwrap();
}

/// L2: what comes later finds the store as far behind as it may be, and waits. That is no
/// problem of the component.
#[tokio::test]
async fn t2_a_component_that_comes_later_waits_for_the_store() {
    let (disk, store) = scripted_disk();
    let scripts = Scripts::new();
    let text = components(KIND) + DISK + &logged(0);
    let core = started(&scripts, store, &text).await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    let gate = disk.hold_stored();
    let out = scripts.script("orders").outputs().await.unwrap();
    let push = async { out.push("out", order("first")).await };
    let more = "version: 1
sources: { returns: { kind: test.source/scripted } }
reactions: { audit: { kind: test.reaction/scripted, inputs: [returns], bootstrap: none } }";
    let comes = async {
        gate.entered().await.unwrap();
        let change = core.apply(Request::merge(yaml(more))).await.unwrap();
        for name in ["returns", "audit"] {
            let id = {
                let desired = core.configuration().unwrap().desired;
                let mut components = desired.topology.components.iter();
                let added = components.find(|it| it.name.as_str() == name).unwrap();
                added.descriptor.id().clone()
            };
            let management = core.management().unwrap();
            management.wait_declared(&id).await.unwrap();
            let state = handle(&core, name).observed().unwrap().state();
            assert_eq!(state, LifecycleState::Pending);
        }
        gate.release();
        in_time(core.settled(change.revision)).await.unwrap();
    };
    in_time(async { tokio::join!(push, comes).0 })
        .await
        .unwrap();
    wait_state(&core, "returns", LifecycleState::Running).await;
    wait_state(&core, "audit", LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    let out = scripts.script("returns").outputs().await.unwrap();
    in_time(async { out.push("out", order("back")).await })
        .await
        .unwrap();
    let audit = scripts.script("audit");
    audit.wait_records(1).await.unwrap();
    shut_down(core).await;
}

#[tokio::test]
async fn l1_two_instances_on_one_store_have_two_logs() {
    let (_, store) = scripted_disk();
    let text = components(KIND) + DISK + &logged(0);
    let shops = [Scripts::new(), Scripts::new()];
    let mut cores = Vec::new();
    for scripts in &shops {
        let core = started(scripts, store.clone(), &text).await;
        all_are(&core, LifecycleState::Running).await;
        cores.push(core);
    }
    for scripts in &shops {
        order_reaches_email(scripts, "first").await;
        assert_eq!(scripts.script("email").records().len(), 1);
        let log = log_of(&*store, scripts).await;
        assert_eq!(log.err().as_deref(), Some("it is open"));
    }
    for core in cores {
        shut_down(core).await;
    }
    for scripts in &shops {
        let log = log_of(&*store, scripts).await.unwrap();
        assert!(log.stored_through() > 0);
    }
}

#[tokio::test]
async fn p6_the_store_of_the_log_goes_last() {
    let folder = tempfile::tempdir().unwrap();
    let scripts = Scripts::new();
    let text = components(KIND) + DISK + &logged(0);
    let store = on_disk(folder.path(), true);
    let core = started(&scripts, store.clone(), &text).await;
    order_reaches_email(&scripts, "first").await;
    let log = log_of(&*store, &scripts).await;
    assert_eq!(log.err().as_deref(), Some("it is open"));
    shut_down(core).await;
    // The log is closed, and nobody in the graph has the store any more.
    let log = log_of(&*store, &scripts).await.unwrap();
    assert!(log.stored_through() > 0);
    log.close().await.unwrap();
    drop(log);
    let store = Arc::into_inner(store).expect("the graph has released it");
    drop(store);

    // So the same folder can be opened again in this process, by another graph.
    let core = started(&Scripts::new(), on_disk(folder.path(), true), &text).await;
    all_are(&core, LifecycleState::Running).await;
    shut_down(core).await;
}
