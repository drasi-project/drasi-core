// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the metrics say of the data: the counters and the gauges that the author of a
//! component makes with `Build::metrics`.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use drasi_contracts::{
    contract::prelude::*,
    sync::MutexExt,
    telemetry::{Counter, Gauge},
};
use drasi_core::{
    graph::{BundleResource, IndexBundle, StateStore, StorageDurability, TransactionDomain},
    in_memory_index::{
        in_memory_checkpoint_store::InMemoryCheckpointStore,
        in_memory_live_results_writer::InMemoryLiveResultsWriter,
        in_memory_outbox_writer::InMemoryOutboxWriter, in_memory_session::in_memory_index_set,
    },
    interface::IndexError,
};
use drasi_lib::{
    graph::LifecycleState,
    management::Request,
    observability::{
        metric_names, MetricRegistration, MetricRegistrationContext, RegistrationLimits,
        TelemetryError, TelemetryOptions, TelemetryProfile, TelemetryScope,
    },
    status::{ChangeEnd, LogSelector, PutBackReason},
    ComponentRole, DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{Hook, Scripts};
use futures::FutureExt;
use tokio::sync::Notify;

use super::graph_observability::{settings, up};
use crate::support::{
    declared_id,
    metrics::RecordingMetrics,
    remove,
    scripted_instance::{builder, entered, in_time, settle, starts_without, yaml},
    wait_status,
};

const ORDERS_READ: &str = "drasi.plugin.test-source-reads-orders.orders_read";
const ORDERS_WAITING: &str = "drasi.plugin.test-source-reads-orders.orders_waiting";

/// A source that reads orders outside, and counts them itself.
struct ReadsOrders {
    settings: Reads,
    metrics: OfOne,
    breaks: Arc<Notify>,
}

/// A new value of each needs a new object.
#[derive(Settings)]
struct Reads {
    /// How many orders an object reads when it begins to run.
    #[setting(keeps_data, default = 0)]
    orders: u32,
    /// How many orders wait outside, which the object says when it is built.
    #[setting(keeps_data)]
    waiting: Option<u32>,
    /// The name of the counter.
    #[setting(keeps_data, default = "orders_read".to_owned())]
    counter: String,
    /// The value of the label `region` of the counter, which has no such label without it.
    #[setting(keeps_data)]
    region: Option<String>,
    /// It has an index.
    #[setting(keeps_data, default = false)]
    indexed: bool,
    /// The object cannot be built.
    #[setting(keeps_data, default = false)]
    broken: bool,
}

/// The metrics of one object of `orders`.
#[derive(Clone)]
struct OfOne {
    read: Counter,
    waiting: Gauge,
}

/// The objects of `orders` that the graph built, the first one first. The test counts with
/// their metrics as a task of the object does.
#[derive(Clone, Default)]
struct Objects {
    metrics: Arc<Mutex<Vec<OfOne>>>,
    builds: Arc<Mutex<usize>>,
    breaks: Arc<Notify>,
}

impl Objects {
    fn number(&self, number: usize) -> OfOne {
        self.metrics.lock_recover()[number - 1].clone()
    }

    /// Waits until the graph has built so many.
    async fn are(&self, objects: usize) {
        let built = async {
            while self.metrics.lock_recover().len() < objects {
                tokio::task::yield_now().await;
            }
        };
        in_time("the build", built).await;
    }

    /// How often the graph has begun to build one.
    fn builds(&self) -> usize {
        *self.builds.lock_recover()
    }

    /// Waits until the graph has begun to build so many.
    async fn begin(&self, builds: usize) {
        let begun = async {
            while self.builds() < builds {
                tokio::task::yield_now().await;
            }
        };
        in_time("the begin of the build", begun).await;
    }

    fn build(&self, settings: Reads, build: &Build) -> Result<ReadsOrders> {
        *self.builds.lock_recover() += 1;
        let metrics = build.metrics();
        let waiting = "Orders that wait outside";
        let waiting = metrics.gauge("orders_waiting", MetricUnit::Events, waiting)?;
        let read = "Orders read outside";
        let region = settings.region.iter();
        let metrics = metrics.with_labels(region.map(|it| ("region".to_owned(), it.clone())));
        let read = metrics.counter(&settings.counter, MetricUnit::Events, read)?;
        if let Some(orders) = settings.waiting {
            waiting.set(orders);
        }
        if settings.broken {
            return Err(Error::permanent("the system outside is gone"));
        }
        let metrics = OfOne { read, waiting };
        self.metrics.lock_recover().push(metrics.clone());
        Ok(ReadsOrders {
            settings,
            metrics,
            breaks: self.breaks.clone(),
        })
    }
}

#[component("test/reads-orders")]
impl Source for ReadsOrders {
    type Settings = Reads;

    fn ports(settings: &Reads, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        if settings.indexed {
            ports.needs(Need::IndexStore);
        }
        Ok(())
    }

    fn build(_: Reads, _: &Build) -> Result<Self> {
        Err(Error::permanent("only the program has the orders"))
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        for number in 0..self.settings.orders {
            self.metrics.read.increment(1);
            let order = Node::new("Order", number.to_string());
            out.push("out", Change::insert(order)).await?;
        }
        self.breaks.notified().await;
        panic!("the system outside sends no order");
    }
}

/// `orders` with these settings, and `others`.
fn orders_and(config: &str, others: &str) -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/reads-orders, config: {{ {config} }} }}
{others}"
    )
}

fn orders(config: &str) -> String {
    orders_and(config, "")
}

/// A builder of an instance with `orders` and the scripted components. `before` runs before
/// each build of an object of `orders`.
fn with_orders(
    scripts: &Scripts,
    definition: &str,
    telemetry: TelemetryOptions,
    before: impl Fn() + Send + Sync + 'static,
) -> (DrasiLibBuilder, Objects) {
    let objects = Objects::default();
    let builds = objects.clone();
    let core = builder(scripts, definition)
        .with_component_fn::<ReadsOrders>(move |settings, build| {
            before();
            builds.build(settings, build)
        })
        .with_telemetry(telemetry);
    (core, objects)
}

/// The instance of [`with_orders`], which is built and not started.
async fn built(
    scripts: &Scripts,
    definition: &str,
    telemetry: TelemetryOptions,
    before: impl Fn() + Send + Sync + 'static,
) -> anyhow::Result<(DrasiLib, Objects)> {
    let (core, objects) = with_orders(scripts, definition, telemetry, before);
    Ok((core.build().await?, objects))
}

/// An instance with metrics and `orders` alone, which runs.
async fn runs(config: &str, metrics: &RecordingMetrics) -> anyhow::Result<(DrasiLib, Objects)> {
    let scripts = Scripts::new();
    let (core, objects) = built(&scripts, &orders(config), settings(metrics)?, || {}).await?;
    core.start().await?;
    settle(&core).await?;
    Ok((core, objects))
}

/// Gives `orders` these settings, and waits until the graph has carried it out.
async fn changes(core: &DrasiLib, config: &str) -> anyhow::Result<()> {
    core.apply(Request::merge(yaml(&orders(config))?)).await?;
    settle(core).await
}

fn read(metrics: &RecordingMetrics) -> u64 {
    metrics.count(ORDERS_READ, &[])
}

async fn has_read(metrics: &RecordingMetrics, orders: u64) {
    metrics.wait_for(|| read(metrics) == orders).await;
}

/// What the gauge of each series says.
fn waiting(metrics: &RecordingMetrics) -> Vec<f64> {
    let values = metrics.matching(ORDERS_WAITING, &[]);
    values.into_iter().map(|values| values.gauge).collect()
}

async fn ends(core: &DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn a_metric_of_an_author_has_the_kind_of_its_component() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, _) = runs("orders: 3", &metrics).await?;
    has_read(&metrics, 3).await;
    let orders = declared_id(&core, "orders")?;
    let of_orders = [
        ("instance_id", core.id()),
        ("graph_id", "__drasi_lib_runtime__"),
        ("component_id", orders.as_str()),
        ("component_role", "source"),
        ("component_kind", "test.source/reads-orders"),
    ];
    let of_orders = of_orders.map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(metrics.labels(ORDERS_READ), [BTreeMap::from(of_orders)]);
    ends(&core).await
}

#[tokio::test]
async fn a_wrong_name_of_a_metric_fails_for_good() -> anyhow::Result<()> {
    // The gauge of the source has the second name.
    for (name, profile) in [
        ("Orders Read", TelemetryProfile::Basic),
        ("Orders Read", TelemetryProfile::Off),
        ("orders_waiting", TelemetryProfile::Basic),
        ("orders_waiting", TelemetryProfile::Off),
    ] {
        let metrics = RecordingMetrics::default();
        let telemetry = match profile {
            TelemetryProfile::Off => profile.into(),
            _ => settings(&metrics)?,
        };
        let config = orders(&format!("orders: 3, counter: {name}"));
        let (core, objects) = built(&Scripts::new(), &config, telemetry, || {}).await?;
        // It answers when the graph has tried each component again that can pass.
        starts_without(&core, &["orders"]).await;
        let orders = core.component("orders").await?;
        assert_eq!(orders.state, LifecycleState::CreationFailed);
        let failure = orders.failure.expect("the failure of its build");
        assert!(failure.cause.contains(name), "{}", failure.cause);
        assert!(!failure.retry_can_pass, "{}", failure.cause);
        assert_eq!(objects.builds(), 1, "{name} with {profile:?}");
        ends(&core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_metric_of_an_author_goes_on_with_its_next_object() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, objects) = runs("orders: 3, waiting: 7", &metrics).await?;
    has_read(&metrics, 3).await;
    assert_eq!(waiting(&metrics), [7.0]);

    changes(&core, "orders: 2").await?;
    has_read(&metrics, 5).await;
    assert_eq!(waiting(&metrics), [0.0]);

    changes(&core, "orders: 1, waiting: 4").await?;
    has_read(&metrics, 6).await;
    assert_eq!(waiting(&metrics), [4.0]);

    // A late task of an object that is gone counts nothing.
    let gone = objects.number(1);
    gone.read.increment(1);
    gone.waiting.set(1);
    assert_eq!((read(&metrics), waiting(&metrics)), (6, vec![4.0]));
    assert_eq!(objects.builds(), 3);
    ends(&core).await
}

#[tokio::test]
async fn the_object_counts_on_when_the_next_one_cannot_be_built() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, objects) = runs("orders: 3, waiting: 7", &metrics).await?;
    has_read(&metrics, 3).await;
    let orders = declared_id(&core, "orders")?;
    metrics.wait_for(|| up(&metrics, &orders) == [1.0]).await;
    let of_orders = [("component_id", orders.as_str())];
    let before = metrics
        .gauge_samples("drasi.component.up", &of_orders)
        .len();

    changes(&core, "orders: 9, waiting: 4, broken: true").await?;
    assert_eq!(objects.builds(), 2);
    assert_eq!(
        core.component("orders").await?.state,
        LifecycleState::Running
    );
    assert_eq!(waiting(&metrics), [7.0]);
    let active = objects.number(1);
    active.read.increment(2);
    active.waiting.set(5);
    assert_eq!((read(&metrics), waiting(&metrics)), (5, vec![5.0]));
    let samples = metrics.gauge_samples("drasi.component.up", &of_orders);
    assert!(samples[before..].iter().all(|up| *up == 1.0), "{samples:?}");
    assert_eq!(up(&metrics, &orders), [1.0]);
    ends(&core).await
}

/// The change gives `orders` another object and adds `returns`. It is put back when the new
/// object of `orders` runs already.
#[tokio::test]
async fn the_metrics_of_an_object_come_back_with_it() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let scripts = Scripts::new();
    let first = orders("waiting: 7");
    let (core, objects) = built(&scripts, &first, settings(&metrics)?, || {}).await?;
    core.start().await?;
    settle(&core).await?;
    let orders = declared_id(&core, "orders")?;
    let old = objects.number(1);
    old.read.increment(3);

    let returns = scripts.script("returns");
    let (prepare, start) = (returns.hold(Hook::Initialize), returns.hold(Hook::Start));
    let change = orders_and("waiting: 4", "  returns: { kind: test.source/scripted }\n");
    let change = core.apply(Request::merge(yaml(&change)?));
    let revision = change
        .all_or_nothing(Duration::from_secs(3600))
        .await?
        .revision;
    entered(&prepare).await?;
    objects.are(2).await;
    // Both objects count, and the gauge is that of the one that works.
    let new = objects.number(2);
    new.read.increment(1);
    new.waiting.set(3);
    assert_eq!((read(&metrics), waiting(&metrics)), (4, vec![7.0]));

    prepare.release();
    entered(&start).await?;
    metrics.wait_for(|| waiting(&metrics) == [3.0]).await;
    metrics.wait_for(|| up(&metrics, &orders) == [1.0]).await;
    old.read.increment(1);
    old.waiting.set(8);
    assert_eq!((read(&metrics), waiting(&metrics)), (5, vec![3.0]));

    in_time("the withdrawal", core.withdraw(revision)).await?;
    start.release();
    let settled = in_time("the put-back", core.settled(revision)).await?;
    let reason = PutBackReason::Withdrawn;
    assert!(
        matches!(&settled.ended, ChangeEnd::PutBack { reason: why, .. } if *why == reason),
        "{:?}",
        settled.ended
    );
    assert_eq!(waiting(&metrics), [8.0]);
    metrics.wait_for(|| up(&metrics, &orders) == [1.0]).await;
    old.read.increment(1);
    old.waiting.set(6);
    new.read.increment(1);
    new.waiting.set(1);
    assert_eq!((read(&metrics), waiting(&metrics)), (6, vec![6.0]));
    assert_eq!(objects.builds(), 2);
    ends(&core).await
}

/// The change adds `orders` and `returns`, and is applied when both are ready.
#[tokio::test]
async fn the_gauge_of_an_added_component_is_shown_with_its_change() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let scripts = Scripts::new();
    let other = "version: 1\nsources: { other: { kind: test.source/scripted } }\n";
    let (core, objects) = built(&scripts, other, settings(&metrics)?, || {}).await?;
    core.start().await?;
    settle(&core).await?;
    let prepare = scripts.script("returns").hold(Hook::Initialize);
    let returns = "  returns: { kind: test.source/scripted }\n";
    let change = Request::merge(yaml(&orders_and("orders: 2, waiting: 4", returns))?);
    let change = core.apply(change);
    let revision = change
        .all_or_nothing(Duration::from_secs(3600))
        .await?
        .revision;
    entered(&prepare).await?;
    objects.are(1).await;
    assert!(metrics.gauge_samples(ORDERS_WAITING, &[]).is_empty());
    prepare.release();
    in_time("the change", core.settled(revision)).await?;
    has_read(&metrics, 2).await;
    assert_eq!(metrics.gauge_samples(ORDERS_WAITING, &[]), [4.0]);
    assert_eq!(objects.builds(), 1);
    ends(&core).await
}

/// A store in memory. The test can hold its next opening, as a slow disk does.
#[derive(Default)]
struct OpensSlowly {
    next: Mutex<Option<Arc<Opening>>>,
}

#[derive(Default)]
struct Opening {
    begins: Notify,
    goes_on: Notify,
}

impl OpensSlowly {
    fn holds_the_next(&self) -> Arc<Opening> {
        let opening = Arc::new(Opening::default());
        *self.next.lock_recover() = Some(opening.clone());
        opening
    }
}

#[async_trait]
impl StateStore for OpensSlowly {
    async fn create_indexes(&self, _: &str, _: &ComponentId) -> Result<IndexBundle, IndexError> {
        let held = self.next.lock_recover().take();
        if let Some(held) = held {
            held.begins.notify_one();
            held.goes_on.notified().await;
        }
        // Its session undoes the indexes only, and no component here writes in the rest.
        let set = in_memory_index_set(false);
        let session = TransactionDomain::new(set.session_control.clone());
        let checkpoints = Arc::new(InMemoryCheckpointStore::new());
        let outbox = Arc::new(InMemoryOutboxWriter::new());
        let rows = Arc::new(InMemoryLiveResultsWriter::new());
        let bundle = IndexBundle::try_new(
            set,
            Some(session.clone()),
            Some(BundleResource::participating(checkpoints, &session)),
            Some(BundleResource::participating(outbox, &session)),
            Some(BundleResource::participating(rows, &session)),
        );
        bundle.map_err(IndexError::other)
    }

    fn durability(&self) -> StorageDurability {
        StorageDurability::VOLATILE
    }
}

/// `orders` with these settings and an index in the store `slow`.
fn stored(config: &str) -> String {
    let orders = orders(&format!("indexed: true, {config}"));
    let orders = orders.replace("config:", "stateStore: slow, config:");
    format!("{orders}\nstateStores: {{ slow: {{ kind: drasi.state-store/application }} }}\n")
}

/// The two objects of an update have changed places, and the store does not open for the new
/// one yet. A newer update comes. When the store is open, the graph disposes of the old object, and
/// builds the one of the newer update.
#[tokio::test]
async fn a_newer_update_ends_no_metric_of_the_object_that_works() -> anyhow::Result<()> {
    let built = ("waiting: 2007", 3, 2007.0);
    let not_built = ("waiting: 2007, broken: true", 2, 1007.0);
    for (newer, works, shown) in [built, not_built] {
        let slow = Arc::new(OpensSlowly::default());
        let metrics = RecordingMetrics::default();
        let scripts = Scripts::new();
        let first = stored("waiting: 7");
        let (core, objects) = with_orders(&scripts, &first, settings(&metrics)?, || {});
        let core = core.with_state_store("slow", slow.clone()).build().await?;
        core.start().await?;
        settle(&core).await?;
        assert_eq!(waiting(&metrics), [7.0]);

        let opening = slow.holds_the_next();
        let update = Request::merge(yaml(&stored("waiting: 1007"))?);
        core.apply(update).await?;
        in_time("the opening", opening.begins.notified()).await;
        core.apply(Request::merge(yaml(&stored(newer))?)).await?;
        opening.goes_on.notify_one();
        objects.begin(3).await;
        settle(&core).await?;

        let orders = core.component("orders").await?;
        assert_eq!(orders.state, LifecycleState::Running);
        assert_eq!(waiting(&metrics), [shown], "{newer}");
        objects.number(works).read.increment(2);
        assert_eq!(read(&metrics), 2, "{newer}");
        // A late task of the object before it.
        objects.number(works - 1).read.increment(1);
        assert_eq!(read(&metrics), 2, "{newer}");
        assert_eq!(objects.builds(), 3);
        ends(&core).await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_object_that_was_not_built_shows_nothing() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let scripts = Scripts::new();
    let broken = orders("orders: 9, waiting: 7, broken: true");
    let (core, objects) = built(&scripts, &broken, settings(&metrics)?, || {}).await?;
    starts_without(&core, &["orders"]).await;
    assert_eq!(metrics.gauge_samples(ORDERS_WAITING, &[]), [0.0, 7.0, 0.0]);
    changes(&core, "orders: 2").await?;
    has_read(&metrics, 2).await;
    assert_eq!(waiting(&metrics), [0.0]);
    assert_eq!(objects.builds(), 2);
    ends(&core).await
}

#[tokio::test]
async fn the_metrics_go_on_after_a_panic() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, objects) = runs("orders: 3, waiting: 7", &metrics).await?;
    has_read(&metrics, 3).await;
    let orders = declared_id(&core, "orders")?;
    objects.breaks.notify_one();
    wait_status(&core, "orders", LifecycleState::Failed).await;
    metrics.wait_for(|| up(&metrics, &orders) == [0.0]).await;
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    has_read(&metrics, 6).await;
    assert_eq!(waiting(&metrics), [7.0]);
    metrics.wait_for(|| up(&metrics, &orders) == [1.0]).await;
    objects.number(1).read.increment(1);
    objects.number(2).read.increment(1);
    assert_eq!(read(&metrics), 7);
    assert_eq!(objects.builds(), 2);
    ends(&core).await
}

#[tokio::test]
async fn a_component_that_is_removed_shows_nothing() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, objects) = runs("orders: 3, waiting: 7", &metrics).await?;
    has_read(&metrics, 3).await;
    let orders = declared_id(&core, "orders")?;
    metrics.wait_for(|| up(&metrics, &orders) == [1.0]).await;
    remove(&core, "orders").await?;
    assert_eq!(waiting(&metrics), [0.0]);
    assert_eq!(up(&metrics, &orders), [0.0]);
    let gone = objects.number(1);
    gone.read.increment(1);
    gone.waiting.set(1);
    assert_eq!((read(&metrics), waiting(&metrics)), (3, vec![0.0]));
    ends(&core).await
}

#[tokio::test]
async fn an_author_counts_nothing_when_telemetry_is_off() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let context = MetricRegistrationContext::new(Arc::new(metrics.clone()), Default::default())?;
    let off = TelemetryOptions::new(TelemetryProfile::Off).with_metric_context(context);
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let email_reads = "
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";
    let definition = orders_and("orders: 3", email_reads);
    let (core, _) = built(&scripts, &definition, off, || {}).await?;
    core.start().await?;
    let read = in_time("the orders", email.wait_records(3)).await;
    read.map_err(anyhow::Error::msg)?;
    assert!(metrics.is_empty());
    ends(&core).await
}

/// Takes all the room for series that is left.
fn fill(registry: &MetricRegistrationContext) {
    let scope = TelemetryScope::graph("another", "graph").expect("a scope");
    let scope = scope.component(ComponentId::generate(), ComponentRole::Source);
    let full = (0..).find_map(|number: u32| {
        let name = [("component_name".to_owned(), number.to_string())];
        let series = MetricRegistration::framework(metric_names::COMPONENT_INFO, &scope, name);
        let registered = registry
            .registrations()
            .register(&series.expect("a series"));
        registered.err()
    });
    assert_eq!(full, Some(TelemetryError::Capacity("metric series")));
}

/// The lines in the log of this component about its metrics.
async fn lines(core: &DrasiLib, component: &str) -> anyhow::Result<Vec<String>> {
    // A thread keeps the lines. After this it has each one that was written before.
    drasi_lib::init_default_subscriber()?.flush().await?;
    let mut log = Box::pin(core.logs(LogSelector::Component(component.into())).await?);
    let mut lines = Vec::new();
    while let Some(Some(line)) = log.next().now_or_never() {
        lines.push(line.message);
    }
    lines.retain(|line| line.contains("drasi.plugin."));
    Ok(lines)
}

#[tokio::test]
async fn a_full_registry_builds_the_component() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let limits = RegistrationLimits {
        series: 100,
        ..Default::default()
    };
    let registry = MetricRegistrationContext::new(Arc::new(metrics.clone()), limits)?;
    let telemetry = settings(&metrics)?.with_metric_context(registry.clone());
    let filled = move || fill(&registry);
    let (core, _) = built(&Scripts::new(), &orders("orders: 3"), telemetry, filled).await?;
    core.start().await?;
    settle(&core).await?;
    let orders = core.component("orders").await?;
    assert_eq!(orders.state, LifecycleState::Running);
    assert!(metrics.labels(ORDERS_READ).is_empty());
    assert!(metrics.labels(ORDERS_WAITING).is_empty());
    let lines = lines(&core, "orders").await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    ends(&core).await
}

/// `component` runs, and its log says once that this metric of it is missing.
async fn runs_without(core: &DrasiLib, component: &str, metric: &str) -> anyhow::Result<()> {
    let now = core.component(component).await?;
    assert_eq!(now.state, LifecycleState::Running, "{:?}", now.failure);
    assert_eq!(core.needs_fixing().await?, []);
    let lines = lines(core, component).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(metric), "{lines:?}");
    Ok(())
}

/// Every component of a kind has the same names, and a name has the same labels in all of the
/// host.
#[tokio::test]
async fn a_component_runs_when_another_one_has_its_metric_with_other_labels() -> anyhow::Result<()>
{
    let metrics = RecordingMetrics::default();
    let (core, _) = runs("orders: 3", &metrics).await?;
    has_read(&metrics, 3).await;
    let returns = "  returns: { kind: test.source/reads-orders,
    config: { orders: 2, waiting: 4, region: west } }";
    let both = orders_and("orders: 3", returns);
    core.apply(Request::merge(yaml(&both)?)).await?;
    settle(&core).await?;
    runs_without(&core, "returns", ORDERS_READ).await?;
    assert_eq!(metrics.labels(ORDERS_READ).len(), 1);
    // Its other metric fits.
    let id = declared_id(&core, "returns")?;
    let of_returns = metrics.matching(ORDERS_WAITING, &[("component_id", id.as_str())]);
    assert_eq!(of_returns.len(), 1);
    assert_eq!(of_returns[0].gauge, 4.0);
    ends(&core).await
}

#[tokio::test]
async fn a_new_object_is_built_when_its_metric_gets_other_labels() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, objects) = runs("orders: 3, region: west", &metrics).await?;
    has_read(&metrics, 3).await;
    changes(&core, "orders: 2, waiting: 4").await?;
    assert_eq!(objects.builds(), 2);
    runs_without(&core, "orders", ORDERS_READ).await?;
    assert_eq!(waiting(&metrics), [4.0]);
    objects.number(2).read.increment(1);
    assert_eq!(read(&metrics), 3);
    ends(&core).await
}

/// The host takes only names that are shorter than the one of the gauge.
#[tokio::test]
async fn a_component_runs_when_the_host_refuses_its_metric() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let limits = RegistrationLimits {
        name_bytes: ORDERS_WAITING.len() - 1,
        ..Default::default()
    };
    let registry = MetricRegistrationContext::new(Arc::new(metrics.clone()), limits)?;
    let telemetry = settings(&metrics)?.with_metric_context(registry);
    let (core, _) = built(&Scripts::new(), &orders("orders: 3"), telemetry, || {}).await?;
    core.start().await?;
    settle(&core).await?;
    runs_without(&core, "orders", ORDERS_WAITING).await?;
    assert!(metrics.labels(ORDERS_WAITING).is_empty());
    has_read(&metrics, 3).await;
    ends(&core).await
}
