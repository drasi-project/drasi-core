// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The two edges of a logged graph, and its one line of writes (L1, L2, L3, L6).

use drasi_contracts::contract::PushError;
use drasi_test_graph::prelude::*;
use tokio::{pin, select, task::JoinHandle, try_join};

use crate::{a_moment, counts, is_too_slow, order, sends, shop, started, started_as};

/// While the store takes nothing. The push of an order is one step, and that of `big-orders` with
/// it is the next one. `big-orders` begins also with an order for whose step the graph has no room
/// yet, so it has each order that is in the graph.
#[tokio::test]
async fn l1_l2_the_graph_is_no_more_than_steps_behind_ahead() -> Result<()> {
    for steps_behind in 1..=4 {
        let graph = started(steps_behind).await?;
        let big_orders = graph.script("big-orders");
        let gate = graph.script("disk").hold_write();
        let in_the_graph = steps_behind.div_ceil(2) as usize;
        let mut pushes = Vec::new();
        for n in 1..=4 {
            pushes.push(pushed(&graph, &n.to_string()));
            big_orders.wait_records(in_the_graph.min(n)).await?;
        }
        gate.entered().await?;
        a_moment().await;
        assert_eq!(big_orders.records().len(), in_the_graph, "{steps_behind}");
        assert!(!pushes.iter().any(JoinHandle::is_finished));
        gate.release();
        for push in pushes {
            push.await??;
        }
        graph.settled().await?;
        assert_eq!(counts(&graph, "email"), [1, 2, 3, 4]);
    }
    Ok(())
}

/// A push that waits for its answer beside the test.
fn pushed(graph: &TestGraph, id: &str) -> JoinHandle<Result<(), PushError>> {
    let (orders, order) = (graph.script("orders"), order(id));
    tokio::spawn(async move { orders.push("out", order).await })
}

#[tokio::test]
async fn l2_at_zero_each_step_is_stored_as_it_happens() -> Result<()> {
    let graph = started(0).await?;
    let big_orders = graph.script("big-orders");
    let gate = graph.script("disk").hold_write();
    try_join!(graph.send("orders", order("1")), async {
        gate.entered().await?;
        a_moment().await;
        assert!(big_orders.records().is_empty());
        gate.release();
        Ok(())
    })?;
    graph.settled().await?;
    assert_eq!(counts(&graph, "email"), [1]);
    Ok(())
}

/// The two edges, while the store has not said that it has the order: `big-orders` counts it,
/// and neither the source nor `email` hears of it.
async fn ahead_of_the_store(graph: &TestGraph) -> Result<()> {
    let (orders, big_orders) = (graph.script("orders"), graph.script("big-orders"));
    let gate = graph.script("disk").hold_stored();
    let push = orders.push("out", order("1"));
    pin!(push);
    select! {
        biased;
        sent = &mut push => panic!("the source has an answer: {sent:?}"),
        counted = big_orders.wait_records(1) => counted?,
    }
    select! {
        biased;
        sent = &mut push => panic!("the source has an answer: {sent:?}"),
        () = a_moment() => {}
    }
    assert!(graph.sent("email").is_empty());
    gate.release();
    push.await?;
    graph.settled().await?;
    assert_eq!(counts(graph, "email"), [1]);
    Ok(())
}

#[tokio::test]
async fn l3_a_push_is_accepted_only_when_disk_has_it() -> Result<()> {
    let graph = started(2).await?;
    ahead_of_the_store(&graph).await?;
    graph.script("disk").fail_write(1);
    let refused = graph.script("orders").push("out", order("2")).await;
    assert!(matches!(refused, Err(PushError::Store(_))), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn l3_a_reaction_gets_a_record_only_when_disk_has_it() -> Result<()> {
    let graph = started(2).await?;
    sends(&graph, "0").await?;
    let (orders, big_orders) = (graph.script("orders"), graph.script("big-orders"));
    let disk = graph.script("disk");
    // The first write is the order, and the second one is the count.
    disk.hold_write().release();
    let gate = disk.hold_write();
    orders.push("out", order("1")).await?;
    gate.entered().await?;
    assert_eq!(big_orders.records().len(), 2);
    a_moment().await;
    assert_eq!(counts(&graph, "email"), [1]);
    gate.release();
    graph.settled().await?;
    assert_eq!(counts(&graph, "email"), [1, 2]);
    Ok(())
}

/// The third order would drop the first one, which the store does not have and `big-orders` has
/// not processed. So it is not in the graph yet, and `big-orders` has its place.
#[tokio::test]
async fn l6_a_full_buffer_waits_for_disk_before_it_drops() -> Result<()> {
    let text = shop("stepsBehind: 10", "ports: { out: { buffer: 2 } }");
    let graph = started_as(&text).await?;
    let step = graph.script("big-orders").hold_step();
    let stored = graph.script("disk").hold_stored();
    let pushes = ["1", "2", "3"].map(|id| pushed(&graph, id));
    stored.entered().await?;
    step.entered().await?;
    a_moment().await;
    let readers = graph.core().component("orders").await?.readers;
    assert_eq!(readers[0].behind, 2);
    assert_eq!(readers[0].activity, Activity::Processing);
    stored.release();
    for push in pushes {
        push.await??;
    }
    step.release();
    graph.settled().await?;
    is_too_slow(&graph, "big-orders").await
}
