// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host and a component author see of the rules of a logged graph: L1 to L6 and LG1 to
//! LG6 of `lib/spec/rules/computation-graph.md`, and a process that ends at each of its writes.
//! The tests of the kit itself (`tests/test_graph/logged.rs`) have L4, and those of `drasi-lib`
//! have L5.
//!
//! The running example is `orders` -> `big-orders` -> `email`, with the store `disk`.
//! `big-orders` keeps the number of orders in its state, and sends it.

mod crash_runs;
mod edges;
mod states;

use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    management::Request,
    status::Problem,
};
use drasi_test_graph::prelude::*;

/// The running example, with this entry of `graph` and these fields of `orders`.
fn shop(graph: &str, orders: &str) -> String {
    format!(
        "
version: 1
graph: {{ kind: logged, stateStore: disk, {graph} }}
stateStores: {{ disk: {{ kind: test.state-store/scripted }} }}
sources: {{ orders: {{ kind: test.source/scripted, {orders} }} }}
continuousModels:
  big-orders: {{ kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
"
    )
}

/// The running example, started, whose store may be this many steps behind.
async fn started(steps_behind: u32) -> Result<TestGraph> {
    started_as(&shop(&format!("stepsBehind: {steps_behind}"), "")).await
}

async fn started_as(definition: &str) -> Result<TestGraph> {
    let graph = TestGraph::from_yaml(definition).not_started().await?;
    graph.script("big-orders").keep(Keep::Count);
    graph.start().await?;
    Ok(graph)
}

fn order(id: &str) -> Change {
    Change::insert(Node::new("Order", id))
}

/// `orders` sends an order, and everybody has processed it.
async fn sends(graph: &TestGraph, id: &str) -> Result<()> {
    graph.send("orders", order(id)).await?;
    graph.settled().await
}

/// The counts that a reaction got, each once: one whose step the store did not have comes again.
fn counts(graph: &TestGraph, reaction: &str) -> Vec<i64> {
    let sent = graph.sent(reaction);
    let counts = sent
        .iter()
        .filter_map(|change| change.whole_number("count"));
    let mut counts: Vec<_> = counts.collect();
    counts.dedup();
    counts
}

async fn state(graph: &TestGraph, component: &str) -> Result<LifecycleState> {
    Ok(graph.core().component(component).await?.state)
}

/// The one thing that needs fixing is this reader, which has lost its place.
async fn is_too_slow(graph: &TestGraph, reader: &str) -> Result<()> {
    assert_eq!(state(graph, reader).await?, LifecycleState::Failed);
    let causes = graph.core().needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, reader);
    let is_too_slow = matches!(causes[0].problem, Problem::TooSlow { .. });
    assert!(is_too_slow, "{causes:?}");
    Ok(())
}

/// Adds the entries of this definition to the graph, or changes them.
async fn merges(graph: &TestGraph, definition: &str) -> Result<()> {
    let request = Request::merge(GraphDefinition::from_yaml(definition)?);
    graph.core().apply(request).await?;
    Ok(())
}

/// What goes on by itself has had time to go on. A test that sees nothing after it can pass
/// for a wrong reason, and never fails for one.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(30)).await;
}
