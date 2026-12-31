// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Graphs of many components with real Continuous Queries: each record that each reaction
//! gets, also while a host changes the graph.

use std::{fmt::Write, time::Instant};

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_test_graph::prelude::*;
use serde_json::Value as Json;

use crate::{merge, state};

/// Three sources, six queries and six reactions. `placed` joins two sources,
/// `huge-orders` reads another query, and `warehouse` reads two queries.
const SHOP: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  customers: { kind: test.source/scripted }
  stock: { kind: test.source/scripted }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config:
      query: 'MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total'
      result: { label: BigOrder }
    inputs: [orders]
  huge-orders:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (b:BigOrder) WHERE b.total >= 500 RETURN b.id AS id' }
    inputs: [big-orders]
  order-count:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) RETURN count(o) AS orders' }
    inputs: [orders]
  spend:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) RETURN o.customer AS customer, sum(o.total) AS total' }
    inputs: [orders]
  placed:
    kind: drasi.continuous-model/query
    config:
      query: 'MATCH (o:Order)-[:PLACED_BY]->(c:Customer) RETURN o.id AS id, c.name AS customer'
      joins:
        - id: PLACED_BY
          keys: [{ label: Order, property: customer }, { label: Customer, property: id }]
    inputs: [orders, customers]
  low-stock:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (i:Item) WHERE i.quantity < 10 RETURN i.id AS id' }
    inputs: [stock]
reactions:
  email: { kind: test.reaction/scripted, inputs: [big-orders] }
  director: { kind: test.reaction/scripted, inputs: [huge-orders] }
  dashboard: { kind: test.reaction/scripted, inputs: [order-count] }
  ledger: { kind: test.reaction/scripted, inputs: [spend] }
  crm: { kind: test.reaction/scripted, inputs: [placed] }
  warehouse:
    kind: test.reaction/scripted
    config: { inputs: [low, big] }
    inputs: [{ from: low-stock, toPort: low }, { from: big-orders, toPort: big }]
";

fn order(id: &str, customer: &str, total: i64) -> Node {
    let order = Node::new("Order", id).set("id", id);
    order.set("customer", customer).set("total", total)
}

fn customer(id: &str, name: &str) -> Change {
    let customer = Node::new("Customer", id).set("id", id);
    Change::insert(customer.set("name", name))
}

fn item(id: &str, quantity: i64) -> Node {
    let item = Node::new("Item", id).set("id", id);
    item.set("quantity", quantity)
}

/// The rows of the reaction from this change on: `+ {after}`, `{before} > {after}` and
/// `- {before}`. A query gives the rows of one record in no order, so they are sorted here.
fn rows_from(graph: &TestGraph, reaction: &str, first: usize) -> Vec<String> {
    let columns = |item: &Item| Json::Object(item.properties().into()).to_string();
    let line = |change: &Change| {
        let before = change.before().map(columns);
        match (before, change.item().map(columns)) {
            (None, Some(after)) => format!("+ {after}"),
            (Some(before), Some(after)) => format!("{before} > {after}"),
            (Some(before), None) => format!("- {before}"),
            (None, None) => format!("- `{}` without its row", change.id()),
        }
    };
    let records = graph.script(reaction).records();
    let rows = records.iter().flat_map(|record| {
        let mut rows: Vec<_> = record.changes().iter().map(line).collect();
        rows.sort();
        rows
    });
    rows.skip(first).collect()
}

/// What the reactions got since the last look.
#[derive(Default)]
struct Seen(std::collections::BTreeMap<&'static str, usize>);

impl Seen {
    #[track_caller]
    fn next(&mut self, graph: &TestGraph, reaction: &'static str, expected: &[&str]) {
        let seen = self.0.entry(reaction).or_default();
        let rows = rows_from(graph, reaction, *seen);
        assert_eq!(rows, expected, "what `{reaction}` got");
        *seen += rows.len();
    }
}

/// The shop with two customers, three orders and two items, after each reaction got its
/// rows.
async fn open_shop() -> Result<(TestGraph, Seen)> {
    let graph = TestGraph::from_yaml(SHOP);
    let graph = graph.with_component::<ContinuousQuery>().await?;
    let mut seen = Seen::default();
    graph.send("customers", customer("c1", "Ada")).await?;
    graph.send("customers", customer("c2", "Bob")).await?;
    graph.settled().await?;
    for order in [
        order("1", "c1", 150),
        order("2", "c2", 50),
        order("3", "c1", 900),
    ] {
        graph.send("orders", Change::insert(order)).await?;
    }
    graph.settled().await?;
    graph.send("stock", Change::insert(item("nut", 3))).await?;
    graph
        .send("stock", Change::insert(item("bolt", 40)))
        .await?;
    graph.settled().await?;
    let big = [r#"+ {"id":"1","total":150}"#, r#"+ {"id":"3","total":900}"#];
    seen.next(&graph, "email", &big);
    seen.next(&graph, "director", &[r#"+ {"id":"3"}"#]);
    let counts = [
        r#"+ {"orders":1}"#,
        r#"{"orders":1} > {"orders":2}"#,
        r#"{"orders":2} > {"orders":3}"#,
    ];
    seen.next(&graph, "dashboard", &counts);
    let spent = [
        r#"+ {"customer":"c1","total":150.0}"#,
        r#"+ {"customer":"c2","total":50.0}"#,
        r#"{"customer":"c1","total":150.0} > {"customer":"c1","total":1050.0}"#,
    ];
    seen.next(&graph, "ledger", &spent);
    let placed = [
        r#"+ {"customer":"Ada","id":"1"}"#,
        r#"+ {"customer":"Bob","id":"2"}"#,
        r#"+ {"customer":"Ada","id":"3"}"#,
    ];
    seen.next(&graph, "crm", &placed);
    seen.next(&graph, "warehouse", &[big[0], big[1], r#"+ {"id":"nut"}"#]);
    Ok((graph, seen))
}

#[tokio::test]
async fn fifteen_components_give_each_reaction_its_exact_rows() -> Result<()> {
    let (graph, mut seen) = open_shop().await?;
    let changes = [
        Change::update(order("2", "c2", 120)),
        Change::delete("3"),
        Change::update(order("1", "c2", 150)),
    ];
    for change in changes {
        graph.send("orders", change).await?;
    }
    graph.settled().await?;
    graph.send("stock", Change::update(item("nut", 50))).await?;
    graph.settled().await?;
    // One change of a customer changes two rows.
    let eve = Node::new("Customer", "c2")
        .set("id", "c2")
        .set("name", "Eve");
    graph.send("customers", Change::update(eve)).await?;
    graph.settled().await?;

    let big = [r#"+ {"id":"2","total":120}"#, r#"- {"id":"3","total":900}"#];
    seen.next(&graph, "email", &big);
    seen.next(&graph, "director", &[r#"- {"id":"3"}"#]);
    seen.next(&graph, "dashboard", &[r#"{"orders":3} > {"orders":2}"#]);
    let spent = [
        r#"{"customer":"c2","total":50.0} > {"customer":"c2","total":120.0}"#,
        r#"{"customer":"c1","total":1050.0} > {"customer":"c1","total":150.0}"#,
        r#"- {"customer":"c1","total":150.0}"#,
        r#"{"customer":"c2","total":120.0} > {"customer":"c2","total":270.0}"#,
    ];
    seen.next(&graph, "ledger", &spent);
    let placed = [
        r#"- {"customer":"Ada","id":"3"}"#,
        // The order is placed by another customer: one relation goes and another comes.
        r#"+ {"customer":"Bob","id":"1"}"#,
        r#"- {"customer":"Ada","id":"1"}"#,
        r#"{"customer":"Bob","id":"1"} > {"customer":"Eve","id":"1"}"#,
        r#"{"customer":"Bob","id":"2"} > {"customer":"Eve","id":"2"}"#,
    ];
    seen.next(&graph, "crm", &placed);
    seen.next(&graph, "warehouse", &[big[0], big[1], r#"- {"id":"nut"}"#]);
    Ok(())
}

/// A host adds a query, removes a reaction, and stops and starts a source.
#[tokio::test]
async fn the_rows_stay_exact_while_a_host_changes_the_graph() -> Result<()> {
    let (graph, mut seen) = open_shop().await?;

    // A new query starts from what the source has now, and nobody else sees that (B2).
    let now = [
        order("1", "c1", 150),
        order("2", "c2", 50),
        order("3", "c1", 900),
    ];
    graph
        .script("orders")
        .present_state(now.map(Change::insert));
    let added = "
version: 1
continuousModels:
  small-orders:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) WHERE o.total <= 100 RETURN o.id AS id' }
    inputs: [orders]
reactions:
  intern: { kind: test.reaction/scripted, inputs: [small-orders] }
";
    merge(&graph, added).await?;
    graph.settled().await?;
    seen.next(&graph, "intern", &[r#"+ {"id":"2"}"#]);
    graph
        .send("orders", Change::insert(order("4", "c2", 10)))
        .await?;
    graph.settled().await?;
    seen.next(&graph, "intern", &[r#"+ {"id":"4"}"#]);
    seen.next(&graph, "dashboard", &[r#"{"orders":3} > {"orders":4}"#]);
    seen.next(&graph, "crm", &[r#"+ {"customer":"Bob","id":"4"}"#]);
    for reaction in ["email", "director", "warehouse"] {
        seen.next(&graph, reaction, &[]);
    }

    // A reaction leaves, and the rest of the graph goes on (P5).
    graph.core().remove_component("email").await?;
    graph
        .send("orders", Change::insert(order("5", "c1", 700)))
        .await?;
    graph.settled().await?;
    seen.next(&graph, "director", &[r#"+ {"id":"5"}"#]);
    seen.next(&graph, "warehouse", &[r#"+ {"id":"5","total":700}"#]);
    seen.next(&graph, "dashboard", &[r#"{"orders":4} > {"orders":5}"#]);
    let left = graph.sent("email").len();

    // A source is stopped: its readers stay Running and wait, and the other sources go on.
    // `warehouse` reads `big-orders`, which waits, so it waits with its other input too
    // (S1, S2, G2).
    graph.core().stop_component("orders").await?;
    let refused = graph.send("orders", Change::delete("5")).await;
    assert!(refused.is_err());
    graph.send("stock", Change::delete("nut")).await?;
    graph.settled().await?;
    seen.next(&graph, "warehouse", &[]);
    for running in ["big-orders", "huge-orders", "placed", "spend", "warehouse"] {
        assert_eq!(state(&graph, running).await?, LifecycleState::Running);
    }

    // It is started: its readers go on with the data that they have.
    graph.core().start_component("orders").await?;
    graph.settled().await?;
    seen.next(&graph, "warehouse", &[r#"- {"id":"nut"}"#]);
    graph.send("orders", Change::delete("5")).await?;
    graph.send("orders", Change::delete("2")).await?;
    graph.settled().await?;
    seen.next(&graph, "director", &[r#"- {"id":"5"}"#]);
    seen.next(&graph, "warehouse", &[r#"- {"id":"5","total":700}"#]);
    seen.next(&graph, "intern", &[r#"- {"id":"2"}"#]);
    let counts = [
        r#"{"orders":5} > {"orders":4}"#,
        r#"{"orders":4} > {"orders":3}"#,
    ];
    seen.next(&graph, "dashboard", &counts);
    let placed = [
        r#"+ {"customer":"Ada","id":"5"}"#,
        r#"- {"customer":"Ada","id":"5"}"#,
        r#"- {"customer":"Bob","id":"2"}"#,
    ];
    seen.next(&graph, "crm", &placed);
    assert_eq!(graph.sent("email").len(), left);
    assert!(graph.core().needs_fixing().await?.is_empty());
    Ok(())
}

/// The most that the start and 50 records may take together. A debug build takes about
/// 0.3 s on a free machine, and the test is there to see a wait that somebody adds.
const BOUND: Duration = Duration::from_secs(10);

/// A source, a chain of twenty queries, and nineteen readers of the port of the last one.
#[tokio::test]
async fn forty_components_come_to_rest_within_the_bound() -> Result<()> {
    let mut definition = String::from(
        "version: 1\nsources: { orders: { kind: test.source/scripted } }\ncontinuousModels:\n",
    );
    let (mut from, mut label) = ("orders".to_owned(), "Order".to_owned());
    for number in 1..=20 {
        let (name, rows) = (format!("query-{number}"), format!("Row{number}"));
        writeln!(
            definition,
            "  {name}: {{ kind: drasi.continuous-model/query, inputs: [{from}], config: {{ \
             query: 'MATCH (o:{label}) RETURN o.id AS id, o.total AS total', \
             result: {{ label: {rows} }} }} }}"
        )?;
        (from, label) = (name, rows);
    }
    definition += "reactions:\n";
    let readers: Vec<String> = (1..=19).map(|number| format!("reader-{number}")).collect();
    for reader in &readers {
        writeln!(
            definition,
            "  {reader}: {{ kind: test.reaction/scripted, inputs: [{from}] }}"
        )?;
    }
    let began = Instant::now();
    let graph = TestGraph::from_yaml(definition);
    let graph = graph.with_component::<ContinuousQuery>().await?;
    let started = began.elapsed();
    assert_eq!(graph.core().progress_metrics()?.len(), 40);

    let mut expected = Vec::new();
    for number in 1..=50 {
        let order = order(&number.to_string(), "c1", number);
        graph.send("orders", Change::insert(order)).await?;
        expected.push(format!(r#"+ {{"id":"{number}","total":{number}}}"#));
    }
    graph.settled().await?;
    let took = began.elapsed();
    for reader in &readers {
        assert_eq!(rows_from(&graph, reader, 0), expected, "{reader}");
    }
    println!("started in {started:?}, at rest after {took:?}");
    assert!(
        took < BOUND,
        "started in {started:?}, at rest after {took:?}"
    );
    Ok(())
}
