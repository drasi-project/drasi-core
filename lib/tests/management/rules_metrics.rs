// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the graph counts at the ports of a component (S4, S7 to S9 of
//! `lib/spec/rules/computation-graph.md`), through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous model `big-orders` and the
//! reaction `audit` that read it, and the reaction `email` that reads `big-orders`.

use std::time::Duration;

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    status::{
        Activity, ComponentFilter, ComponentMetrics, InputMetrics, OutputMetrics, Problem, Reader,
    },
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Script, ScriptedBootstrapProvider, Scripts};

use crate::support::{
    scripted_instance::{builder, entered, in_time, settle, started},
    wait_status,
};

/// The buffer of `orders` holds `buffer` records.
fn shop(buffer: usize) -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted, ports: {{ out: {{ buffer: {buffer} }} }} }}
continuousModels:
  big-orders: {{ kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }}
reactions:
  audit: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }}
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
"
    )
}

async fn push(orders: &Script, port: &str, id: &str) -> anyhow::Result<()> {
    let pushed = orders.push(port, Change::insert(Node::new("Order", id)));
    pushed.await.map_err(anyhow::Error::msg)
}

async fn records(script: &Script, records: usize) -> anyhow::Result<()> {
    let waited = script.wait_records(records).await;
    waited.map(drop).map_err(anyhow::Error::msg)
}

/// The one OUT port of a component.
async fn out(core: &DrasiLib, name: &str) -> anyhow::Result<OutputMetrics> {
    let mut outputs = core.component_metrics(name).await?.outputs;
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    Ok(outputs.remove(0))
}

/// The one input of a component.
async fn input(core: &DrasiLib, name: &str) -> anyhow::Result<InputMetrics> {
    let mut inputs = core.component_metrics(name).await?.inputs;
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    Ok(inputs.remove(0))
}

/// The reader `name` of the one OUT port of `sender`.
async fn reader(core: &DrasiLib, sender: &str, name: &str) -> anyhow::Result<Reader> {
    let port = out(core, sender).await?;
    let found = port.readers.iter().find(|reader| reader.name == name);
    found
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("no reader {name}: {port:?}"))
}

/// All that is said of a reader but its rate, which changes with the time.
fn without_rate(readers: &[Reader]) -> Vec<(&str, &str, usize, bool, Activity)> {
    let readers = readers.iter();
    readers
        .map(|it| {
            let (name, port) = (it.name.as_str(), it.port.as_str());
            (name, port, it.behind, it.slow, it.activity)
        })
        .collect()
}

fn named(name: &str, from: &str, from_port: Option<&str>, position: Option<u64>) -> InputMetrics {
    InputMetrics {
        name: name.to_owned(),
        from: from.to_owned(),
        from_port: from_port.map(str::to_owned),
        position,
    }
}

/// `big-orders` is in its second step and `audit` in its fourth, so the steps before are
/// done and nothing moves while the counts are read.
#[tokio::test]
async fn s7_the_counts_name_each_reader_its_place_and_what_it_does() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = shop(10)
        .replace(
            "ports: { out",
            "config: { outputs: [out, refunds] }, ports: { out",
        )
        .replace(
            "inputs: [orders] }",
            "inputs: [{ from: orders, port: out }] }",
        )
        .replace(
            "inputs: [big-orders] }",
            "inputs: [{ from: orders, port: refunds }] }",
        );
    let core = started(&scripts, &text).await?;
    let [orders, big, audit] = ["orders", "big-orders", "audit"].map(|name| scripts.script(name));
    push(&orders, "out", "1").await?;
    records(&big, 1).await?;
    let second = big.hold_step();
    push(&orders, "out", "2").await?;
    push(&orders, "out", "3").await?;
    records(&audit, 3).await?;
    let fourth = audit.hold_step();
    push(&orders, "out", "4").await?;
    entered(&second).await?;
    entered(&fourth).await?;

    let metrics = core.component_metrics("orders").await?;
    let info = core.component("orders").await?;
    assert_eq!((&metrics.id, &metrics.name), (&info.id, &info.name));
    assert_eq!(metrics.inputs, []);
    let [sent, refunds] = metrics.outputs.as_slice() else {
        panic!("two OUT ports: {metrics:?}");
    };
    assert_eq!(
        (sent.name.as_str(), refunds.name.as_str()),
        ("out", "refunds")
    );
    assert_eq!((sent.sent, sent.held, sent.size), (4, 3, 10));
    assert_eq!((refunds.sent, refunds.held), (0, 0));
    let mut readers = without_rate(&sent.readers);
    readers.sort_by_key(|reader| reader.0);
    let works = Activity::Processing;
    assert_eq!(
        readers,
        [("audit", "in", 1, false, works), ("big-orders", "in", 3, false, works)]
    );
    assert_eq!(
        without_rate(&refunds.readers),
        [("email", "in", 0, false, works)]
    );

    // Each reader says the same of itself.
    let from = Some("out");
    assert_eq!(
        input(&core, "audit").await?,
        named("in", "orders", from, Some(3))
    );
    assert_eq!(
        input(&core, "big-orders").await?,
        named("in", "orders", from, Some(1))
    );
    assert_eq!(out(&core, "big-orders").await?.sent, 1);

    // The component has the readers of its ports, in the order of the ports.
    let of_ports: Vec<_> = metrics
        .outputs
        .iter()
        .flat_map(|it| it.readers.clone())
        .collect();
    assert_eq!(without_rate(&info.readers), without_rate(&of_ports));

    // The value can be written and read, with the names of a definition.
    let written = serde_json::to_value(&metrics)?;
    let reader = &written["outputs"][1]["readers"][0];
    assert_eq!(reader["recordsPerSecond"], 0.0);
    assert_eq!(reader["activity"], "processing");
    assert_eq!(
        serde_json::from_value::<ComponentMetrics>(written)?,
        metrics
    );
    second.release();
    fourth.release();
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// A stop is followed by the readers in turns of their own (S1), so this waits for them.
async fn waits_for_its_sender(core: &DrasiLib, sender: &str, name: &str) -> anyhow::Result<()> {
    in_time("the wait of the reader", async {
        while reader(core, sender, name).await?.activity != Activity::WaitingForSender {
            tokio::task::yield_now().await;
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn s7_a_reader_that_waits_or_is_stopped_says_so() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &shop(1)).await?;
    in_time("the stop of audit", core.stop_component("audit")).await?;
    push(&scripts.script("orders"), "out", "1").await?;
    records(&scripts.script("email"), 1).await?;
    // It holds the oldest record of a full buffer, and is not called slow (S4).
    let stopped = reader(&core, "orders", "audit").await?;
    assert_eq!((stopped.behind, stopped.slow), (1, false));
    assert_eq!(stopped.activity, Activity::Stopped);
    assert_eq!(stopped.activity.to_string(), "stopped");
    assert_eq!(input(&core, "audit").await?.position, Some(0));

    in_time("the stop of orders", core.stop_component("orders")).await?;
    waits_for_its_sender(&core, "orders", "big-orders").await?;
    waits_for_its_sender(&core, "big-orders", "email").await?;
    let waiting = reader(&core, "orders", "big-orders").await?;
    assert_eq!((waiting.behind, waiting.slow), (0, false));
    assert_eq!(waiting.activity.to_string(), "waiting for a sender");
    // The counts of a component that is stopped stay.
    assert_eq!(out(&core, "orders").await?.sent, 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The clock of the graph goes forward by this much at once.
async fn time_goes_on(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

/// The Graph Time also follows the clock of the system, so the time between two lines of
/// the test is not exact: the rate has an upper bound here. Its exact value is in the
/// tests of `graph-runner` (`rate.rs`).
#[tokio::test]
async fn s7_the_rate_of_a_reader_is_its_records_a_second() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &shop(10)).await?;
    let [orders, big, audit] = ["orders", "big-orders", "audit"].map(|name| scripts.script(name));
    let first = big.hold_step();
    for id in ["1", "2", "3", "4", "5"] {
        push(&orders, "out", id).await?;
    }
    records(&audit, 5).await?;
    time_goes_on(4).await;
    push(&orders, "out", "6").await?;
    records(&audit, 6).await?;
    let seventh = audit.hold_step();
    push(&orders, "out", "7").await?;
    entered(&seventh).await?;
    entered(&first).await?;

    // Six records in five seconds or more.
    let rate = reader(&core, "orders", "audit").await?.records_per_second;
    assert!(rate > 0.0 && rate <= 1.2, "{rate}");
    // `big-orders` has not processed one.
    let rate = reader(&core, "orders", "big-orders")
        .await?
        .records_per_second;
    assert_eq!(rate, 0.0);

    time_goes_on(20).await;
    let rate = reader(&core, "orders", "audit").await?.records_per_second;
    assert_eq!(rate, 0.0);
    first.release();
    seventh.release();
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn s4_a_slow_reader_shows_in_the_counts_before_it_falls_off() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &shop(2)).await?;
    let [orders, big, audit] = ["orders", "big-orders", "audit"].map(|name| scripts.script(name));
    let held = audit.hold_step();
    push(&orders, "out", "1").await?;
    entered(&held).await?;
    records(&big, 1).await?;
    // It has not processed the oldest record, and the buffer has room.
    assert!(!reader(&core, "orders", "audit").await?.slow);
    push(&orders, "out", "2").await?;
    records(&big, 2).await?;
    let port = out(&core, "orders").await?;
    assert_eq!((port.held, port.size), (2, 2));
    let slow = reader(&core, "orders", "audit").await?;
    assert_eq!((slow.behind, slow.slow), (2, true));
    assert_eq!(slow.activity, Activity::Processing);
    assert_eq!(core.needs_fixing().await?, []);

    push(&orders, "out", "3").await?;
    held.release();
    wait_status(&core, "audit", LifecycleState::Failed).await;
    settle(&core).await?;
    let lost = reader(&core, "orders", "audit").await?;
    assert_eq!((lost.slow, lost.activity), (false, Activity::Failed));
    assert_eq!(input(&core, "audit").await?.position, None);
    let causes = core.needs_fixing().await?;
    let [cause] = causes.as_slice() else {
        panic!("one reader was too slow: {causes:?}");
    };
    assert_eq!(cause.component, "audit");
    let Problem::TooSlow { inputs } = &cause.problem else {
        panic!("{cause:?}");
    };
    assert_eq!(inputs[0].from, "orders");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn s9_a_resize_shows_in_the_counts() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &shop(1)).await?;
    let [orders, audit] = ["orders", "audit"].map(|name| scripts.script(name));
    let port = orders.port("out").await.map_err(anyhow::Error::msg)?;
    let held = audit.hold_step();
    push(&orders, "out", "1").await?;
    entered(&held).await?;
    assert!(port.would_lose_a_reader());
    port.resize(3).await.map_err(anyhow::Error::msg)?;
    let counts = out(&core, "orders").await?;
    assert_eq!((counts.held, counts.size), (1, 3));
    push(&orders, "out", "2").await?;
    let counts = out(&core, "orders").await?;
    assert_eq!((counts.sent, counts.held, counts.size), (2, 2, 3));
    assert_eq!(reader(&core, "orders", "audit").await?.behind, 2);

    port.resize(2).await.map_err(anyhow::Error::msg)?;
    let counts = out(&core, "orders").await?;
    assert_eq!((counts.sent, counts.held, counts.size), (2, 2, 2));

    // S8: the oldest record goes, and `audit` has not processed it.
    port.resize(1).await.map_err(anyhow::Error::msg)?;
    let counts = out(&core, "orders").await?;
    assert_eq!((counts.sent, counts.size), (2, 1));
    assert!(counts.held <= 1, "{counts:?}");
    assert_eq!(input(&core, "audit").await?.position, None);
    held.release();
    wait_status(&core, "audit", LifecycleState::Failed).await;
    settle(&core).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// `orders` is built and not started. `rush-orders` waits for a source that is not in the
/// graph, and `returns` for a port that `orders` does not have.
const WAITS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted, autoStart: false }
continuousModels:
  rush-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [web-shop] }
  returns:
    { kind: test.continuous-model/scripted, config: { inputs: [a, b] }, bootstrap: none,
      inputs: [{ from: orders, port: refunds, toPort: b }, { from: orders, toPort: a }] }
";

#[tokio::test]
async fn k1_the_counts_of_a_component_that_does_not_run() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), WAITS).await?;
    let orders = out(&core, "orders").await?;
    assert_eq!(
        (orders.name.as_str(), orders.sent, orders.held),
        ("out", 0, 0)
    );
    assert_eq!(orders.size, 1000);

    let rush = core.component_metrics("rush-orders").await?;
    assert_eq!(rush.inputs, [named("in", "web-shop", None, None)]);
    assert_eq!(rush.outputs.len(), 1);
    assert_eq!(rush.outputs[0].readers, []);

    let returns = core.component_metrics("returns").await?;
    let waiting = named("b", "orders", Some("refunds"), None);
    assert_eq!(
        returns.inputs,
        [named("a", "orders", Some("out"), None), waiting]
    );

    let unknown = core.component_metrics("web-shop").await;
    assert!(
        matches!(&unknown, Err(DrasiError::NotFound { name }) if name == "web-shop"),
        "{unknown:?}"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn progress_metrics_has_every_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let provided = shop(10).replace(
        "bootstrap: none, inputs: [big-orders]",
        "bootstrap: { provider: history }, inputs: [big-orders]",
    )
        + "bootstrapProviders:\n  history: { kind: test.bootstrap-provider/scripted }\n";
    let core = builder(&scripts, &provided)
        .with_component::<ScriptedBootstrapProvider>()
        .build()
        .await?;
    // Also before the start of the instance.
    assert_eq!(core.progress_metrics()?.len(), 4);
    core.start().await?;
    settle(&core).await?;

    let mut all = core.progress_metrics()?;
    all.sort_by(|a, b| a.name.cmp(&b.name));
    let mut names: Vec<_> = core.components(ComponentFilter::all()).await?;
    names.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = names.into_iter().map(|it| it.name).collect();
    assert_eq!(names, ["audit", "big-orders", "email", "orders"]);
    assert_eq!(
        all.iter().map(|it| &it.name).collect::<Vec<_>>(),
        names.iter().collect::<Vec<_>>()
    );
    for metrics in &all {
        assert_eq!(*metrics, core.component_metrics(&metrics.name).await?);
    }
    // A provider is no component of this list, and no sender (A10).
    assert_eq!(input(&core, "email").await?.from, "big-orders");
    in_time("the shutdown", core.shutdown()).await.result?;
    assert!(matches!(core.progress_metrics(), Err(DrasiError::ShutDown)));
    Ok(())
}
