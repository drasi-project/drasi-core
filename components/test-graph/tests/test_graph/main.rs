// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The tests of `drasi-test-graph`: the examples of the page of call sites
//! (`lib/spec/overhaul/call-sites.md`, 2.2), each thing that a test can do, and larger graphs.

mod components;
mod larger;
mod logged;
mod page;
mod scripts;
mod setups;
mod slow;
mod time;

use drasi_lib::{
    definition::{GraphDefinition, GraphDefinitionExt},
    management::Request,
};
use drasi_test_graph::prelude::*;

fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total))
}

/// The state of a component.
async fn state(graph: &TestGraph, component: &str) -> Result<LifecycleState> {
    Ok(graph.core().component(component).await?.state)
}

/// Adds the entries of this definition to the graph, or changes them.
async fn merge(graph: &TestGraph, definition: &str) -> Result<()> {
    let request = Request::merge(GraphDefinition::from_yaml(definition)?);
    graph.core().apply(request).await?;
    Ok(())
}

/// The ids of the changes that a test reaction received.
fn ids(graph: &TestGraph, reaction: &str) -> Vec<String> {
    let sent = graph.sent(reaction);
    sent.iter().map(|change| change.id().to_owned()).collect()
}
