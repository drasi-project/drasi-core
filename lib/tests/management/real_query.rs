// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The real Continuous Query inside DrasiLib, through its public API only.
//!
//! The scripted source `orders` feeds the query `big-orders`, and the scripted
//! reaction `email` records the rows that it gets.

use std::{future::Future, time::Duration};

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_contracts::contract::prelude::*;
use drasi_lib::{definition::ExportOptions, graph::LifecycleState, DrasiLib, DrasiLibBuilder};
use drasi_scripted_components::{Hook, Script, ScriptedReaction, ScriptedSource, Scripts};
use serde_json::Value as Json;

use crate::support::wait_status;

pub const BIG_ORDERS: &str =
    "MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total";

/// `orders`, `big-orders` with this text, and `email`.
pub fn definition(query: &str) -> String {
    format!(
        "
version: 1
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: {{ query: '{query}' }}
    bootstrap: none
    inputs: [orders]
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
"
    )
}

pub fn builder(scripts: &Scripts, definition: &str) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ContinuousQuery>()
        .with_component::<ScriptedReaction>()
        .with_definition_yaml(definition)
}

/// A graph that hangs fails its test, and does not hold the run.
pub async fn in_time<T>(what: &str, work: impl Future<Output = T>) -> T {
    let waited = tokio::time::timeout(Duration::from_secs(30), work).await;
    waited.unwrap_or_else(|_| panic!("{what} did not end"))
}

/// Waits until the graph has no step of its own to take (P12). The data flow has
/// followed the states then, so a reader gets each record that is pushed after it (B1).
pub async fn settled(core: &DrasiLib) -> anyhow::Result<()> {
    let revision = core.configuration()?.revision;
    in_time("the graph", core.settled(revision)).await?;
    Ok(())
}

/// The instance with this definition, when the graph is Settled and each of its
/// components is Running.
pub async fn running(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, definition).build().await?;
    in_time("the start", core.start()).await?;
    for name in ["orders", "big-orders", "email"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    settled(&core).await?;
    Ok(core)
}

pub fn order(id: &str, total: i64) -> Node {
    Node::new("Order", id).set("id", id).set("total", total)
}

pub async fn push(source: &Script, change: Change) -> anyhow::Result<()> {
    let pushed = source.push("out", change).await;
    pushed.map(drop).map_err(anyhow::Error::msg)
}

/// What the reaction got: `+ {after}`, `{before} > {after}` and `- {before}`.
pub fn lines(reaction: &Script) -> Vec<String> {
    let columns = |item: &Item| Json::Object(item.properties().into()).to_string();
    let line = |change: &Change| {
        let before = change.before().map(columns);
        match (before, change.item().map(columns)) {
            (None, Some(after)) if change.is_insert() => format!("+ {after}"),
            (Some(before), Some(after)) => format!("{before} > {after}"),
            (Some(before), None) => format!("- {before}"),
            other => format!("not a whole change: {other:?}"),
        }
    };
    reaction.received().iter().map(line).collect()
}

pub async fn waits(reaction: &Script, records: usize) -> anyhow::Result<()> {
    let waited = reaction.wait_records(records).await;
    waited.map(drop).map_err(anyhow::Error::msg)
}

/// Stops the instance and starts it again: the same objects with their data.
async fn starts_again(core: &DrasiLib, orders: &Script) -> anyhow::Result<()> {
    in_time("the stop", core.stop()).await?;
    in_time("the start", core.start()).await?;
    settled(core).await?;
    // Before that the script has the `Outputs` of the first start.
    let runs = orders.wait_count(Hook::Run, 2).await;
    runs.map(drop).map_err(anyhow::Error::msg)
}

// ---------------------------------------------------------------------
// The milestone: the real query runs inside DrasiLib.
// ---------------------------------------------------------------------

#[tokio::test]
async fn g1_the_real_query_gives_its_rows_to_a_reaction() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition(BIG_ORDERS)).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    push(&orders, Change::insert(order("7", 150))).await?;
    push(&orders, Change::insert(order("8", 50))).await?;
    push(&orders, Change::update(order("7", 50))).await?;
    waits(&email, 2).await?;
    let mut expected = vec![r#"+ {"id":"7","total":150}"#, r#"- {"id":"7","total":150}"#];
    assert_eq!(lines(&email), expected);

    starts_again(&core, &orders).await?;
    push(&orders, Change::insert(order("9", 200))).await?;
    waits(&email, 3).await?;
    // The stop drains, so nothing more can come after it.
    in_time("the stop", core.stop()).await?;
    expected.push(r#"+ {"id":"9","total":200}"#);
    assert_eq!(lines(&email), expected);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The count goes on after a stop and a start, so the query kept its index and its
/// rows (G6).
#[tokio::test]
async fn g6_a_count_goes_on_after_a_stop_and_a_start() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let count = "MATCH (o:Order) WHERE o.total > 100 RETURN count(o) AS orders";
    let core = running(&scripts, &definition(count)).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    push(&orders, Change::insert(order("7", 150))).await?;
    push(&orders, Change::insert(order("8", 250))).await?;
    starts_again(&core, &orders).await?;
    push(&orders, Change::insert(order("9", 200))).await?;
    push(&orders, Change::update(order("7", 50))).await?;
    waits(&email, 4).await?;
    let last: Vec<_> = lines(&email).split_off(2);
    assert_eq!(
        last,
        [r#"{"orders":2} > {"orders":3}"#, r#"{"orders":3} > {"orders":2}"#]
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// The IN ports of a query are the inputs of its definition (C1).
// ---------------------------------------------------------------------

/// Orders and customers, joined by a property that both have.
const BIG_SPENDERS: &str = "
version: 1
sources:
  orders: { kind: test.source/scripted }
  customers: { kind: test.source/scripted }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config:
      query: >-
        MATCH (o:Order)-[:PLACED_BY]->(c:Customer) WHERE o.total > 100
        RETURN o.id AS id, c.name AS customer
      joins:
        - id: PLACED_BY
          keys: [{ label: Order, property: customer }, { label: Customer, property: id }]
      labels: { customers: [Customer] }
    bootstrap: none
    inputs: [orders, customers]
reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }
";

async fn refused(definition: &str) -> String {
    let scripts = Scripts::new();
    match builder(&scripts, definition).build().await {
        Ok(_) => panic!("the instance was built"),
        Err(error) => format!("{error:#}"),
    }
}

#[tokio::test]
async fn c1_a_query_joins_its_two_inputs() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, BIG_SPENDERS).await?;
    wait_status(&core, "customers", LifecycleState::Running).await;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    let customers = scripts.script("customers");
    let ada = Node::new("Customer", "c1").set("id", "c1");
    push(&customers, Change::insert(ada.set("name", "Ada"))).await?;
    push(
        &orders,
        Change::insert(order("7", 150).set("customer", "c1")),
    )
    .await?;
    push(
        &orders,
        Change::insert(order("8", 150).set("customer", "c2")),
    )
    .await?;
    waits(&email, 1).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(lines(&email), [r#"+ {"customer":"Ada","id":"7"}"#]);
    // An export leaves out a port that has the name of its producer.
    let written = serde_json::to_string(&core.export_definition(ExportOptions::default()).await?)?;
    assert!(!written.contains("toPort"), "{written}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn c1_to_port_gives_an_input_another_name() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let named = BIG_SPENDERS
        .replace(
            "[orders, customers]",
            "[orders, { from: customers, toPort: people }]",
        )
        .replace("customers: [Customer]", "people: [Customer]");
    let core = running(&scripts, &named).await?;
    let written = serde_json::to_string(&core.export_definition(ExportOptions::default()).await?)?;
    assert!(written.contains(r#""toPort":"people""#), "{written}");
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn c1_an_input_that_only_the_settings_name_is_refused_at_its_place() {
    let error = refused(&BIG_SPENDERS.replace("customers: [Customer]", "people: [Customer]")).await;
    let place = "continuousModels.big-orders.config.labels.people";
    assert!(error.contains(place), "{error}");
    assert!(error.contains("gives no input with this name"), "{error}");
}

/// The OUT port of the query is `out`.
#[tokio::test]
async fn c1_an_input_with_the_name_of_the_out_port_is_refused_at_its_place() {
    let clash = definition(BIG_ORDERS).replace("[orders]", "[{ from: orders, toPort: out }]");
    let error = refused(&clash).await;
    assert!(
        error.contains("continuousModels.big-orders.inputs.out"),
        "{error}"
    );
    assert!(error.contains("toPort"), "{error}");
}

#[tokio::test]
async fn c1_a_component_with_ports_of_its_own_refuses_another_input_at_its_place() {
    let wrong = definition(BIG_ORDERS).replace(
        "inputs: [big-orders]",
        "inputs: [{ from: big-orders, toPort: orders }]",
    );
    let error = refused(&wrong).await;
    assert!(
        error.contains("reactions.email.inputs[0].toPort"),
        "{error}"
    );
    assert!(error.contains("no data input port `orders`"), "{error}");
}

// ---------------------------------------------------------------------
// What the graph gives a query without `stateStore`: indexes in memory (K4, C7).
// ---------------------------------------------------------------------

#[tokio::test]
async fn c7_a_query_counts_the_orders_of_each_customer() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let groups = "MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orders";
    let core = running(&scripts, &definition(groups)).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    for (id, customer) in [("7", "Ada"), ("8", "Bob"), ("9", "Ada")] {
        push(
            &orders,
            Change::insert(order(id, 150).set("customer", customer)),
        )
        .await?;
    }
    waits(&email, 3).await?;
    in_time("the stop", core.stop()).await?;
    assert_eq!(
        lines(&email),
        [
            r#"+ {"customer":"Ada","orders":1}"#,
            r#"+ {"customer":"Bob","orders":1}"#,
            r#"{"customer":"Ada","orders":1} > {"customer":"Ada","orders":2}"#,
        ]
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The number of versions that the archive has of an order.
pub const VERSIONS: &str = "MATCH (o:Order) RETURN o.id AS id, o.total AS total, \
    size(drasi.getVersionsByTimeRange(o, 0, 9999999999999)) AS versions";

#[tokio::test]
async fn c7_a_query_over_the_past_has_its_archive_in_memory() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts, &definition(VERSIONS)).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    push(&orders, Change::insert(order("7", 100))).await?;
    waits(&email, 1).await?;
    // Two versions of one millisecond would be one.
    tokio::time::sleep(Duration::from_millis(5)).await;
    push(&orders, Change::update(order("7", 250))).await?;
    waits(&email, 2).await?;
    let first = r#"{"id":"7","total":100,"versions":1}"#;
    let last = r#"{"id":"7","total":250,"versions":2}"#;
    assert_eq!(
        lines(&email),
        [format!("+ {first}"), format!("{first} > {last}")]
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
