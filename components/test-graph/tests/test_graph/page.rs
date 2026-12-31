// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The examples of section 2.2 of the page of call sites that run in a graph that logs
//! nothing.

use drasi_test_graph::prelude::*;

use crate::{
    components::{AtLeast, Counter},
    order, state,
};

#[tokio::test]
async fn passes_on_big_orders() -> Result<()> {
    let graph = TestGraph::of::<AtLeast>(json!({ "property": "total", "min": 100.0 })).await?;

    graph.send("in", order("1", 250)).await?;
    graph.send("in", order("2", 20)).await?;
    graph.settled().await?;

    assert_eq!(graph.sent("out"), [order("1", 250), Change::delete("2")]);
    Ok(())
}

/// The example of the page without `.logged()` and `restart()`.
#[tokio::test]
async fn counts_and_goes_on_after_a_stop() -> Result<()> {
    let graph = TestGraph::of::<Counter>(json!({ "everyMs": 1 })).await?;

    graph.wait_for("orders", 3).await?; // three records
    graph.core().stop_component("under-test").await?;
    graph.core().start_component("under-test").await?;
    let stopped_at = graph.sent("orders").len();
    graph.wait_for("orders", stopped_at + 1).await?;

    assert_eq!(graph.sent("orders")[3].id(), "4");
    let sent = graph.sent("orders");
    let last = sent.len().to_string();
    assert_eq!(sent.last().map(Change::id), Some(&*last));
    Ok(())
}

/// The definition of the page, in a graph that logs nothing.
const THE_DEFINITION_ABOVE: &str = r#"
    version: 1
    sources:     { orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } } }
    reactions:   { audit: { kind: test.reaction/scripted, inputs: [orders] } }
"#;

#[tokio::test]
async fn s3_a_slow_reader_is_failed_and_the_sender_goes_on() -> Result<()> {
    let graph = TestGraph::from_yaml(THE_DEFINITION_ABOVE).await?;
    let gate = graph.script("audit").hold_step();

    for id in ["1", "2", "3", "4"] {
        graph.script("orders").push("out", order(id, 10)).await?;
    }
    gate.release();
    graph.settled().await?;
    assert_eq!(
        graph.core().component("audit").await?.state,
        LifecycleState::Failed
    );

    graph.core().start_component("audit").await?;
    graph.settled().await?;
    assert_eq!(
        graph.core().component("audit").await?.state,
        LifecycleState::Running
    );
    Ok(())
}

const THE_SCRIPTS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
bootstrapProviders:
  history: { kind: test.bootstrap-provider/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, inputs: [orders], bootstrap: { provider: history } }
reactions:
  audit: { kind: test.reaction/scripted, inputs: [orders] }
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

/// Each line of the page that is a script, one after the other on one graph.
#[tokio::test]
async fn each_script_is_one_line() -> Result<()> {
    let graph = TestGraph::from_yaml(THE_SCRIPTS).not_started().await?;
    let audit = graph.script("audit");
    graph.script("history").provide([order("1", 250)]); // a bootstrap provider
    graph.script("orders").present_state([order("1", 250)]);
    graph.start().await?;
    assert_eq!(graph.sent("audit"), [order("1", 250)]);
    assert_eq!(graph.script("big-orders").received().len(), 1);

    let gate = audit.hold(Hook::Stop); // gate.entered().await?, gate.release()
    let (stopped, released) = tokio::join!(graph.core().stop_component("audit"), async {
        gate.entered().await?;
        gate.release();
        Ok::<_, Error>(())
    });
    stopped?;
    released?;
    audit.fail_next(Hook::Start, Error::permanent("never")); // the graph does not try again
    assert!(graph.core().start_component("audit").await.is_err());
    graph.settled().await?;
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Failed);
    graph.core().start_component("audit").await?;

    audit.fail_step(3, Error::permanent("no answer")); // the third record from now
    for id in ["2", "3", "4"] {
        graph.send("orders", order(id, 10)).await?;
    }
    graph.settled().await?;
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Failed);
    graph.core().start_component("audit").await?;
    graph.settled().await?;

    let gate = audit.hold_step(); // the next step waits for the gate
    let before = audit.records().len();
    graph.send("orders", order("5", 10)).await?;
    gate.entered().await?;
    assert_eq!(audit.records().len(), before);
    gate.release();
    graph.settled().await?;
    assert_eq!(audit.records().len(), before + 1);

    graph
        .script("big-orders")
        .push_when(|record| !record.is_late());
    graph.send("orders", order("6", 10)).await?;
    graph.settled().await?;
    assert_eq!(graph.sent("email").last().map(Change::id), Some("6"));

    graph
        .set_graph_time("2027-01-01T00:00:00Z".parse()?)
        .await?;
    graph.advance(Duration::from_secs(1800)).await?;
    graph.send("orders", order("7", 10)).await?;
    graph.settled().await?;
    let at = graph.sent("email").last().and_then(Change::time);
    assert_eq!(at, Some("2027-01-01T00:30:00Z".parse()?));
    Ok(())
}

/// The state of an outside system, and a push from its log (1.6).
#[tokio::test]
async fn b4_the_starting_data_stands_at_a_position() -> Result<()> {
    let graph = TestGraph::from_yaml(THE_DEFINITION_ABOVE)
        .not_started()
        .await?;
    let orders = graph.script("orders");
    orders.present_state_as_of(25, [order("1", 250)]);
    graph.start().await?;
    orders.push_as_of("out", 25, order("1", 250)).await?; // the starting data has it
    orders.push_as_of("out", 30, order("2", 20)).await?;
    graph.settled().await?;
    assert_eq!(graph.sent("audit"), [order("1", 250), order("2", 20)]);
    Ok(())
}

/// "The graph tries again": a failure that can pass.
#[tokio::test]
async fn a_failure_that_can_pass_passes() -> Result<()> {
    let graph = TestGraph::from_yaml(THE_DEFINITION_ABOVE)
        .not_started()
        .await?;
    let audit = graph.script("audit");
    audit.fail_next(Hook::Start, Error::retryable("not yet"));
    // The start of the instance answers with the failure, and the graph goes on.
    let _ = graph.start().await;
    graph.settled().await?;
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Running);
    assert_eq!(audit.count(Hook::Start), 2);

    audit.fail_step(1, Error::retryable("no answer"));
    graph.send("orders", order("1", 10)).await?;
    graph.settled().await?;
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Running);
    assert_eq!(graph.sent("audit"), [order("1", 10)]);
    Ok(())
}
