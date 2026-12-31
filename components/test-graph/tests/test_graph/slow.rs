// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A slow reader, and the tools of a sender (S3 to S9).

use drasi_test_graph::prelude::*;

use crate::{ids, order, state};

const SMALL_BUFFER: &str = "
version: 1
sources: { orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } } }
reactions:
  audit: { kind: test.reaction/scripted, inputs: [orders] }
  email: { kind: test.reaction/scripted, inputs: [orders] }
";

/// S4, S7, S8, S9: the sender sees the slow reader before it loses its place, and gives it
/// more room.
#[tokio::test]
async fn a_sender_looks_at_its_readers_and_makes_room() -> Result<()> {
    let graph = TestGraph::from_yaml(SMALL_BUFFER).await?;
    let gate = graph.script("audit").hold_step();
    graph.send("orders", order("1", 1)).await?;
    graph.send("orders", order("2", 2)).await?;
    gate.entered().await?;

    let port = graph.script("orders").port("out").await?;
    assert!(port.would_lose_a_reader());
    let readers = port.readers();
    let audit = readers.iter().find(|it| it.name == "audit");
    let audit = audit.expect("a reader");
    assert!(audit.slow);
    assert_eq!((audit.behind, audit.activity), (2, Activity::Processing));

    assert_eq!(port.size(), 2);
    port.resize(4).await?;
    assert!(!port.would_lose_a_reader());
    graph.send("orders", order("3", 3)).await?;
    gate.release();
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["1", "2", "3"]);
    assert_eq!(ids(&graph, "email"), ["1", "2", "3"]);
    Ok(())
}

/// S5: the reader that is not slow loses nothing.
#[tokio::test]
async fn s3_a_full_buffer_costs_the_slow_reader_its_place_and_nobody_else() -> Result<()> {
    let graph = TestGraph::from_yaml(SMALL_BUFFER).await?;
    let gate = graph.script("audit").hold_step();
    for n in 1..=20 {
        graph.send("orders", order(&n.to_string(), n)).await?;
        graph.wait_for("email", n as usize).await?;
    }
    gate.release();
    graph.settled().await?;
    assert_eq!(graph.sent("email").len(), 20);
    assert_eq!(state(&graph, "audit").await?, LifecycleState::Failed);
    Ok(())
}

/// The script of the source grows the buffer before each push that would cost a reader its
/// place.
#[tokio::test]
async fn s8_a_source_grows_its_buffer() -> Result<()> {
    let graph = TestGraph::from_yaml(SMALL_BUFFER).await?;
    graph.script("orders").grow_buffer_to(64);
    let gate = graph.script("audit").hold_step();
    for n in 1..=50 {
        graph.send("orders", order(&n.to_string(), n)).await?;
    }
    gate.release();
    graph.settled().await?;
    assert_eq!(graph.sent("audit").len(), 50);
    Ok(())
}

/// The clock of the runtime runs ahead here, so that the test does not wait for the limit.
#[tokio::test(start_paused = true)]
async fn a_graph_that_does_not_come_to_rest_says_who_works() -> Result<()> {
    let graph = TestGraph::from_yaml(SMALL_BUFFER).await?;
    let gate = graph.script("audit").hold_step();
    graph.send("orders", order("1", 1)).await?;
    graph.wait_for("email", 1).await?;
    let error = graph.settled().await.expect_err("a step is held");
    assert_eq!(
        error.to_string(),
        "the graph still works after 20s: `audit` is processing and has 1 records of `orders` \
         to process"
    );
    gate.release();
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["1"]);
    Ok(())
}

/// A rate makes a reader slow without a gate.
#[tokio::test]
async fn a_reader_takes_as_long_as_its_rate_says() -> Result<()> {
    let graph = TestGraph::from_yaml(SMALL_BUFFER).await?;
    let audit = graph.script("audit");
    audit.records_per_second(0); // no step ends
    graph.send("orders", order("1", 1)).await?;
    graph.wait_for("email", 1).await?;
    assert!(graph.sent("audit").is_empty());
    audit.full_speed();
    graph.settled().await?;
    assert_eq!(ids(&graph, "audit"), ["1"]);
    Ok(())
}
