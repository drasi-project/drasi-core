// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graphs of the tests, and what a reader got as short lines.

use std::collections::BTreeMap;

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{IndexStore, Start};
use drasi_scripted_components::ScriptedReaction;
use serde_json::{json, Value as Json};

use crate::{
    host::{quiet, Host},
    index_store::in_memory,
};

pub const BUFFER: usize = 100;

/// The settings of `big-orders`.
pub fn big_orders() -> Json {
    json!({
        "query": "MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total",
        "result": { "label": "BigOrder" },
    })
}

/// The settings of `rush-orders`, which reads the rows of `big-orders`.
pub fn rush_orders() -> Json {
    json!({
        "query": "MATCH (b:BigOrder) WHERE b.total > 1000 RETURN b.id AS id",
        "result": { "label": "RushOrder" },
    })
}

/// The settings of a query with one row for each customer.
pub fn by_customer() -> Json {
    json!({
        "query": "MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orders, \
                  sum(o.total) AS total",
        "result": { "label": "Customer" },
    })
}

/// A query that reads these senders, each through an IN port with the name of the
/// sender, is Running.
pub async fn query(host: &mut Host, name: &str, senders: &[&str], settings: Json) {
    query_with(
        host,
        name,
        senders,
        settings,
        Start::FromInputs,
        in_memory(),
    )
    .await;
}

pub async fn query_with(
    host: &mut Host,
    name: &str,
    senders: &[&str],
    settings: Json,
    start: Start,
    index: IndexStore,
) {
    add_query(host, name, BUFFER, senders, settings, start, index);
    host.begins(name).await;
}

/// The query is in the graph and has no object yet.
pub fn add_query(
    host: &mut Host,
    name: &str,
    buffer: usize,
    senders: &[&str],
    settings: Json,
    start: Start,
    index: IndexStore,
) {
    host.add_with::<ContinuousQuery>(name, buffer, settings, |plan| {
        plan.start = start;
        plan.index = Some(index);
    });
    for sender in senders {
        host.connect_to(name, sender, sender);
    }
}

/// A reaction that starts from its input is Running.
pub async fn reaction(host: &mut Host, name: &str, sender: &str) {
    host.starts::<ScriptedReaction>(name, sender, Start::FromInputs)
        .await;
}

/// `orders`, which feeds `big-orders` with these settings and this index store, which
/// feeds `email`: all Running.
pub async fn line(settings: Json, index: IndexStore) -> Host {
    let mut host = Host::new();
    host.source("orders", BUFFER).await;
    query_with(
        &mut host,
        "big-orders",
        &["orders"],
        settings,
        Start::FromInputs,
        index,
    )
    .await;
    reaction(&mut host, "email", "big-orders").await;
    host
}

// ---- Orders

fn order(id: &str, total: i64) -> Node {
    Node::new("Order", id).set("id", id).set("total", total)
}

pub fn insert(id: &str, total: i64) -> Change {
    Change::insert(order(id, total))
}

pub fn update(id: &str, total: i64) -> Change {
    Change::update(order(id, total))
}

pub fn insert_of(customer: &str, id: &str, total: i64) -> Change {
    Change::insert(order(id, total).set("customer", customer))
}

pub fn update_of(customer: &str, id: &str, total: i64) -> Change {
    Change::update(order(id, total).set("customer", customer))
}

/// `orders` sends one record, and every reader has done what it can.
pub async fn push(host: &Host, changes: impl Into<Changes>) {
    push_from(host, "orders", changes).await;
}

pub async fn push_from(host: &Host, source: &str, changes: impl Into<Changes>) {
    let pushed = host.script(source).push("out", changes).await;
    pushed.expect("a push");
    quiet().await;
}

// ---- What a reader got

/// The changes of a record with the label of its rows, sorted: `+ L {after}`,
/// `L {before} > {after}` and `- L {before}`.
pub fn lines(record: &Record) -> Vec<String> {
    let label = record.row_label().expect("a label for the rows");
    let columns = |item: &Item| Json::Object(item.properties().into()).to_string();
    let line = |change: &Change| {
        let before = change.before().map(columns);
        match (before, change.item().map(columns)) {
            (None, Some(after)) if change.is_insert() => format!("+ {label} {after}"),
            (Some(before), Some(after)) => format!("{label} {before} > {after}"),
            (Some(before), None) => format!("- {label} {before}"),
            other => format!("not a whole change: {other:?}"),
        }
    };
    let mut lines: Vec<_> = record.changes().iter().map(line).collect();
    lines.sort();
    lines
}

/// The records that the reader has processed.
pub fn got(host: &Host, reader: &str) -> Vec<Vec<String>> {
    let records = host.script(reader).records();
    records.iter().map(lines).collect()
}

/// The rows, by their ids, of a reader who applied every change of these records.
/// Each change must fit what it changes, so a change that is lost or doubled shows.
pub fn added_up(records: &[Record]) -> BTreeMap<String, Json> {
    let columns = |item: &Item| Json::Object(item.properties().into());
    let mut rows = BTreeMap::new();
    for change in records.iter().flat_map(Record::changes) {
        let before = match change.item() {
            Some(row) => rows.insert(change.id().to_owned(), columns(row)),
            None => rows.remove(change.id()),
        };
        assert_eq!(before, change.before().map(columns), "{change:?}");
        assert_eq!(change.is_insert(), before.is_none(), "{change:?}");
    }
    rows
}

/// What the reader holds: the rows of [`added_up`] without their ids, sorted.
pub fn holds(host: &Host, reader: &str) -> Vec<String> {
    let rows = added_up(&host.script(reader).records());
    let mut rows: Vec<_> = rows.values().map(Json::to_string).collect();
    rows.sort();
    rows
}
