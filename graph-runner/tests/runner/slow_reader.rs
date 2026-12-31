// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A reader that is too slow for its sender (S3, S5, G9), and the complete
//! restart that ends its error (B6, B7).

use drasi_graph_runner::{Doing, Failure, LostInput};
use drasi_scripted_components::{Hook, Keep};

use crate::host::{id, quiet, Host};

fn lost(failure: &Failure, sender: &str) -> bool {
    let input = LostInput {
        port: "in".to_owned(),
        sender: sender.to_owned(),
    };
    !failure.is_retryable()
        && matches!(failure, Failure::LostItsPlace(inputs) if *inputs == [input])
}

#[tokio::test(start_paused = true)]
async fn c2_each_reader_of_a_port_has_its_own_place() {
    let host = Host::two_readers(10).await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2", "3"]).await;
    gate.entered().await.expect("the step has begun");
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    assert!(host.received("email").is_empty());
    gate.release();
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
}

#[tokio::test(start_paused = true)]
async fn s3_g9_a_slow_reader_loses_its_place_and_nobody_waits_for_it() {
    let mut host = Host::two_readers(2).await;
    let gate = host.script("email").hold_step();
    for order in ["1", "2", "3", "4"] {
        // `email` still has "1", so "3" takes its place. The push is taken at once.
        host.push(order).await.expect("a push");
        quiet().await;
    }
    gate.entered().await.expect("the step has begun");
    assert_eq!(host.received("audit"), ["1", "2", "3", "4"]);
    assert!(lost(&host.failure("email").await, "orders"));
    assert_eq!(host.flow_of("email").doing, Doing::Failed);
    host.no_event().await;

    // The controller fails it. The start request of the user ends the error.
    host.fail("email").await;
    assert_eq!(host.script("email").count(Hook::Stop), 1);
    host.start("email").await;
    host.push("5").await.expect("a push");
    quiet().await;
    // It starts completely (B6), and its way is to start empty (B1).
    assert_eq!(host.received("email"), ["5"]);
    assert_eq!(host.received("audit"), ["1", "2", "3", "4", "5"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn s3_two_readers_can_lose_their_place_at_one_push() {
    let mut host = Host::two_readers(1).await;
    let gates = ["email", "audit"].map(|name| host.script(name).hold_step());
    host.push("1").await.expect("a push");
    for gate in gates {
        gate.entered().await.expect("the step has begun");
    }
    host.push("2").await.expect("a push");
    for name in ["email", "audit"] {
        assert!(lost(&host.failure(name).await, "orders"), "{name}");
        host.fail(name).await;
        host.start(name).await;
    }
    host.push("4").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["4"]);
    assert_eq!(host.received("audit"), ["4"]);
    host.no_event().await;
}

/// One thread, small buffers, and a source that never waits. Before a push that
/// would lose a reader the sender gives up its turn once, a model too.
#[tokio::test(start_paused = true)]
async fn s3_a_reader_that_only_needs_its_turn_is_not_lost() {
    let mut host = Host::new();
    host.source("orders", 2).await;
    host.model("big-orders", "orders", 1).await;
    host.reaction("email", "big-orders").await;
    let before = host.runner.graph_time();
    for n in 0..1_000 {
        host.push(&n.to_string()).await.expect("a push");
    }
    // No push took any time.
    assert_eq!(host.runner.graph_time(), before);
    quiet().await;
    assert_eq!(host.received("email").len(), 1_000);
    host.no_event().await;
}

/// The same with one place in every buffer, when the runtime has the time for a record
/// between two pushes. Without it a line of such buffers has no promise.
#[tokio::test(start_paused = true)]
async fn s3_a_line_of_buffers_of_one_record_loses_nobody_when_each_push_has_its_time() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.model("big-orders", "orders", 1).await;
    host.model("large", "big-orders", 1).await;
    host.reaction("email", "large").await;
    let expected: Vec<String> = (0..100).map(|n| n.to_string()).collect();
    for order in &expected {
        host.push(order).await.expect("a push");
        quiet().await;
    }
    assert_eq!(host.received("email"), expected);
    host.no_event().await;

    // The one that is stuck is lost, and the others go on.
    let _gate = host.script("large").hold_step();
    host.pushes(["a", "b"]).await;
    quiet().await;
    host.pushes(["c"]).await;
    assert!(lost(&host.failure("large").await, "big-orders"));
    quiet().await;
    assert_eq!(host.received("big-orders").len(), 103);
    host.no_event().await;
}

/// It is one turn, and no wait.
#[tokio::test(start_paused = true)]
async fn s3_a_reader_that_is_stuck_is_lost_after_the_one_turn() {
    let mut host = Host::two_readers(2).await;
    let _gate = host.script("email").hold_step();
    let before = host.runner.graph_time();
    host.pushes(["1", "2", "3", "4", "5"]).await;
    assert_eq!(host.runner.graph_time(), before);
    assert!(lost(&host.failure("email").await, "orders"));
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3", "4", "5"]);
    host.no_event().await;
}

/// The user sees the failure before the reader loads everything again.
#[tokio::test(start_paused = true)]
async fn s5_g9_a_reader_that_was_pushed_off_while_it_was_stopped_is_failed_at_its_start() {
    let mut host = Host::two_readers(1).await;
    host.stop("email").await;
    host.pushes(["1"]).await;
    quiet().await;
    host.pushes(["2"]).await;
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2"]);
    host.no_event().await;

    host.start("email").await;
    assert!(lost(&host.failure("email").await, "orders"));
    host.fail("email").await;
    // No `run` and no step came between `start` and `stop`.
    assert_eq!(host.script("email").count(Hook::Run), 1);
    host.start("email").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["3"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b6_b7_a_complete_restart_throws_the_state_away_and_goes_on_down_the_line() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.model("big-orders", "orders", 10).await;
    host.reaction("email", "big-orders").await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    host.push("1").await.expect("a push");
    quiet().await;
    let gate = model.hold_step();
    host.push("2").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.push("3").await.expect("a push");
    assert!(lost(&host.failure("big-orders").await, "orders"));
    host.fail("big-orders").await;
    host.start("big-orders").await;
    host.push("4").await.expect("a push");
    quiet().await;
    let records = host.script("email").records();
    let seen: Vec<_> = records
        .iter()
        .map(|record| {
            let count = record.changes()[0].number("count");
            (record.id().position().number(), count)
        })
        .collect();
    // The count and the numbers begin again, and `email` is not in error for it.
    assert_eq!(seen, [(1, Some(1.0)), (1, Some(1.0))]);
    assert!(records[1].id().position() > records[0].id().position());
    assert_eq!(host.script("email").count(Hook::Stop), 0);
    host.no_event().await;
}

/// A reader that has started misses nothing, though its own task had no turn yet.
#[tokio::test(start_paused = true)]
async fn b1_a_reader_that_starts_empty_gets_every_record_after_its_start() {
    let mut host = Host::two_readers(10).await;
    host.stop("email").await;
    host.build("email", false);
    host.push("1").await.expect("a push");
    host.start_now("email").await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["2"]);
    assert_eq!(host.received("audit"), ["1", "2"]);
    host.no_event().await;
}

/// S4, S7: the graph calls `email` slow once, when it still has the oldest record of a full
/// buffer, and again only after it had processed everything.
#[tokio::test(start_paused = true)]
async fn s4_s7_a_slow_reader_is_told_once_until_it_has_caught_up() {
    let mut host = Host::two_readers(3).await;
    for round in 0..2 {
        let gate = host.script("email").hold_step();
        for order in 0..3 {
            let order = format!("{round}-{order}");
            host.push(&order).await.expect("a push");
            quiet().await;
        }
        gate.entered().await.expect("the step has begun");
        let slow = format!("{} is slow for in of orders", id("email"));
        assert_eq!(host.told_behind().await, [slow]);
        gate.release();
        quiet().await;
        assert!(host.told_behind().await.is_empty());
    }
    host.no_event().await;
}

/// S3, G9: `email` is stopped and loses its place. The controller hears of it then, and the
/// next start is answered with the failure.
#[tokio::test(start_paused = true)]
async fn s3_g9_a_stopped_reader_that_loses_its_place_is_told_once() {
    let mut host = Host::two_readers(2).await;
    host.stop("email").await;
    for order in ["1", "2", "3", "4"] {
        host.push(order).await.expect("a push");
        quiet().await;
    }
    let lost_it = format!("{} lost in of orders", id("email"));
    assert_eq!(host.told_behind().await, [lost_it]);
    host.start("email").await;
    assert!(lost(&host.failure("email").await, "orders"));
    host.fail("email").await;
    host.push("5").await.expect("a push");
    assert!(host.told_behind().await.is_empty());
}
