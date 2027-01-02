// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the metrics say of the data of a graph: each record, step, load, refused push and
//! failure is counted once, where it happens, and each step of a reaction says how long ago the
//! push was that caused it. Once a second the gauges say what each component does, how full each
//! buffer is and how far each reader is behind.
//!
//! The source `orders` feeds the continuous model `big-orders`, which feeds the reaction
//! `email`. The reaction `audit` reads `orders` too.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    observability::{
        MetricRegistrationContext, RegistrationLimits, TelemetryOptions, TelemetryProfile,
        TelemetrySettings,
    },
    status::Flow,
    ComponentId, DrasiError, DrasiLib, Entry,
};
use drasi_scripted_components::{Gate, Hook, Script, ScriptedBootstrapProvider, Scripts};
use metrics::Recorder;
use tracing_subscriber::{layer::Context, prelude::*, Layer};

use crate::support::{
    declared_id,
    metrics::{Counting, RecordingMetrics, Telling},
    scripted_instance::{builder, entered, in_time, settle, yaml},
    wait_status,
};

const SHOP: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }
";

const INPUTS: &str = "drasi.component.inputs_processed";
const OUTPUTS: &str = "drasi.component.outputs_emitted";
const CHANGES_PROCESSED: &str = "drasi.component.changes_processed";
const CHANGES_EMITTED: &str = "drasi.component.changes_emitted";
const CALLS: &str = "drasi.component.calls";
const DURATION: &str = "drasi.component.operation.duration";
const ERRORS: &str = "drasi.errors";
const REFUSED: &str = "drasi.component.pushes_refused";
const LATE: &str = "drasi.component.late_records";
const RESTARTS: &str = "drasi.component.restarts";
const NOTICES: &str = "drasi.component.notices";
const SLOW: &str = "drasi.reader.slow";
const LOST: &str = "drasi.reader.places_lost";
const END_TO_END: &str = "drasi.pipeline.end_to_end.duration";
const ACTIVITY: &str = "drasi.component.activity";
const HELD: &str = "drasi.buffer.records";
const SIZE: &str = "drasi.buffer.size";
const BEHIND: &str = "drasi.reader.behind";
const GAUGES: [&str; 4] = [ACTIVITY, HELD, SIZE, BEHIND];

const IN: (&str, &str) = ("port", "in");
const OUT: (&str, &str) = ("port", "out");
const STEP: (&str, &str) = ("operation", "step");
const LOAD: (&str, &str) = ("operation", "load");
const RECONFIGURE: (&str, &str) = ("operation", "reconfigure");

/// Metrics at basic with this recorder, in a registry that has room for `series`.
fn telemetry(
    recorder: impl Recorder + Send + Sync + 'static,
    series: usize,
) -> anyhow::Result<TelemetryOptions> {
    let limits = RegistrationLimits {
        series,
        ..RegistrationLimits::default()
    };
    let context = MetricRegistrationContext::new(Arc::new(recorder), limits)?;
    let settings = TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false);
    Ok(TelemetryOptions::new(settings).with_metric_context(context))
}

/// `orders` has room for two records only.
fn with_a_small_buffer() -> String {
    SHOP.replace(
        "orders: { kind: test.source/scripted }",
        "orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } }",
    )
}

fn order(id: &str) -> Change {
    Change::insert(Node::new("Order", id))
}

/// A graph that runs, with the scripts of its components and all that was counted.
struct Shop {
    core: DrasiLib,
    scripts: Scripts,
    metrics: RecordingMetrics,
}

impl Shop {
    async fn of(definition: &str) -> anyhow::Result<Self> {
        Self::starts(Scripts::new(), definition).await
    }

    async fn starts(scripts: Scripts, definition: &str) -> anyhow::Result<Self> {
        let metrics = RecordingMetrics::default();
        let telemetry = telemetry(metrics.clone(), 16_384)?;
        Self::with(scripts, definition, metrics, telemetry).await
    }

    async fn with(
        scripts: Scripts,
        definition: &str,
        metrics: RecordingMetrics,
        telemetry: TelemetryOptions,
    ) -> anyhow::Result<Self> {
        let core = builder(&scripts, definition)
            .with_component::<ScriptedBootstrapProvider>()
            .with_component::<Letter>()
            .with_telemetry(telemetry);
        let core = core.build().await?;
        core.start().await?;
        settle(&core).await?;
        Ok(Self {
            core,
            scripts,
            metrics,
        })
    }

    fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    fn id(&self, name: &str) -> ComponentId {
        declared_id(&self.core, name).expect("a component")
    }

    /// `orders` sends one record with these changes, and the graph does all that follows.
    async fn sends(&self, changes: impl Into<Changes>) -> anyhow::Result<()> {
        let pushed = self.script("orders").push("out", changes).await;
        pushed.map_err(anyhow::Error::msg)?;
        self.idle().await
    }

    async fn idle(&self) -> anyhow::Result<()> {
        in_time("the work", self.core.idle()).await?;
        Ok(())
    }

    /// The component has done so many steps to their end, and nothing is left to do.
    async fn has_done(&self, name: &str, records: usize) -> anyhow::Result<()> {
        let waited = self.script(name).wait_records(records).await;
        waited.map_err(anyhow::Error::msg)?;
        self.idle().await
    }

    /// What the series of this component with these labels have counted together.
    fn count(&self, name: &str, series: &str, labels: &[(&str, &str)]) -> u64 {
        self.count_of(&self.id(name), series, labels)
    }

    fn count_of(&self, id: &ComponentId, series: &str, labels: &[(&str, &str)]) -> u64 {
        let of_it = [&[("component_id", id.as_str())], labels].concat();
        self.metrics.count(series, &of_it)
    }

    /// The times of an operation that ended like this, in seconds.
    fn times(&self, name: &str, operation: (&str, &str), outcome: &str) -> Vec<f64> {
        let id = self.id(name);
        let labels = [("component_id", id.as_str()), operation, ("outcome", outcome)];
        self.metrics.histogram(DURATION, &labels)
    }

    /// How long ago the push was at the end of each step of this reaction, in seconds.
    fn since_pushes(&self, name: &str) -> Vec<f64> {
        let id = self.id(name);
        let labels = [("component_id", id.as_str())];
        self.metrics.histogram(END_TO_END, &labels)
    }

    async fn ends(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        Ok(())
    }
}

// ---- The records

/// Each tenth order is older than the one before it. Then `audit` is held, and gets 310 orders.
#[tokio::test(start_paused = true)]
async fn s7_the_counters_are_the_numbers_of_component_metrics() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let orders = shop.script("orders");
    for number in 1..=100u64 {
        let second = if number % 10 == 0 { number - 5 } else { number };
        let order = order(&number.to_string()).at(SourceTime::from_millis(second * 1_000));
        let pushed = orders.push("out", order).await;
        pushed.map_err(anyhow::Error::msg)?;
    }
    shop.idle().await?;
    for name in ["orders", "big-orders", "email", "audit"] {
        let counts = shop.core.component_metrics(name).await?;
        for input in &counts.inputs {
            assert_eq!(input.position, Some(100), "{name}");
            assert_eq!(shop.count(name, INPUTS, &[IN]), 100, "{name}");
        }
        for output in &counts.outputs {
            assert_eq!(output.sent, 100, "{name}");
            assert_eq!(shop.count(name, OUTPUTS, &[OUT]), 100, "{name}");
        }
        let late = shop.core.component(name).await?.late;
        assert_eq!(late, if name == "orders" { 0 } else { 10 }, "{name}");
        assert_eq!(shop.count(name, LATE, &[]), late, "{name}");
    }

    let step = shop.script("audit").hold_step();
    for number in 101..=410u64 {
        let pushed = orders.push("out", order(&number.to_string())).await;
        pushed.map_err(anyhow::Error::msg)?;
    }
    shop.reads_the_gauges().await;
    let mut numbers = Vec::new();
    for name in ["orders", "big-orders"] {
        let sender = shop.id(name);
        for output in shop.core.component_metrics(name).await?.outputs {
            let port = ("port", output.name.as_str());
            let [held, size] = [HELD, SIZE].map(|series| shop.gauge(name, series, &[port]));
            assert_eq!([held, size], [output.held, output.size].map(|it| it as f64));
            for reader in output.readers {
                let labels = [
                    ("port", reader.port.as_str()),
                    ("from_component_id", sender.as_str()),
                    ("from_port", port.1),
                ];
                let behind = shop.gauge(&reader.name, BEHIND, &labels);
                assert_eq!(behind, reader.behind as f64, "{}", reader.name);
                numbers.push((reader.name, behind, held, size));
            }
        }
    }
    numbers.sort_by(|a, b| a.0.cmp(&b.0));
    let of = |name: &str, behind, held| (name.to_owned(), behind, held, 1_000.0);
    let expected = [of("audit", 310.0, 310.0), of("big-orders", 0.0, 310.0), of("email", 0.0, 0.0)];
    assert_eq!(numbers, expected);
    step.release();
    shop.ends().await
}

#[tokio::test]
async fn s7_a_component_that_is_not_in_the_graph_has_no_numbers() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let numbers = shop.core.component_metrics("small-orders").await;
    assert!(
        matches!(numbers, Err(DrasiError::NotFound { .. })),
        "{numbers:?}"
    );
    shop.ends().await
}

#[tokio::test]
async fn b7_a_counter_goes_on_when_the_numbers_begin_again() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    shop.sends(order("1")).await?;
    let again = shop.core.apply(yaml(SHOP)?).begin_again("big-orders");
    again.await?;
    settle(&shop.core).await?;
    shop.idle().await?;
    let now = shop.core.component_metrics("big-orders").await?;
    assert_eq!(now.outputs[0].sent, 0);
    assert_eq!(shop.count("big-orders", OUTPUTS, &[OUT]), 1);
    shop.sends(order("2")).await?;
    let now = shop.core.component_metrics("big-orders").await?;
    assert_eq!(now.outputs[0].sent, 1);
    assert_eq!(shop.count("big-orders", OUTPUTS, &[OUT]), 2);
    shop.ends().await
}

/// The next object of `big-orders` has the port `small` before `out`, so `out` has another number in
/// the flow.
#[tokio::test]
async fn a_counter_goes_on_with_an_object_that_has_other_ports() -> anyhow::Result<()> {
    let named = SHOP.replace(
        "inputs: [big-orders]",
        "inputs: [{ from: big-orders, port: out }]",
    );
    let shop = Shop::of(&named).await?;
    shop.sends(order("1")).await?;
    let model = "big-orders: { kind: test.continuous-model/scripted,";
    let two = format!("{model} config: {{ outputs: [small, out] }},");
    shop.core.apply(yaml(&named.replace(model, &two))?).await?;
    settle(&shop.core).await?;
    shop.idle().await?;
    let big_orders = shop.script("big-orders");
    assert_eq!(big_orders.objects().len(), 2);
    let three: Changes = ["a", "b", "c"].map(order).into_iter().collect();
    big_orders.sends("small", move |_| three.clone());
    shop.sends(order("2")).await?;
    let added = |port| {
        let labels = [("port", port), ("change_kind", "add")];
        let changes = shop.count("big-orders", CHANGES_EMITTED, &labels);
        (shop.count("big-orders", OUTPUTS, &labels[..1]), changes)
    };
    assert_eq!(added("out"), (2, 2));
    assert_eq!(added("small"), (1, 3));
    assert_eq!(shop.count("big-orders", INPUTS, &[IN]), 2);
    shop.ends().await
}

/// `big-orders` gets the name `large` while its next object is in `initialize`. The place of that
/// object was prepared with the name of before.
#[tokio::test]
async fn g6_a_name_that_comes_before_the_next_object_stays() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let next = shop.script("big-orders").hold(Hook::Initialize);
    let model = "big-orders: { kind: test.continuous-model/scripted,";
    let two = format!("{model} config: {{ outputs: [out, small] }},");
    let named = SHOP.replace(model, &two).replace(
        "inputs: [big-orders]",
        "inputs: [{ from: big-orders, port: out }]",
    );
    shop.core.apply(yaml(&named)?).await?;
    entered(&next).await?;
    let id = shop.id("big-orders");
    let renamed = named
        .replace("big-orders: {", &format!("large: {{ id: {id},"))
        .replace("from: big-orders", "from: large");
    shop.core.apply(yaml(&renamed)?).await?;
    wait_status(&shop.core, "large", LifecycleState::Running).await;
    next.release();
    settle(&shop.core).await?;
    shop.idle().await?;
    let orders = shop.core.component_metrics("orders").await?;
    let readers = orders.outputs[0].readers.iter();
    let names: BTreeSet<_> = readers.map(|reader| reader.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from(["audit", "large"]));
    assert_eq!(shop.script("big-orders").objects().len(), 2);
    for (name, is_it) in [("big-orders", 0.0), ("large", 1.0)] {
        let labels = [("component_id", id.as_str()), ("component_name", name)];
        let values = shop.metrics.gauge_samples("drasi.component.info", &labels);
        assert_eq!(values.last(), Some(&is_it), "{name}");
    }
    shop.ends().await
}

#[tokio::test]
async fn c5_a_late_record_is_counted_once() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let at = |second: u64| SourceTime::from_millis(second * 1_000);
    shop.sends(order("1").at(at(2))).await?;
    // It is tried twice, and it is one late record.
    let audit = shop.script("audit");
    audit.fail_next(Hook::Step, Error::retryable("no answer"));
    shop.sends(order("2").at(at(1))).await?;
    shop.has_done("audit", 2).await?;
    assert_eq!(shop.count("audit", CALLS, &[STEP]), 3);
    assert_eq!(shop.count("audit", INPUTS, &[IN]), 2);
    assert_eq!(shop.count("audit", LATE, &[]), 1);
    shop.ends().await
}

// ---- The steps

#[tokio::test(start_paused = true)]
async fn c6_a_step_counts_its_record_its_changes_and_its_time() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let step = shop.script("email").hold_step();
    let two: Changes = ["1", "2"].map(order).into_iter().collect();
    let pushed = shop.script("orders").push("out", two).await;
    pushed.map_err(anyhow::Error::msg)?;
    entered(&step).await?;
    sleep(Duration::from_millis(20)).await;
    assert_eq!(shop.count("email", INPUTS, &[]), 0);
    step.release();
    shop.idle().await?;

    let email = shop.id("email");
    let of_email = [
        ("component_id", email.as_str()),
        ("component_role", "reaction"),
        ("component_kind", "test.reaction/scripted"),
    ];
    let count = |series, labels: &[_]| {
        let labels = [&of_email, labels].concat();
        shop.metrics.count(series, &labels)
    };
    assert_eq!(count(INPUTS, &[IN]), 1);
    assert_eq!(count(CHANGES_PROCESSED, &[IN, ("phase", "steady")]), 2);
    assert_eq!(count(CALLS, &[STEP]), 1);
    assert_eq!(shop.times("email", STEP, "success"), [0.02]);
    for outcome in ["error", "cancelled"] {
        assert!(shop.times("email", STEP, outcome).is_empty());
    }
    assert_eq!(shop.count("orders", OUTPUTS, &[OUT]), 1);
    let added = [OUT, ("change_kind", "add")];
    assert_eq!(shop.count("orders", CHANGES_EMITTED, &added), 2);
    assert_eq!(shop.count("orders", CHANGES_EMITTED, &[]), 2);

    // What most components never have is registered when it first counts.
    let id = shop.id("big-orders");
    let has = |series| {
        let of_it = shop.metrics.labels(series).into_iter();
        let of_it = of_it.filter(|labels| labels["component_id"] == id.as_str());
        let of_data = |labels: &BTreeMap<String, String>| {
            let operation = labels.get("operation").map(String::as_str);
            operation.is_none_or(|operation| ["step", "load", "commit"].contains(&operation))
        };
        of_it.filter(of_data).count()
    };
    let at_first = [INPUTS, OUTPUTS, CHANGES_PROCESSED, CHANGES_EMITTED, CALLS, DURATION];
    assert_eq!(at_first.map(has), [1, 1, 1, 3, 1, 3]);
    let later = [ERRORS, REFUSED, LATE, RESTARTS, NOTICES, SLOW, LOST];
    assert_eq!(later.map(has), [0; 7]);
    shop.ends().await
}

#[tokio::test]
async fn c6_a_query_counts_adds_updates_and_deletes() -> anyhow::Result<()> {
    let shop = Shop::of(QUERY).await?;
    for change in big_then_bigger_then_small() {
        shop.sends(change).await?;
    }
    shop.has_done("email", 3).await?;
    for (kind, by_orders) in [("add", 1), ("update", 2), ("delete", 0)] {
        let labels = [OUT, ("change_kind", kind)];
        assert_eq!(
            shop.count("big-orders", CHANGES_EMITTED, &labels),
            1,
            "{kind}"
        );
        assert_eq!(
            shop.count("orders", CHANGES_EMITTED, &labels),
            by_orders,
            "{kind}"
        );
    }
    let steady = [("phase", "steady")];
    assert_eq!(shop.count("big-orders", CHANGES_PROCESSED, &steady), 3);
    shop.ends().await
}

const QUERY: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total' }
    bootstrap: none
    inputs: [orders]
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// One order, whose row comes, changes and goes.
fn big_then_bigger_then_small() -> [Change; 3] {
    let order = |total: i64| Node::new("Order", "1").set("id", "1").set("total", total);
    [
        Change::insert(order(150)),
        Change::update(order(200)),
        Change::update(order(50)),
    ]
}

/// The query has them beside those of every component.
#[tokio::test]
async fn the_query_tells_its_evaluation_and_its_rows() -> anyhow::Result<()> {
    let shop = Shop::of(QUERY).await?;
    let big_orders = shop.id("big-orders");
    let labels = [("component_id", big_orders.as_str())];
    let of_the_query = |name: &str| format!("drasi.plugin.drasi-continuous-model-query.{name}");
    let order = |id: &str, total: i64| Node::new("Order", id).set("id", id).set("total", total);
    for (change, rows) in [
        (Change::insert(order("1", 150)), 1.0),
        (Change::insert(order("2", 200)), 2.0),
        (Change::insert(order("3", 300)), 3.0),
        (Change::delete("1"), 2.0),
        (Change::update(order("2", 250)), 2.0),
    ] {
        shop.sends(change).await?;
        let live_results = shop
            .metrics
            .matching(&of_the_query("live_results"), &labels);
        let live_results: Vec<_> = live_results.iter().map(|it| it.gauge).collect();
        assert_eq!(live_results, [rows]);
    }
    // The engine works inside the step.
    let evaluations = of_the_query("evaluation.duration");
    let evaluations = shop.metrics.histogram(&evaluations, &labels);
    let steps = shop.times("big-orders", STEP, "success");
    assert_eq!((evaluations.len(), steps.len()), (5, 5));
    let mut pairs = evaluations.iter().zip(&steps);
    assert!(
        pairs.all(|(evaluation, step)| *evaluation > 0.0 && evaluation <= step),
        "{evaluations:?} {steps:?}"
    );
    shop.ends().await
}

/// The query loads one order, and then gets three records.
#[tokio::test]
async fn the_commit_of_a_query_has_its_time() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let old = Node::new("Order", "9").set("id", "9").set("total", 900);
    scripts
        .script("orders")
        .present_state([Change::insert(old)]);
    let loads = QUERY.replacen("    bootstrap: none\n", "", 1);
    let shop = Shop::starts(scripts, &loads).await?;
    shop.idle().await?;
    let commit = ("operation", "commit");
    assert_eq!(shop.count("big-orders", CALLS, &[commit]), 1);
    assert_eq!(shop.count("big-orders", CALLS, &[LOAD]), 1);
    assert_eq!(shop.count("big-orders", CALLS, &[STEP]), 0);
    for change in big_then_bigger_then_small() {
        shop.sends(change).await?;
    }
    assert_eq!(shop.count("big-orders", CALLS, &[commit]), 4);
    let commits = shop.times("big-orders", commit, "success");
    assert_eq!(commits.len(), 4);
    // The commit of a step is in the time of the step.
    let steps = shop.times("big-orders", STEP, "success");
    assert_eq!(steps.len(), 3);
    let mut pairs = steps.iter().zip(&commits[1..]);
    assert!(
        pairs.all(|(step, commit)| step >= commit),
        "{steps:?} {commits:?}"
    );
    // `email` has no index store.
    assert_eq!(shop.count("email", CALLS, &[commit]), 0);
    shop.ends().await
}

#[tokio::test]
async fn c6_a_failed_step_and_its_retry_are_two_calls_and_one_record() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let email = shop.script("email");
    email.fail_next(Hook::Step, Error::retryable("no mail server"));
    shop.sends(order("1")).await?;
    shop.has_done("email", 1).await?;
    assert_eq!(shop.count("email", INPUTS, &[IN]), 1);
    assert_eq!(shop.count("email", CHANGES_PROCESSED, &[]), 1);
    assert_eq!(shop.count("email", CALLS, &[STEP]), 2);
    for outcome in ["success", "error"] {
        assert_eq!(shop.times("email", STEP, outcome).len(), 1, "{outcome}");
    }
    let processing = [STEP, ("error_kind", "processing")];
    assert_eq!(shop.count("email", ERRORS, &processing), 1);
    assert_eq!(shop.count("email", ERRORS, &[]), 1);
    shop.ends().await
}

// ---- From a source to the end of a reaction

/// `audit` begins with an order that `orders` had before, and its first step asks for a notice.
#[tokio::test(start_paused = true)]
async fn the_time_from_orders_to_email_has_one_sample_for_a_record() -> anyhow::Result<()> {
    let order = |id: &str, total: i64| {
        let order = Node::new("Order", id).set("id", id).set("total", total);
        Change::insert(order)
    };
    let scripts = Scripts::new();
    scripts.script("orders").present_state([order("9", 900)]);
    let audit = "{ kind: test.reaction/scripted, config: { notices: [soon] }, inputs: [orders] }";
    let shop = Shop::starts(scripts, &format!("{QUERY}  audit: {audit}\n")).await?;
    shop.idle().await?;
    let times = || ["email", "audit"].map(|name| shop.since_pushes(name));
    assert_eq!(shop.count("audit", CALLS, &[LOAD]), 1);
    assert!(times().concat().is_empty(), "starting data");

    shop.script("audit")
        .notify("soon", "1", Duration::from_secs(20));
    let step = shop.script("email").hold_step();
    let pushed = shop.script("orders").push("out", order("1", 150)).await;
    pushed.map_err(anyhow::Error::msg)?;
    entered(&step).await?;
    sleep(Duration::from_secs(3)).await;
    step.release();
    shop.idle().await?;
    assert_eq!(times(), [vec![3.0], vec![0.0]], "a big order");

    shop.sends(order("2", 50)).await?;
    assert_eq!(times(), [vec![3.0], vec![0.0, 0.0]], "a small order");

    sleep(Duration::from_secs(20)).await;
    shop.idle().await?;
    assert_eq!(shop.count("audit", NOTICES, &[]), 1);
    assert_eq!(shop.count("audit", CALLS, &[STEP]), 3);
    assert_eq!(times(), [vec![3.0], vec![0.0, 0.0]], "a notice");

    // Each reaction has its own series, and nothing else has one.
    let reactions = ["email", "audit"].map(|name| shop.id(name).to_string());
    let of = shop.metrics.labels(END_TO_END).into_iter();
    let of: BTreeSet<_> = of.map(|labels| labels["component_id"].clone()).collect();
    assert_eq!(of, BTreeSet::from(reactions));
    shop.ends().await
}

#[tokio::test(start_paused = true)]
async fn the_time_to_email_includes_the_wait_for_a_retry() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let email = shop.script("email");
    email.fail_next(Hook::Step, Error::permanent("no mail server"));
    let begin = tokio::time::Instant::now();
    shop.sends(order("1")).await?;
    wait_status(&shop.core, "email", LifecycleState::Failed).await;
    assert!(shop.since_pushes("email").is_empty());
    sleep(Duration::from_secs(40)).await;
    shop.core.start_component("email").await?;
    shop.has_done("email", 1).await?;
    let most = begin.elapsed().as_secs_f64();
    let times = shop.since_pushes("email");
    assert!(
        matches!(times[..], [time] if (40.0..=most).contains(&time)),
        "{times:?} of {most}"
    );
    shop.ends().await
}

#[tokio::test(start_paused = true)]
async fn c10_a_notice_is_a_step_and_no_input() -> anyhow::Result<()> {
    let model = "big-orders: { kind: test.continuous-model/scripted,";
    let with_notices = format!("{model} config: {{ notices: [soon] }},");
    let shop = Shop::of(&SHOP.replace(model, &with_notices)).await?;
    let big_orders = shop.script("big-orders");
    big_orders.notify("soon", "1", Duration::from_secs(1));
    shop.sends(order("1")).await?;
    assert_eq!(shop.count("big-orders", NOTICES, &[]), 0);
    sleep(Duration::from_secs(2)).await;
    shop.has_done("big-orders", 2).await?;
    assert_eq!(shop.count("big-orders", NOTICES, &[]), 1);
    assert_eq!(shop.count("big-orders", CALLS, &[STEP]), 2);
    assert_eq!(shop.count("big-orders", INPUTS, &[]), 1);
    assert_eq!(shop.count("big-orders", CHANGES_PROCESSED, &[]), 1);
    shop.ends().await
}

// ---- The beginnings

/// `big-orders` gets another object each time. The word of the request and the first setting give up
/// what it has made, and then `email` begins again too. The second setting keeps it.
#[tokio::test]
async fn b7_a_component_that_begins_again_is_counted() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    shop.sends(order("1")).await?;
    let names = ["orders", "big-orders", "email", "audit"];
    let restarts = || names.map(|name| shop.count(name, RESTARTS, &[]));
    assert_eq!(restarts(), [0; 4]);

    let again = shop.core.apply(yaml(SHOP)?).begin_again("big-orders");
    again.await?;
    settle(&shop.core).await?;
    shop.idle().await?;
    assert_eq!(restarts(), [0, 1, 1, 0]);

    for (setting, expected) in [("setting", [0, 2, 2, 0]), ("keptSetting", [0, 2, 2, 0])] {
        let core = &shop.core;
        core.update_component("big-orders", move |entry| entry.setting(setting, 2))
            .await?;
        settle(core).await?;
        shop.idle().await?;
        assert_eq!(restarts(), expected, "{setting}");
    }
    assert_eq!(shop.script("big-orders").objects().len(), 4);
    shop.ends().await
}

/// `audit` has lost its place, so it begins again when a person starts it. It loads from `history`
/// then, and gets another object for its new setting meanwhile: that is one beginning.
#[tokio::test]
async fn b7_an_object_that_comes_during_the_load_is_no_second_beginning() -> anyhow::Result<()> {
    let small = "{ kind: test.source/scripted, ports: { out: { buffer: 2 } } }";
    let definition = from_history().replace("{ kind: test.source/scripted }", small);
    let shop = Shop::of(&definition).await?;
    shop.core.start_component("audit").await?;
    shop.idle().await?;
    shop.core.stop_component("audit").await?;
    settle(&shop.core).await?;
    for id in ["1", "2", "3", "4"] {
        shop.sends(order(id)).await?;
    }
    let lost = shop.core.start_component("audit").await;
    lost.expect_err("it has lost its place");
    settle(&shop.core).await?;
    let restarts = || shop.count("audit", RESTARTS, &[]);
    assert_eq!(restarts(), 0);

    let load = shop.script("history").hold(Hook::Provide);
    shop.core.start_component("audit").await?;
    entered(&load).await?;
    assert_eq!(restarts(), 1);
    let change = |entry: Entry| entry.setting("setting", 2);
    shop.core.update_component("audit", change).await?;
    settle(&shop.core).await?;
    shop.idle().await?;
    assert_eq!(shop.script("audit").objects().len(), 2);
    assert_eq!(restarts(), 1);
    load.release();
    shop.ends().await
}

#[tokio::test]
async fn b2_a_load_counts_its_changes_as_bootstrap() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let three = ["1", "2", "3"].map(order);
    scripts.script("orders").present_state(three);
    let audit = "audit: { kind: test.reaction/scripted,";
    let definition = SHOP.replace(&format!("{audit} bootstrap: none,"), audit);
    let shop = Shop::starts(scripts, &definition).await?;
    shop.idle().await?;
    let bootstrap = [IN, ("phase", "bootstrap")];
    assert_eq!(shop.count("audit", CHANGES_PROCESSED, &bootstrap), 3);
    assert_eq!(shop.count("audit", CALLS, &[LOAD]), 1);
    assert_eq!(shop.times("audit", LOAD, "success").len(), 1);
    // It is no record and no step.
    assert_eq!(shop.count("audit", INPUTS, &[]), 0);
    assert_eq!(shop.count("audit", CALLS, &[STEP]), 0);
    shop.sends(order("4")).await?;
    assert_eq!(shop.count("audit", CHANGES_PROCESSED, &bootstrap), 3);
    let steady = [IN, ("phase", "steady")];
    assert_eq!(shop.count("audit", CHANGES_PROCESSED, &steady), 1);
    // `email` starts empty.
    assert_eq!(shop.count("email", CALLS, &[LOAD]), 0);
    shop.ends().await
}

/// `audit` starts from the provider `history`, when it is asked to.
fn from_history() -> String {
    let history = "history: { kind: test.bootstrap-provider/scripted }";
    let reads = "audit: { kind: test.reaction/scripted, bootstrap:";
    let providers = format!("bootstrapProviders:\n  {history}\ncontinuousModels:");
    SHOP.replace("continuousModels:", &providers).replace(
        &format!("{reads} none,"),
        &format!("{reads} {{ provider: history }}, autoStart: false,"),
    )
}

#[tokio::test(start_paused = true)]
async fn b3_each_load_has_one_end() -> anyhow::Result<()> {
    let shop = Shop::of(&from_history()).await?;
    let history = shop.script("history");
    history.provide([order("1")]);
    history.fail_next(Hook::Provide, Error::permanent("the history is gone"));
    // The component runs when its load fails.
    let _ = shop.core.start_component("audit").await;
    wait_status(&shop.core, "audit", LifecycleState::Failed).await;
    let ends = || ["success", "error", "cancelled"].map(|it| shop.times("audit", LOAD, it).len());
    assert_eq!(ends(), [0, 1, 0]);

    let provide = history.hold(Hook::Provide);
    shop.core.start_component("audit").await?;
    entered(&provide).await?;
    shop.core.stop_component("audit").await?;
    settle(&shop.core).await?;
    assert_eq!(ends(), [0, 1, 1]);
    provide.release();

    shop.core.start_component("audit").await?;
    shop.idle().await?;
    assert_eq!(ends(), [1, 1, 1]);
    assert_eq!(shop.count("audit", CALLS, &[LOAD]), 3);
    let bootstrap = [IN, ("phase", "bootstrap")];
    assert_eq!(shop.count("audit", CHANGES_PROCESSED, &bootstrap), 1);
    shop.ends().await
}

/// `audit` loads the orders 1 and 2 as of the second record of `orders`, and then gets that one.
#[tokio::test]
async fn b4_a_record_that_the_starting_data_had_is_no_work() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    orders.present_state_as_of(2, ["1", "2"].map(order));
    let audit = "audit: { kind: test.reaction/scripted,";
    let definition = SHOP.replace(&format!("{audit} bootstrap: none,"), audit);
    let shop = Shop::starts(scripts, &definition).await?;
    shop.idle().await?;
    for position in [2, 3] {
        let pushed = orders.push_as_of("out", position, order(&position.to_string()));
        pushed.await.map_err(anyhow::Error::msg)?;
    }
    shop.idle().await?;
    assert_eq!(shop.count("audit", INPUTS, &[IN]), 2);
    let steady = [IN, ("phase", "steady")];
    assert_eq!(shop.count("audit", CHANGES_PROCESSED, &steady), 1);
    assert_eq!(shop.count("audit", CALLS, &[STEP]), 1);
    shop.ends().await
}

// ---- The refused pushes

/// One reason is not reached here: no state store that can fail is under a component of a host
/// (`store`).
#[tokio::test]
async fn f3_a_refused_push_is_counted_with_its_reason() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let orders = shop.script("orders");
    let out = orders.outputs().await.map_err(anyhow::Error::msg)?;
    let none = ("port", "none");
    let count = |port, reason| shop.count("orders", REFUSED, &[port, ("reason", reason)]);

    let fifth = orders.push_as_of("out", 5, order("1")).await;
    fifth.map_err(anyhow::Error::msg)?;
    let fourth = orders.push_as_of("out", 4, order("2")).await;
    fourth.expect_err("4 is before 5");
    assert_eq!(count(OUT, "wrong_position"), 1);

    let state = out.state_to_write();
    let mut of_the_graph = state.map("\0ports.in.transforms[0]");
    let written = of_the_graph.put("1", 1).await;
    written.map_err(anyhow::Error::msg)?;
    let push = out.push("out", order("2")).and_state(state);
    push.await.expect_err("a map of the graph");
    assert_eq!(count(none, "not_storable"), 1);

    shop.core.set_flow("orders", Flow::Off).await?;
    settle(&shop.core).await?;
    let push = out.push("out", order("2"));
    push.await.expect_err("the switch is off");
    assert_eq!(count(OUT, "switched_off"), 1);

    shop.core.set_flow("orders", Flow::On).await?;
    shop.core.stop_component("orders").await?;
    settle(&shop.core).await?;
    let push = out.push("out", order("2"));
    push.await.expect_err("it is stopped");
    assert_eq!(count(OUT, "not_running"), 1);

    assert_eq!(shop.count("orders", REFUSED, &[]), 4);
    assert_eq!(shop.count("orders", OUTPUTS, &[]), 1);
    shop.ends().await
}

#[tokio::test]
async fn c3_a_record_that_does_not_fit_the_schema_is_counted_at_its_port() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let only =
        |label| format!("config: {{ schemas: {{ out: {{ nodes: [{{ label: {label} }}] }} }} }}");
    let definition = SHOP
        .replace(
            "test.source/scripted",
            &format!("test.source/scripted, {}", only("Order")),
        )
        .replace(
            "test.continuous-model/scripted",
            &format!("test.continuous-model/scripted, {}", only("BigOrder")),
        );
    let shop = Shop::starts(scripts, &definition).await?;
    let does_not_fit = [OUT, ("reason", "does_not_fit")];
    let invoice = Change::insert(Node::new("Invoice", "1"));
    let refused = shop.script("orders").push("out", invoice).await;
    refused.expect_err("it is no order");
    assert_eq!(shop.count("orders", REFUSED, &does_not_fit), 1);
    assert_eq!(shop.count("orders", OUTPUTS, &[]), 0);

    // `big-orders` passes the order on as it is, so its step fails.
    shop.sends(order("1")).await?;
    wait_status(&shop.core, "big-orders", LifecycleState::Failed).await;
    assert_eq!(shop.count("big-orders", REFUSED, &does_not_fit), 1);
    assert_eq!(shop.count("big-orders", ERRORS, &[STEP]), 1);
    assert_eq!(shop.metrics.count(REFUSED, &[]), 2);
    shop.ends().await
}

#[tokio::test]
async fn f3_an_unknown_port_is_no_label() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let out = shop.script("orders").outputs().await;
    let out = out.map_err(anyhow::Error::msg)?;
    let push = out.push("customer-4711", order("1"));
    push.await.expect_err("no such port");
    let labels = [("port", "none"), ("reason", "no_such_port")];
    assert_eq!(shop.count("orders", REFUSED, &labels), 1);
    assert_eq!(shop.metrics.count(REFUSED, &[]), 1);
    assert!(!shop.metrics.has_label_value("customer-4711"));
    shop.ends().await
}

// ---- The readers that are behind

/// The labels of an input that reads `out` of `orders`.
fn from_orders(orders: &ComponentId) -> [(&str, &str); 3] {
    [IN, ("from_component_id", orders.as_str()), ("from_port", "out")]
}

#[tokio::test]
async fn s4_a_slow_reader_is_counted_once_until_it_catches_up() -> anyhow::Result<()> {
    let shop = Shop::of(&with_a_small_buffer()).await?;
    let (audit, orders) = (shop.script("audit"), shop.id("orders"));
    for round in 1..=2 {
        let step = audit.hold_step();
        for id in ["1", "2"] {
            let pushed = shop.script("orders").push("out", order(id)).await;
            pushed.map_err(anyhow::Error::msg)?;
        }
        entered(&step).await?;
        assert_eq!(shop.count("audit", SLOW, &from_orders(&orders)), round);
        step.release();
        shop.idle().await?;
    }
    assert_eq!(shop.count("audit", SLOW, &[]), 2);
    assert_eq!(shop.metrics.count(LOST, &[]), 0);
    shop.ends().await
}

#[tokio::test]
async fn s3_a_lost_place_is_counted_once() -> anyhow::Result<()> {
    let shop = Shop::of(&with_a_small_buffer()).await?;
    let (audit, orders) = (shop.script("audit"), shop.id("orders"));
    let step = audit.hold_step();
    shop.sends_five_that_big_orders_keeps_up_with(&step).await?;
    assert_eq!(shop.count("audit", LOST, &from_orders(&orders)), 1);
    assert_eq!(shop.metrics.count(LOST, &[]), 1);
    let too_slow = [STEP, ("error_kind", "too_slow")];
    assert_eq!(shop.count("audit", ERRORS, &too_slow), 1);
    // The step that it was in is dropped.
    assert_eq!(shop.times("audit", STEP, "cancelled").len(), 1);
    assert_eq!(shop.count("audit", INPUTS, &[]), 0);
    shop.ends().await
}

impl Shop {
    /// `audit` is at the first of them.
    async fn sends_five_that_big_orders_keeps_up_with(&self, step: &Gate) -> anyhow::Result<()> {
        for number in 1..=5 {
            let order = order(&number.to_string());
            let pushed = self.script("orders").push("out", order).await;
            pushed.map_err(anyhow::Error::msg)?;
            let waited = self.script("big-orders").wait_records(number).await;
            waited.map_err(anyhow::Error::msg)?;
            if number == 1 {
                entered(step).await?;
            }
        }
        self.idle().await
    }
}

#[tokio::test]
async fn g9_a_place_lost_while_stopped_is_counted_once() -> anyhow::Result<()> {
    let shop = Shop::of(&with_a_small_buffer()).await?;
    let orders = shop.id("orders");
    shop.core.stop_component("audit").await?;
    settle(&shop.core).await?;
    for id in ["1", "2", "3", "4"] {
        shop.sends(order(id)).await?;
    }
    assert_eq!(shop.count("audit", LOST, &from_orders(&orders)), 1);
    assert_eq!(shop.count("audit", ERRORS, &[]), 0);
    let started = shop.core.start_component("audit").await;
    assert!(started.is_err(), "it fails for the loss: {started:?}");
    settle(&shop.core).await?;
    assert_eq!(shop.count("audit", LOST, &[]), 1);
    let too_slow = [STEP, ("error_kind", "too_slow")];
    assert_eq!(shop.count("audit", ERRORS, &too_slow), 1);
    assert_eq!(shop.count("audit", ERRORS, &[]), 1);

    shop.core.start_component("audit").await?;
    settle(&shop.core).await?;
    shop.sends(order("5")).await?;
    assert_eq!(shop.count("audit", LOST, &[]), 1);
    assert_eq!(shop.count("audit", ERRORS, &[]), 1);
    assert_eq!(shop.count("audit", INPUTS, &[]), 1);
    shop.ends().await
}

// ---- The failures

#[tokio::test(start_paused = true)]
async fn s5_a_failure_has_its_kind_and_its_operation() -> anyhow::Result<()> {
    // `run` ends with an error, or with a panic.
    for panics in [false, true] {
        let shop = Shop::of(SHOP).await?;
        let orders = shop.script("orders");
        match panics {
            true => orders.panic_next(Hook::Run),
            false => orders.fail_next(Hook::Run, Error::permanent("no orders")),
        }
        shop.has_failed("orders", "run", "processing").await?;
    }
    let shop = Shop::of(SHOP).await?;
    shop.script("audit").panic_next(Hook::Step);
    shop.sends(order("1")).await?;
    shop.has_failed("audit", "step", "processing").await?;

    let shop = Shop::of(&from_history()).await?;
    let gone = Error::permanent("the history is gone");
    shop.script("history").fail_next(Hook::Provide, gone);
    // The component runs when its load fails.
    let _ = shop.core.start_component("audit").await;
    shop.has_failed("audit", "load", "dependency").await?;

    // The step for its starting data is a part of its load.
    for panics in [false, true] {
        let shop = Shop::of(&from_history()).await?;
        shop.script("history").provide([order("1")]);
        let audit = shop.script("audit");
        match panics {
            true => audit.panic_next(Hook::Step),
            false => audit.fail_next(Hook::Step, Error::permanent("no room for it")),
        }
        let _ = shop.core.start_component("audit").await;
        wait_status(&shop.core, "audit", LifecycleState::Failed).await;
        assert_eq!(shop.times("audit", LOAD, "error").len(), 1);
        shop.has_failed("audit", "load", "processing").await?;
    }
    Ok(())
}

impl Shop {
    /// How often `email` got new settings, how many of them failed, and the times of the hook for
    /// those that it took and for those that it refused.
    fn new_settings(&self) -> (u64, u64, [Vec<f64>; 2]) {
        let calls = self.count("email", CALLS, &[RECONFIGURE]);
        let errors = [RECONFIGURE, ("error_kind", "configuration")];
        let errors = self.count("email", ERRORS, &errors);
        let times = ["success", "error"].map(|it| self.times("email", RECONFIGURE, it));
        (calls, errors, times)
    }

    /// `email` gets this value for the setting that an object takes while it works.
    async fn live_setting(&self, value: &'static str) -> anyhow::Result<()> {
        let change = move |entry: Entry| entry.setting("liveSetting", value);
        self.core.update_component("email", change).await?;
        Ok(())
    }
}

/// An operator reads the same whether the component works or rests when it gets new settings.
#[tokio::test(start_paused = true)]
async fn uf4_new_settings_are_counted_when_the_component_works_too() -> anyhow::Result<()> {
    for works in [true, false] {
        let shop = Shop::of(SHOP).await?;
        let email = shop.script("email");
        if !works {
            shop.core.stop_component("email").await?;
            settle(&shop.core).await?;
        }
        let hook = email.hold(Hook::SettingsChanged);
        shop.live_setting("a").await?;
        entered(&hook).await?;
        tokio::time::sleep(Duration::from_millis(40)).await;
        hook.release();
        settle(&shop.core).await?;
        let taken = vec![0.04];
        assert_eq!(
            shop.new_settings(),
            (1, 0, [taken.clone(), vec![]]),
            "{works}"
        );

        email.fail_next(Hook::SettingsChanged, Error::permanent("not this one"));
        shop.live_setting("b").await?;
        settle(&shop.core).await?;
        wait_status(&shop.core, "email", LifecycleState::Failed).await;
        assert_eq!(shop.new_settings(), (2, 1, [taken, vec![0.0]]), "{works}");
        assert_eq!(shop.metrics.count(ERRORS, &[]), 1, "{works}");
        shop.ends().await?;
    }
    Ok(())
}

/// The component fails, and no hook was called.
#[tokio::test]
async fn uf4_a_setting_without_a_value_is_counted() -> anyhow::Result<()> {
    let kind = "email: { kind: test.reaction/scripted,";
    let setting = "config: { liveSetting: '${env:NO_SUCH_VARIABLE_4711:-a}' },";
    let definition = SHOP.replace(kind, &format!("{kind} {setting}"));
    for works in [true, false] {
        let shop = Shop::of(&definition).await?;
        if !works {
            shop.core.stop_component("email").await?;
            settle(&shop.core).await?;
        }
        shop.live_setting("${env:NO_SUCH_VARIABLE_4711}").await?;
        settle(&shop.core).await?;
        wait_status(&shop.core, "email", LifecycleState::Failed).await;
        assert_eq!(shop.script("email").count(Hook::SettingsChanged), 0);
        assert_eq!(shop.new_settings(), (1, 1, [vec![], vec![]]), "{works}");
        shop.ends().await?;
    }
    Ok(())
}

impl Shop {
    /// How often a hook was called, how often it failed, and its times by their outcome.
    fn hook(&self, name: &str, operation: &str, error_kind: &str) -> (u64, u64, [Vec<f64>; 3]) {
        let operation = ("operation", operation);
        let errors = [operation, ("error_kind", error_kind)];
        let times = |outcome| self.times(name, operation, outcome);
        (
            self.count(name, CALLS, &[operation]),
            self.count(name, ERRORS, &errors),
            ["success", "error", "cancelled"].map(times),
        )
    }
}

/// A stop that has waited for the hook cuts it. The object gets the settings again, at rest.
#[tokio::test(start_paused = true)]
async fn uf4_new_settings_that_a_stop_cuts_are_cancelled() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let hook = shop.script("email").hold(Hook::SettingsChanged);
    shop.live_setting("a").await?;
    entered(&hook).await?;
    let stopped = shop.core.stop_component("email").await;
    stopped.expect_err("it has waited too long");
    settle(&shop.core).await?;
    let (calls, _, [taken, failed, cut]) = shop.hook("email", "reconfigure", "configuration");
    assert_eq!((calls, taken.len(), failed), (2, 1, vec![]));
    assert!(cut.len() == 1 && cut[0] > 1.0, "{cut:?}");
    assert_eq!(shop.metrics.count(ERRORS, &[]), 0);
    shop.ends().await
}

/// It is the one error of the graph. The graph calls a `stop` once more, and that one ends well.
#[tokio::test(start_paused = true)]
async fn a_hook_that_runs_out_of_its_time_is_an_error_of_the_hook() -> anyhow::Result<()> {
    for (hook, works, operation, all_calls) in [
        (Hook::SettingsChanged, false, "reconfigure", 1),
        (Hook::Start, false, "start", 1),
        (Hook::Stop, true, "stop", 2),
    ] {
        let shop = Shop::of(SHOP).await?;
        if !works {
            shop.core.stop_component("email").await?;
            settle(&shop.core).await?;
        }
        let (calls_before, _, _) = shop.hook("email", operation, "timeout");
        let held = shop.script("email").hold(hook);
        // A request gets the error as its answer.
        match hook {
            Hook::Start => drop(shop.core.start_component("email").await),
            Hook::Stop => drop(shop.core.stop_component("email").await),
            _ => shop.live_setting("a").await?,
        }
        settle(&shop.core).await?;
        held.release();
        let (calls, errors, [_, failed, cut]) = shop.hook("email", operation, "timeout");
        let counted = (calls - calls_before, errors, failed.len(), cut.len());
        assert_eq!(counted, (all_calls, 1, 1, 0), "{operation}");
        assert!(failed[0] > 1.0, "{operation}: {failed:?}");
        assert_eq!(shop.metrics.count(ERRORS, &[]), 1, "{operation}");
        shop.ends().await?;
    }
    Ok(())
}

/// It is one error of that hook, whether the component works or rests.
#[tokio::test(start_paused = true)]
async fn a_hook_that_panics_is_an_error_of_the_hook() -> anyhow::Result<()> {
    for (hook, works, operation, error_kind) in [
        (Hook::SettingsChanged, true, "reconfigure", "configuration"),
        (Hook::SettingsChanged, false, "reconfigure", "configuration"),
        (Hook::Start, false, "start", "configuration"),
        (Hook::Stop, true, "stop", "processing"),
    ] {
        let shop = Shop::of(SHOP).await?;
        if !works {
            shop.core.stop_component("email").await?;
            settle(&shop.core).await?;
        }
        shop.script("email").panic_next(hook);
        // A request gets the panic as its answer.
        match hook {
            Hook::Start => drop(shop.core.start_component("email").await),
            Hook::Stop => drop(shop.core.stop_component("email").await),
            _ => shop.live_setting("a").await?,
        }
        settle(&shop.core).await?;
        let (_, errors, [_, failed, cut]) = shop.hook("email", operation, error_kind);
        let counted = (errors, failed, cut);
        assert_eq!(counted, (1, vec![0.0], vec![]), "{operation} {works}");
        assert_eq!(shop.metrics.count(ERRORS, &[]), 1, "{operation} {works}");
        shop.ends().await?;
    }
    Ok(())
}

impl Shop {
    /// The component fails, and that is the one error of the graph.
    async fn has_failed(self, name: &str, operation: &str, kind: &str) -> anyhow::Result<()> {
        wait_status(&self.core, name, LifecycleState::Failed).await;
        let labels = [("operation", operation), ("error_kind", kind)];
        assert_eq!(self.count(name, ERRORS, &labels), 1, "{name}: {labels:?}");
        assert_eq!(self.metrics.count(ERRORS, &[]), 1, "{name}");
        self.ends().await
    }
}

// ---- The gauges

impl Shop {
    /// They are read once a second. The clock of the test stands still while the graph works.
    async fn reads_the_gauges(&self) {
        sleep(Duration::from_millis(1_500)).await;
    }

    /// What the gauge of this component with these labels says.
    fn gauge(&self, name: &str, series: &str, labels: &[(&str, &str)]) -> f64 {
        let id = self.id(name);
        let labels = [&[("component_id", id.as_str())], labels].concat();
        let values = self.metrics.matching(series, &labels);
        assert_eq!(values.len(), 1, "{series} {labels:?}");
        values[0].gauge
    }

    /// What the component does: one of the five gauges is 1, and the others are 0.
    fn does(&self, name: &str) -> String {
        let id = self.id(name);
        let all = self.metrics.all().into_iter();
        let its = all.filter(|(series, labels, _)| {
            series == ACTIVITY && labels["component_id"] == id.as_str()
        });
        let its: Vec<_> = its
            .map(|(_, labels, now)| (labels["activity"].clone(), now.gauge))
            .collect();
        let (does, others): (Vec<_>, Vec<_>) =
            its.into_iter().partition(|(_, gauge)| *gauge == 1.0);
        assert_eq!((does.len(), others.len()), (1, 4), "{does:?} {others:?}");
        assert!(others.iter().all(|(_, gauge)| *gauge == 0.0), "{others:?}");
        does[0].0.clone()
    }
}

#[tokio::test(start_paused = true)]
async fn s7_the_activity_of_a_reader_is_a_gauge() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    let email = shop.script("email");
    let step = email.hold_step();
    let pushed = shop.script("orders").push("out", order("1")).await;
    pushed.map_err(anyhow::Error::msg)?;
    entered(&step).await?;
    shop.reads_the_gauges().await;
    assert_eq!(shop.does("email"), "processing");
    step.release();
    shop.core.stop_component("email").await?;
    shop.reads_the_gauges().await;
    assert_eq!(shop.does("email"), "stopped");

    shop.core.start_component("email").await?;
    email.fail_next(Hook::Step, Error::permanent("no address"));
    shop.sends(order("2")).await?;
    wait_status(&shop.core, "email", LifecycleState::Failed).await;
    shop.reads_the_gauges().await;
    assert_eq!(shop.does("email"), "failed");
    for name in ["orders", "big-orders", "audit"] {
        assert_eq!(shop.does(name), "processing", "{name}");
    }
    shop.ends().await
}

impl Shop {
    /// What `email` does: as its gauge says it, and as `big-orders` can see it.
    async fn email_does(&self) -> anyhow::Result<[String; 2]> {
        self.reads_the_gauges().await;
        let sender = self.core.component_metrics("big-orders").await?;
        let seen = sender.outputs[0].readers[0].activity.to_string();
        Ok([self.does("email"), seen])
    }
}

/// Whatever it has failed in, and as long as its state says so. A stop does not end a refusal of
/// the settings.
#[tokio::test(start_paused = true)]
async fn s7_a_component_that_is_failed_is_shown_so() -> anyhow::Result<()> {
    let (stopped, failed) = (LifecycleState::Stopped, LifecycleState::Failed);
    for (hook, is_late, after_a_stop) in [
        (Hook::Step, false, stopped),
        (Hook::Start, false, stopped),
        (Hook::Start, true, stopped),
        (Hook::SettingsChanged, true, stopped),
        (Hook::SettingsChanged, false, failed),
    ] {
        let shop = Shop::of(SHOP).await?;
        let email = shop.script("email");
        if hook != Hook::Step {
            shop.core.stop_component("email").await?;
            settle(&shop.core).await?;
        }
        let held = is_late.then(|| email.hold(hook));
        if !is_late {
            email.fail_next(hook, Error::permanent("no"));
        }
        match hook {
            Hook::Step => shop.sends(order("1")).await?,
            Hook::Start => drop(shop.core.start_component("email").await),
            _ => shop.live_setting("a").await?,
        }
        settle(&shop.core).await?;
        wait_status(&shop.core, "email", failed).await;
        let case = format!("{hook:?} {is_late}");
        assert_eq!(shop.email_does().await?, ["failed"; 2], "{case}");
        drop(held);
        shop.core.stop_component("email").await?;
        settle(&shop.core).await?;
        wait_status(&shop.core, "email", after_a_stop).await;
        let does = after_a_stop.to_string().to_lowercase();
        assert_eq!(shop.email_does().await?, [&*does; 2], "{case}");
        shop.ends().await?;
    }
    Ok(())
}

/// A gauge that has not changed is not set again.
#[tokio::test(start_paused = true)]
async fn s8_a_resize_shows_in_the_gauge() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    shop.reads_the_gauges().await;
    let port = shop.script("orders").port("out").await;
    let port = port.map_err(anyhow::Error::msg)?;
    port.resize(50).await.map_err(anyhow::Error::msg)?;
    for _ in 0..3 {
        shop.reads_the_gauges().await;
    }
    let orders = shop.id("orders");
    let of_orders = [("component_id", orders.as_str()), OUT];
    let sizes = shop.metrics.gauge_samples(SIZE, &of_orders);
    assert_eq!(sizes, [1_000.0, 50.0]);
    for series in GAUGES {
        let all = shop.metrics.matching(series, &[]).into_iter();
        for samples in all.map(|values| values.gauge_samples) {
            let changes = samples.windows(2).all(|two| two[0] != two[1]);
            assert!(changes, "{series} {samples:?}");
        }
    }
    shop.ends().await
}

/// The usual exporter can drop a series that nobody has set for a while.
#[tokio::test(start_paused = true)]
async fn each_gauge_is_set_again_once_a_minute() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    shop.reads_the_gauges().await;
    let set = || {
        let all = GAUGES.iter().flat_map(|it| shop.metrics.matching(it, &[]));
        let samples = all.map(|gauge| gauge.gauge_samples.len());
        samples.collect::<Vec<_>>()
    };
    let before = set();
    sleep(Duration::from_secs(60)).await;
    let once_more = before.iter().map(|samples| samples + 1);
    assert_eq!(set(), once_more.collect::<Vec<_>>());
    shop.ends().await
}

/// S3: the loss is counted in a series of its own, and the component has failed.
#[tokio::test(start_paused = true)]
async fn s3_a_reader_without_a_place_is_behind_by_nothing() -> anyhow::Result<()> {
    let shop = Shop::of(&with_a_small_buffer()).await?;
    let orders = shop.id("orders");
    let step = shop.script("audit").hold_step();
    for (number, behind) in [("1", 1.0), ("2", 2.0), ("3", 0.0)] {
        let pushed = shop.script("orders").push("out", order(number)).await;
        pushed.map_err(anyhow::Error::msg)?;
        shop.reads_the_gauges().await;
        assert_eq!(shop.gauge("audit", BEHIND, &from_orders(&orders)), behind);
    }
    assert_eq!(shop.does("audit"), "failed");
    assert_eq!(shop.count("audit", LOST, &from_orders(&orders)), 1);
    step.release();
    shop.ends().await
}

/// `audit` is stopped and two orders behind when it is removed. Every handle of its series goes, so
/// nothing of the graph remembers it.
#[tokio::test(start_paused = true)]
async fn a_component_that_leaves_has_no_value_left() -> anyhow::Result<()> {
    let handles = Arc::new(Mutex::new(0_i64));
    let counts = handles.clone();
    let counts = move |counting: Counting<'_>| {
        *counts.lock().expect("no panic") += match counting {
            Counting::Begins => 1,
            Counting::OneMore(_) => 0,
            Counting::Ends => -1,
        };
    };
    let (without_audit, _) = SHOP.split_once("  audit:").expect("the last component");
    let shop = Shop::telling(without_audit, counts).await?;
    let handles = || *handles.lock().expect("no panic");
    shop.sends(order("1")).await?;
    shop.reads_the_gauges().await;
    let before = handles();
    shop.core.apply(yaml(SHOP)?).await?;
    settle(&shop.core).await?;
    shop.core.stop_component("audit").await?;
    for id in ["2", "3"] {
        shop.sends(order(id)).await?;
    }
    shop.reads_the_gauges().await;
    let (orders, audit) = (shop.id("orders"), shop.id("audit"));
    assert_eq!(shop.does("audit"), "stopped");
    assert_eq!(shop.gauge("audit", BEHIND, &from_orders(&orders)), 2.0);
    assert_eq!(shop.gauge("orders", HELD, &[OUT]), 2.0);

    shop.core.remove_component("audit").await?;
    settle(&shop.core).await?;
    shop.reads_the_gauges().await;
    let gauges_of_audit = || {
        let all = shop.metrics.all().into_iter();
        let its = all.filter(|(series, labels, _)| {
            GAUGES.contains(&series.as_str()) && labels["component_id"] == audit.as_str()
        });
        its.map(|(.., now)| now.gauge_samples).collect::<Vec<_>>()
    };
    let samples = gauges_of_audit();
    // What it does, and how far it is behind.
    assert_eq!(samples.len(), 5 + 1);
    let are_0 = samples.iter().all(|samples| samples.last() == Some(&0.0));
    assert!(are_0, "{samples:?}");
    assert_eq!(shop.gauge("orders", HELD, &[OUT]), 0.0);
    assert_eq!(handles(), before, "a series of `audit` is kept");
    sleep(Duration::from_secs(10)).await;
    assert_eq!(gauges_of_audit(), samples);
    shop.ends().await
}

/// `audit` reads the port `small` of `big-orders`. Then that port goes, and `audit` reads `orders`.
#[tokio::test(start_paused = true)]
async fn a_port_and_a_connection_that_leave_have_no_value_left() -> anyhow::Result<()> {
    let definition = |outputs: &str, input: &str| {
        let model = "kind: test.continuous-model/scripted,";
        let audit = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: ";
        SHOP.replace(
            model,
            &format!("{model} config: {{ outputs: [{outputs}] }},"),
        )
        .replace("[big-orders]", "[{ from: big-orders, port: out }]")
        .replace(&format!("{audit}[orders]"), &format!("{audit}[{input}]"))
    };
    let before = definition("out, small", "{ from: big-orders, port: small }");
    let shop = Shop::of(&before).await?;
    shop.core.stop_component("audit").await?;
    let one: Changes = order("a").into();
    shop.script("big-orders")
        .sends("small", move |_| one.clone());
    shop.sends(order("1")).await?;
    shop.reads_the_gauges().await;
    let big_orders = shop.id("big-orders");
    let small = ("port", "small");
    let of_small = [IN, ("from_component_id", big_orders.as_str()), ("from_port", "small")];
    assert_eq!(shop.gauge("big-orders", SIZE, &[small]), 1_000.0);
    assert_eq!(shop.gauge("big-orders", HELD, &[small]), 1.0);
    assert_eq!(shop.gauge("audit", BEHIND, &of_small), 1.0);

    shop.core.apply(yaml(&definition("out", "orders"))?).await?;
    settle(&shop.core).await?;
    shop.sends(order("2")).await?;
    shop.reads_the_gauges().await;
    assert_eq!(shop.gauge("big-orders", SIZE, &[small]), 0.0);
    assert_eq!(shop.gauge("big-orders", HELD, &[small]), 0.0);
    assert_eq!(shop.gauge("audit", BEHIND, &of_small), 0.0);
    assert_eq!(shop.gauge("big-orders", SIZE, &[OUT]), 1_000.0);
    shop.ends().await
}

/// `email` is removed, and a component of another kind gets its name and its id before the gauges are
/// read again.
#[tokio::test(start_paused = true)]
async fn an_id_that_gets_another_kind_has_other_gauges() -> anyhow::Result<()> {
    let chosen = "version: 1\ninstance: { allowExternalComponentIds: true }";
    let definition = SHOP.replace("version: 1", chosen);
    let shop = Shop::of(&definition).await?;
    shop.reads_the_gauges().await;
    let id = shop.id("email");
    let works = |kind| {
        let labels = [
            ("component_id", id.as_str()),
            ("component_kind", kind),
            ("activity", "processing"),
        ];
        let values = shop.metrics.matching(ACTIVITY, &labels);
        values.iter().map(|now| now.gauge).collect::<Vec<_>>()
    };
    let (scripted, letter) = ("test.reaction/scripted", "example.reaction/letter");
    assert_eq!((works(scripted), works(letter)), (vec![1.0], vec![]));
    shop.core.remove_component("email").await?;
    let named = format!("email: {{ id: {id}, kind: {letter},");
    let other = definition.replace(&format!("email: {{ kind: {scripted},"), &named);
    shop.core.apply(yaml(&other)?).await?;
    settle(&shop.core).await?;
    shop.reads_the_gauges().await;
    assert_eq!((works(scripted), works(letter)), (vec![0.0], vec![1.0]));
    shop.ends().await
}

/// Each gauge has 0 when the graph has ended, and the recorder hears nothing more.
#[tokio::test(start_paused = true)]
async fn no_gauge_is_set_after_the_end() -> anyhow::Result<()> {
    for is_shut_down in [true, false] {
        let heard = Arc::new(AtomicUsize::new(0));
        let hears = heard.clone();
        let hears = move |_: Counting<'_>| {
            hears.fetch_add(1, SeqCst);
        };
        let shop = Shop::telling(SHOP, hears).await?;
        shop.core.stop_component("audit").await?;
        shop.sends(order("1")).await?;
        shop.reads_the_gauges().await;
        let metrics = shop.metrics.clone();
        let are_0 = || {
            let mut values = GAUGES
                .iter()
                .flat_map(|series| metrics.matching(series, &[]));
            values.all(|now| now.gauge == 0.0)
        };
        assert!(!are_0());
        let _still_there = match is_shut_down {
            true => {
                in_time("the shutdown", shop.core.shutdown()).await.result?;
                assert!(are_0());
                Some(shop)
            }
            false => {
                drop(shop);
                metrics.wait_for(are_0).await;
                // The other tasks of the graph end too.
                sleep(Duration::from_secs(1)).await;
                None
            }
        };
        let until_then = heard.load(SeqCst);
        sleep(Duration::from_secs(10)).await;
        assert_eq!(heard.load(SeqCst), until_then, "{is_shut_down}");
    }
    Ok(())
}

// ---- The graph goes on, whatever becomes of the metrics

/// A second is over and nothing has happened. The task of the gauges would ask for the time.
#[tokio::test(start_paused = true)]
async fn nobody_looks_at_a_graph_at_rest_when_telemetry_is_off() -> anyhow::Result<()> {
    for (profile, looks) in [(TelemetryProfile::Basic, true), (TelemetryProfile::Off, false)] {
        let asked = Arc::new(AtomicUsize::new(0));
        let asks = asked.clone();
        let clock = move || {
            asks.fetch_add(1, SeqCst);
            GraphTime::from_millis(0)
        };
        let metrics = MetricRegistrationContext::new(
            Arc::new(RecordingMetrics::default()),
            RegistrationLimits::default(),
        )?;
        let settings = TelemetrySettings::new(profile).with_tracing(false);
        let telemetry = TelemetryOptions::new(settings).with_metric_context(metrics);
        let core = builder(&Scripts::new(), SHOP)
            .with_telemetry(telemetry)
            .with_graph_clock(Arc::new(clock));
        let core = core.build().await?;
        core.start().await?;
        settle(&core).await?;
        let before = asked.load(SeqCst);
        sleep(Duration::from_secs(10)).await;
        assert_eq!(asked.load(SeqCst) > before, looks, "{profile:?}");
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn nothing_is_registered_when_telemetry_is_off() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let context = MetricRegistrationContext::new(Arc::new(metrics.clone()), Default::default())?;
    let off = TelemetryOptions::new(TelemetrySettings::new(TelemetryProfile::Off));
    let off = off.with_metric_context(context.clone());
    let shop = Shop::with(Scripts::new(), SHOP, metrics, off).await?;
    let orders = shop.script("orders");
    for number in 0..100 {
        let pushed = orders.push("out", order(&number.to_string())).await;
        pushed.map_err(anyhow::Error::msg)?;
    }
    shop.idle().await?;
    shop.reads_the_gauges().await;
    assert_eq!(shop.script("email").records().len(), 100);
    assert!(shop.metrics.is_empty());
    assert_eq!(context.registrations().counts()?, (0, 0));
    shop.ends().await
}

impl Shop {
    /// A graph that runs, whose recorder does this beside its counting.
    async fn telling(
        definition: &str,
        hears: impl Fn(Counting<'_>) + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        let recorder = Telling {
            metrics: RecordingMetrics::default(),
            hears: Arc::new(hears),
        };
        let metrics = recorder.metrics.clone();
        let telemetry = telemetry(recorder, 16_384)?;
        Self::with(Scripts::new(), definition, metrics, telemetry).await
    }
}

/// Whatever counts here holds no lock of the graph, also when a series is new.
#[tokio::test]
async fn a_recorder_that_asks_the_graph_does_not_hang() -> anyhow::Result<()> {
    let (graph, answers) = (Arc::new(Mutex::new(None)), Arc::new(AtomicUsize::new(0)));
    let (asked, counted) = (graph.clone(), answers.clone());
    let asks = move |_: Counting<'_>| {
        let graph: Option<DrasiLib> = asked.lock().expect("no panic").clone();
        if let Some(graph) = graph {
            let counts = graph.progress_metrics().expect("the counts");
            counted.fetch_add(counts.len(), SeqCst);
        }
    };
    let shop = Shop::telling(&with_a_small_buffer(), asks).await?;
    *graph.lock().expect("no panic") = Some(shop.core.clone());
    let email = shop.script("email");
    email.fail_next(Hook::Step, Error::retryable("no mail server"));
    let step = shop.script("audit").hold_step();
    shop.sends_five_that_big_orders_keeps_up_with(&step).await?;
    shop.has_done("email", 5).await?;
    assert_eq!(shop.count("email", INPUTS, &[IN]), 5);
    assert_eq!(shop.count("email", ERRORS, &[]), 1);
    assert_eq!(shop.count("audit", LOST, &[]), 1);
    // Four components in each answer, and a step has three adds or more.
    let answers = answers.load(SeqCst);
    assert!(answers >= 4 * 3 * 10, "{answers}");
    *graph.lock().expect("no panic") = None;
    shop.ends().await
}

/// The same when it hears of a gauge.
#[tokio::test(start_paused = true)]
async fn a_recorder_that_asks_the_graph_at_a_gauge_does_not_hang() -> anyhow::Result<()> {
    let (graph, answers) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
    let (asked, answered) = (graph.clone(), answers.clone());
    let asks = move |counting: Counting<'_>| {
        let Counting::OneMore(name) = counting else {
            return;
        };
        let graph: Option<DrasiLib> = asked.lock().expect("no panic").clone();
        if let Some(graph) = graph {
            let counts = graph.progress_metrics().expect("the counts");
            let mut answers = answered.lock().expect("no panic");
            answers.push((name.to_owned(), counts.len()));
        }
    };
    let shop = Shop::telling(SHOP, asks).await?;
    *graph.lock().expect("no panic") = Some(shop.core.clone());
    let step = shop.script("email").hold_step();
    shop.script("orders")
        .push("out", order("1"))
        .await
        .map_err(anyhow::Error::msg)?;
    entered(&step).await?;
    shop.reads_the_gauges().await;
    shop.core.stop_component("audit").await?;
    shop.reads_the_gauges().await;
    *graph.lock().expect("no panic") = None;
    let answers = answers.lock().expect("no panic").clone();
    for gauge in [ACTIVITY, HELD, BEHIND, "drasi.component.up"] {
        let asked = answers.contains(&(gauge.to_owned(), 4));
        assert!(asked, "{gauge}");
    }
    step.release();
    shop.ends().await
}

/// It panics at each record and at each failure of a step. The log says it once.
#[tokio::test]
async fn a_recorder_that_panics_at_the_data_stops_no_component() -> anyhow::Result<()> {
    let lines = Lines::default();
    let log = tracing_subscriber::registry().with(lines.clone());
    let _guard = tracing::subscriber::set_default(log);
    let panics = |counting: Counting<'_>| {
        let of_data = [INPUTS, OUTPUTS, ERRORS];
        if matches!(counting, Counting::OneMore(name) if of_data.contains(&name)) {
            panic!("the recorder of the test");
        }
    };
    let shop = Shop::telling(SHOP, panics).await?;
    let email = shop.script("email");
    email.fail_next(Hook::Step, Error::retryable("no mail server"));
    for id in ["1", "2"] {
        shop.sends(order(id)).await?;
    }
    shop.has_done("email", 2).await?;
    assert_eq!(shop.count("email", INPUTS, &[IN]), 2);
    assert_eq!(shop.count("email", ERRORS, &[STEP]), 1);
    assert_eq!(lines.with("The recorder of the metrics has panicked"), 1);
    shop.ends().await
}

/// It panics when it is asked for a handle, when one counts, or when one goes. The components get
/// other objects meanwhile, rest, and leave.
#[tokio::test]
async fn a_recorder_that_panics_stops_no_component() -> anyhow::Result<()> {
    let panics: [fn(&Counting<'_>) -> bool; 3] = [
        |it| matches!(it, Counting::Begins),
        |it| matches!(it, Counting::OneMore(_)),
        |it| matches!(it, Counting::Ends),
    ];
    for (number, panics) in panics.into_iter().enumerate() {
        let hears = move |it: Counting<'_>| assert!(!panics(&it), "the recorder of the test");
        let shop = Shop::telling(SHOP, hears).await?;
        let core = &shop.core;
        shop.sends(order("1")).await?;
        for (setting, objects) in [("setting", 2), ("liveSetting", 2), ("keptSetting", 3)] {
            let change = move |entry: Entry| entry.setting(setting, 2);
            core.update_component("audit", change).await?;
            settle(core).await?;
            assert_eq!(shop.script("audit").objects().len(), objects, "{number}");
        }
        core.stop_component("email").await?;
        core.start_component("email").await?;
        shop.sends(order("2")).await?;
        assert_eq!(shop.script("audit").records().len(), 2, "{number}");
        core.remove_component("audit").await?;
        settle(core).await?;
        shop.sends(order("3")).await?;
        assert_eq!(shop.script("email").records().len(), 3, "{number}");
        for name in ["orders", "big-orders", "email"] {
            let state = core.component(name).await?.state;
            assert_eq!(state, LifecycleState::Running, "{number}: {name}");
        }
        shop.ends().await?;
    }
    Ok(())
}

/// The lines that were logged on this thread.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> Layer<S> for Lines {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        self.0.lock().expect("no panic").push(message.0);
    }
}

impl Lines {
    /// How many of them have this text.
    fn with(&self, text: &str) -> usize {
        let lines = self.0.lock().expect("no panic");
        lines.iter().filter(|line| line.contains(text)).count()
    }
}

#[tokio::test]
async fn a_full_registry_stops_no_component() -> anyhow::Result<()> {
    let (metrics, lines) = (RecordingMetrics::default(), Lines::default());
    // The tasks of the graph run on the thread of the test.
    let log = tracing_subscriber::registry().with(lines.clone());
    let _guard = tracing::subscriber::set_default(log);
    let few = telemetry(metrics.clone(), 3)?;
    let shop = Shop::with(Scripts::new(), SHOP, metrics, few).await?;
    shop.sends(order("1")).await?;
    shop.core.stop_component("audit").await?;
    shop.core.start_component("audit").await?;
    shop.sends(order("2")).await?;
    assert_eq!(shop.script("email").records().len(), 2);
    assert_eq!(shop.script("audit").records().len(), 2);
    assert_eq!(lines.with("metric series"), 1);
    shop.ends().await
}

/// A reaction of another kind than `email`. It takes each record.
struct Letter;

#[derive(Settings)]
struct NoSettings {}

#[component("example/letter")]
impl Reaction for Letter {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

/// It is another component under the same name, with an id of its own.
#[tokio::test]
async fn a_component_with_another_kind_has_its_own_series() -> anyhow::Result<()> {
    let shop = Shop::of(SHOP).await?;
    shop.sends(order("1")).await?;
    let before = shop.id("email");
    let letter = SHOP.replace(
        "email: { kind: test.reaction/scripted,",
        "email: { kind: example.reaction/letter,",
    );
    shop.core.apply(yaml(&letter)?).await?;
    settle(&shop.core).await?;
    for id in ["2", "3"] {
        shop.sends(order(id)).await?;
    }
    let now = shop.id("email");
    let count = |id, kind| shop.count_of(id, INPUTS, &[IN, ("component_kind", kind)]);
    assert_eq!(count(&before, "test.reaction/scripted"), 1);
    assert_eq!(count(&now, "example.reaction/letter"), 2);
    let of_email = shop
        .metrics
        .count(INPUTS, &[("component_role", "reaction")]);
    assert_eq!(of_email, 3 + shop.count("audit", INPUTS, &[]));
    shop.ends().await
}

/// A task of `orders` has kept its outputs, and with them the runner. That keeps neither the
/// names of the components nor the counting.
#[tokio::test]
async fn a_push_after_the_end_of_the_graph_is_not_counted() -> anyhow::Result<()> {
    for is_shut_down in [true, false] {
        let shop = Shop::of(SHOP).await?;
        let out = shop.script("orders").outputs().await;
        let out = out.map_err(anyhow::Error::msg)?;
        shop.sends(order("1")).await?;
        let metrics = shop.metrics.clone();
        let _still_there = match is_shut_down {
            true => {
                in_time("the shutdown", shop.core.shutdown()).await.result?;
                Some(shop)
            }
            false => {
                drop(shop);
                None
            }
        };
        let names = || metrics.matching("drasi.component.info", &[]);
        let are_gone = || names().iter().all(|name| name.gauge == 0.0);
        metrics.wait_for(are_gone).await;
        let push = out.push("out", order("2"));
        push.await.expect_err("the graph has ended");
        assert_eq!(metrics.count(OUTPUTS, &[]), 2, "{is_shut_down}");
        assert_eq!(metrics.count(REFUSED, &[]), 0, "{is_shut_down}");
    }
    Ok(())
}
