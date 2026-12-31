// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The delayed work of a query (C10), with the clock of the test.

use std::{
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc,
    },
    time::Duration,
};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Failure, Options};
use serde_json::{json, Value as Json};
use tokio::time::sleep;

use crate::{
    graph::*,
    host::{quiet, Host, BEGIN},
    index_store::{in_memory, Trouble, TroubledStore},
};

const MINUTE: Duration = Duration::from_secs(60);
const SEVEN: &str = r#"+ Held {"id":"7"}"#;

/// The orders that have waited for half an hour.
fn held() -> Json {
    json!({
        "query": "MATCH (o:Order) \
                  WHERE drasi.trueFor(o.status = 'waiting', duration({ minutes: 30 })) \
                  RETURN o.id AS id",
        "result": { "label": "Held" },
    })
}

fn order(id: &str, status: &str) -> Node {
    Node::new("Order", id).set("id", id).set("status", status)
}

fn waits(id: &str) -> Change {
    Change::insert(order(id, "waiting"))
}

fn is_sent(id: &str) -> Change {
    Change::update(order(id, "sent"))
}

#[tokio::test(start_paused = true)]
async fn c10_a_row_comes_once_when_its_time_has_come() {
    let mut host = line(held(), in_memory()).await;
    push(&host, waits("7")).await;
    push(&host, waits("8")).await;
    sleep(20 * MINUTE).await;
    push(&host, is_sent("8")).await;
    sleep(9 * MINUTE).await;
    assert!(got(&host, "email").is_empty());
    sleep(MINUTE).await;
    assert_eq!(got(&host, "email"), [[SEVEN]]);
    // The row has the time at which it was due. The clock had moved a little before
    // the push.
    let due = host.script("email").records()[0].source_time().as_millis();
    let after = due - (BEGIN + 30 * MINUTE).as_millis();
    assert!(after < 100, "{after} ms");
    sleep(300 * MINUTE).await;
    assert_eq!(got(&host, "email"), [[SEVEN]]);
    // It goes as any other row.
    push(&host, is_sent("7")).await;
    assert_eq!(got(&host, "email")[1..], [[r#"- Held {"id":"7"}"#]]);
    host.no_event().await;
}

/// The laptop sleeps: the clock outside jumps, and the one of the runtime stands still.
#[tokio::test(start_paused = true)]
async fn c8_c10_a_row_comes_when_the_clock_outside_has_passed_its_time() {
    let outside = Arc::new(AtomicU64::new(BEGIN.as_millis()));
    let read = outside.clone();
    let mut host = Host::with(Options {
        clock: Some(Arc::new(move || GraphTime::from_millis(read.load(SeqCst)))),
        ..Options::default()
    });
    host.source("orders", BUFFER).await;
    query(&mut host, "held", &["orders"], held()).await;
    reaction(&mut host, "email", "held").await;
    push(&host, waits("7")).await;
    outside.store((BEGIN + 29 * MINUTE).as_millis(), SeqCst);
    sleep(Duration::from_secs(5)).await;
    assert!(got(&host, "email").is_empty());
    outside.store((BEGIN + 40 * MINUTE).as_millis(), SeqCst);
    sleep(Duration::from_secs(5)).await;
    assert_eq!(got(&host, "email"), [[SEVEN]]);
    host.no_event().await;
}

/// The query fails and a person starts it, before the time or at it.
#[tokio::test(start_paused = true)]
async fn c10_c6_the_row_comes_once_also_after_a_step_that_failed() {
    let (store, index) = TroubledStore::new();
    let mut host = line(held(), index).await;
    push(&host, waits("7")).await;
    // A step that fails before the time: what it asked for is not there.
    store.next(Trouble::Commit);
    push(&host, waits("8")).await;
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::Step { .. }), "{failure}");
    host.fail("big-orders").await;
    sleep(10 * MINUTE).await;
    host.start("big-orders").await;
    push(&host, is_sent("8")).await;
    sleep(19 * MINUTE).await;
    assert!(got(&host, "email").is_empty());

    // The step of the notice fails.
    store.next(Trouble::Commit);
    sleep(MINUTE).await;
    let failure = host.failure("big-orders").await;
    let of_the_notice = matches!(&failure, Failure::Step { record, .. } if record.port() == "due");
    assert!(of_the_notice, "{failure}");
    assert!(got(&host, "email").is_empty());
    host.fail("big-orders").await;
    host.start("big-orders").await;
    quiet().await;
    assert_eq!(got(&host, "email"), [[SEVEN]]);
    sleep(300 * MINUTE).await;
    assert_eq!(got(&host, "email"), [[SEVEN]]);
    host.no_event().await;
}

/// No inner form of the engine reaches a reader, and an input may be called `due`.
#[tokio::test(start_paused = true)]
async fn c10_a_value_that_is_not_there_yet_is_null_until_it_is() {
    let settings = json!({
        "query": "MATCH (o:Order) RETURN o.id AS id, \
                  drasi.trueFor(o.status = 'waiting', duration({ minutes: 30 })) AS held",
        "result": { "label": "Held" },
    });
    let mut host = Host::new();
    host.source("due", BUFFER).await;
    query(&mut host, "held", &["due"], settings).await;
    reaction(&mut host, "email", "held").await;
    push_from(&host, "due", waits("7")).await;
    let null = r#"{"held":null,"id":"7"}"#;
    assert_eq!(got(&host, "email"), [[format!("+ Held {null}")]]);
    sleep(30 * MINUTE).await;
    let there = r#"{"held":true,"id":"7"}"#;
    assert_eq!(
        got(&host, "email")[1..],
        [[format!("Held {null} > {there}")]]
    );
    // A reader that comes now gets the value too.
    reaction(&mut host, "audit", "held").await;
    assert_eq!(got(&host, "audit"), [[format!("+ Held {there}")]]);
    host.no_event().await;
}
