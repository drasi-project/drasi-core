// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The query alone, with the indexes in memory. Each step is one session of them.

mod delayed_work;
mod groups;
mod live_rows;
mod one_input;
mod present_state;
mod query_of_a_query;
mod settings;
mod several_inputs;
mod the_past;
mod troubled_index;

use std::sync::Arc;

use drasi_contracts::contract::testing::LoneComponent;
use drasi_core::{
    in_memory_index::in_memory_session::in_memory_index_set,
    interface::{IndexSet, SessionControl},
};
use serde_json::{json, Value as Json};

use super::*;
use troubled_index::{Trouble, TroubledIndex};

/// The Graph Time at which each test begins.
const BEGIN: GraphTime = GraphTime::from_millis(1_700_000_000_000);

const BIG_ORDERS: &str = "MATCH (o:Order) WHERE o.total >= 100 RETURN o.id AS id, o.total AS total";

fn memory() -> (IndexHandle, Arc<dyn SessionControl>) {
    memory_with(false)
}

fn memory_with(has_archive: bool) -> (IndexHandle, Arc<dyn SessionControl>) {
    let IndexSet {
        element_index: elements,
        archive_index: archive,
        result_index: results,
        future_queue: delayed,
        session_control,
    } = in_memory_index_set(has_archive);
    let index = IndexHandle {
        elements,
        archive: has_archive.then_some(archive),
        results,
        delayed,
    };
    (index, session_control)
}

/// A started query that reads these inputs.
async fn started(
    settings: Json,
    inputs: &[&str],
    index: IndexHandle,
    session: Arc<dyn SessionControl>,
) -> Result<LoneComponent> {
    let graph = LoneComponent::with_index::<ContinuousQuery>(settings, index, session)?;
    let mut graph = graph.with_inputs(inputs.iter().copied())?;
    graph.side().set_graph_time(BEGIN);
    graph.start().await?;
    Ok(graph)
}

/// A started query with these settings that reads these inputs.
async fn with_settings(settings: Json, inputs: &[&str]) -> Result<LoneComponent> {
    let (index, session) = memory();
    started(settings, inputs, index, session).await
}

/// A started query that reads `orders`.
async fn query(text: &str) -> Result<LoneComponent> {
    query_of(text, "orders").await
}

/// A started query that reads this one input.
async fn query_of(text: &str, input: &str) -> Result<LoneComponent> {
    with_settings(json!({ "query": text }), &[input]).await
}

/// A started query whose elements a test can make fail or hang.
async fn troubled(text: &str) -> Result<(LoneComponent, Arc<TroubledIndex>)> {
    let (mut index, session) = memory();
    let elements = Arc::new(TroubledIndex::new(index.elements.clone()));
    index.elements = elements.clone();
    let graph = started(json!({ "query": text }), &["orders"], index, session).await?;
    Ok((graph, elements))
}

fn order_node(id: &str, total: i64) -> Node {
    Node::new("Order", id).set("id", id).set("total", total)
}

fn order(id: &str, total: i64) -> Change {
    Change::insert(order_node(id, total))
}

fn update(id: &str, total: i64) -> Change {
    Change::update(order_node(id, total))
}

/// The changes that the query sent since the `seen` ones, short: `+` for an insert,
/// `-` for a delete, and `before > after` for an update, each with the columns.
fn short(changes: &[Change]) -> Vec<String> {
    let columns = |item: &Item| Json::Object(item.properties().into()).to_string();
    let one = |change: &Change| {
        let before = change.before().map(columns);
        match (before, change.item().map(columns)) {
            (None, Some(after)) if change.is_insert() => format!("+ {after}"),
            (Some(before), Some(after)) => format!("{before} > {after}"),
            (Some(before), None) => format!("- {before}"),
            other => format!("not a whole change: {other:?}"),
        }
    };
    let mut lines: Vec<_> = changes.iter().map(one).collect();
    lines.sort();
    lines
}

/// The changes of each record that the query sent.
fn sent(graph: &LoneComponent) -> Vec<Vec<String>> {
    let records = graph.side().records(OUT);
    records.iter().map(|changes| short(changes)).collect()
}

/// The present rows, by their columns.
async fn present(graph: &LoneComponent) -> Result<Vec<String>> {
    Ok(short(&graph.present_state(OUT).await?.1))
}
