// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A reader that comes later: from the present rows of a query, or empty.

use drasi_graph_runner::{Doing, Start};
use drasi_scripted_components::ScriptedReaction;

use crate::{
    graph::*,
    host::{quiet, Host},
    index_store::{in_memory, Trouble, TroubledStore},
};

const PRESENT: [&str; 3] = [
    r#"+ BigOrder {"id":"1","total":2000}"#,
    r#"+ BigOrder {"id":"3","total":300}"#,
    r#"+ BigOrder {"id":"5","total":5000}"#,
];

/// `orders` has pushed five orders, and `big-orders` holds three rows.
async fn three_rows() -> Host {
    let mut host = Host::new();
    host.source("orders", BUFFER).await;
    query(&mut host, "big-orders", &["orders"], big_orders()).await;
    for (id, total) in [("1", 2000), ("2", 20), ("3", 300), ("4", 40), ("5", 5000)] {
        push(&host, insert(id, total)).await;
    }
    host
}

/// `orders` goes on with these: 3 changes, 1 goes, 6 comes, 2 becomes big, and 4 does
/// not.
async fn orders_go_on(host: &Host) {
    push(host, update("3", 3000)).await;
    push(host, update("1", 10)).await;
    push(host, insert("6", 600)).await;
    push(host, vec![update("2", 2200), update("4", 44)]).await;
}

const LATER: [[&str; 1]; 4] = [
    [r#"BigOrder {"id":"3","total":300} > {"id":"3","total":3000}"#],
    [r#"- BigOrder {"id":"1","total":2000}"#],
    [r#"+ BigOrder {"id":"6","total":600}"#],
    [r#"+ BigOrder {"id":"2","total":2200}"#],
];

/// The lines of the starting data in any order, and those of each later record.
fn seen(host: &Host, reader: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let records = host.script(reader).records();
    let (starting, later): (Vec<_>, Vec<_>) =
        records.iter().partition(|record| record.is_starting_data());
    let mut starting: Vec<_> = starting.into_iter().flat_map(lines).collect();
    starting.sort();
    // The starting data comes first.
    assert!(records.iter().is_sorted_by_key(|r| !r.is_starting_data()));
    (starting, later.into_iter().map(lines).collect())
}

#[tokio::test(start_paused = true)]
async fn b2_b4_a_reader_gets_the_present_rows_and_then_each_change_once() {
    let mut host = three_rows().await;
    host.add_with::<ScriptedReaction>("audit", 1, serde_json::json!({}), |_| {});
    host.connect("audit", "big-orders");
    host.build("audit", false);
    // The first step of the load waits while `orders` goes on.
    let load = host.script("audit").hold_step();
    host.start("audit").await;
    load.entered().await.expect("the load has begun");
    assert_eq!(host.flow_of("audit").doing, Doing::Loads);
    orders_go_on(&host).await;
    assert_eq!(host.flow_of("audit").doing, Doing::Loads);
    load.release();
    quiet().await;
    push(&host, update("5", 50)).await;

    let (starting, later) = seen(&host, "audit");
    assert_eq!(starting, PRESENT);
    assert_eq!(later[..4], LATER);
    assert_eq!(later[4..], [[r#"- BigOrder {"id":"5","total":5000}"#]]);
    // The starting data has the label of the port too, and that is in `PRESENT`.
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b2_b5_a_query_that_loads_from_a_query_loses_and_doubles_nothing() {
    let mut host = three_rows().await;
    let (store, index) = TroubledStore::new();
    add_query(
        &mut host,
        "rush-orders",
        BUFFER,
        &["big-orders"],
        rush_orders(),
        Start::FromInputs,
        index,
    );
    // The first commit empties the index, and the second one ends a step of the load.
    store.after(1, Trouble::CommitWaits);
    host.begins("rush-orders").await;
    store.waits().await;
    // `audit` reads the query from its beginning on.
    reaction(&mut host, "audit", "rush-orders").await;
    orders_go_on(&host).await;
    assert_eq!(host.flow_of("rush-orders").doing, Doing::Loads);
    assert!(got(&host, "audit").is_empty());
    store.release();
    quiet().await;
    push(&host, update("5", 50)).await;
    push(&host, insert("8", 8000)).await;

    // What the load sends is dropped: `audit` gets it as its own starting data. The
    // changes of 3, 1 and 2 are in that or after it, and each is there once.
    assert_eq!(
        holds(&host, "audit"),
        [r#"{"id":"2"}"#, r#"{"id":"3"}"#, r#"{"id":"8"}"#]
    );
    let (_, later) = seen(&host, "audit");
    let last = [[r#"- RushOrder {"id":"5"}"#], [r#"+ RushOrder {"id":"8"}"#]];
    assert_eq!(later[later.len() - 2..], last);
    let mut all: Vec<_> = got(&host, "audit").concat();
    all.sort();
    assert!(all.windows(2).all(|two| two[0] != two[1]), "{all:?}");
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b1_a_reader_that_starts_empty_gets_only_the_later_changes() {
    let mut host = three_rows().await;
    // One that reads the rows, and a query that reads them, with `email` behind it.
    host.starts::<ScriptedReaction>("audit", "big-orders", Start::Empty)
        .await;
    query_with(
        &mut host,
        "rush-orders",
        &["big-orders"],
        rush_orders(),
        Start::Empty,
        in_memory(),
    )
    .await;
    reaction(&mut host, "email", "rush-orders").await;
    orders_go_on(&host).await;

    let (starting, later) = seen(&host, "audit");
    assert!(starting.is_empty(), "{starting:?}");
    assert_eq!(later, LATER);
    // `rush-orders` never had order 1, so it has no row that could go.
    let rush = [[r#"+ RushOrder {"id":"3"}"#], [r#"+ RushOrder {"id":"2"}"#]];
    assert_eq!(got(&host, "email"), rush);
    host.no_event().await;
}
