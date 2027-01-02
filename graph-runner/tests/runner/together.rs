// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! L1, L2: the graph goes on writing while its store syncs, and one answer of the store is for
//! every write that was applied when it was asked. `disk` holds its answers here.

use std::sync::{atomic::Ordering::SeqCst, Arc, Mutex};

use drasi_contracts::sync::MutexExt;
use drasi_graph_runner::{Doing, Options};
use drasi_scripted_components::ScriptedReaction;

use crate::{
    edges::answer,
    host::{id, quiet},
    logged::{waits, Logged},
    one_write::stock_alone,
};

const FIVE: [&str; 5] = ["o1", "o2", "o3", "o4", "o5"];

/// `orders` without a reader: each push is one write, and there is no other.
async fn orders_alone(steps_behind: usize) -> Logged {
    let mut graph = Logged::new(steps_behind).await;
    graph.source("orders", 100).await;
    graph
}

/// The first answer is for the first push, which was alone when the store was asked. The next one
/// is for all the others.
#[tokio::test(start_paused = true)]
async fn l1_l3_one_answer_is_for_every_write_that_was_applied() {
    let graph = orders_alone(5).await;
    let before = graph.disk.writes();
    let (one, two) = (graph.disk.hold_stored(), graph.disk.hold_stored());
    let told = Arc::<Mutex<Vec<_>>>::default();
    for order in FIVE {
        let (push, told) = (graph.push_beside("orders", order), told.clone());
        tokio::spawn(async move {
            answer(push).await.expect("a push");
            told.lock_recover().push(order);
        });
    }
    one.entered().await.expect("asked");
    quiet().await;
    assert_eq!(graph.disk.writes(), before + 5);
    assert!(told.lock_recover().is_empty());
    one.release();
    two.entered().await.expect("asked again");
    quiet().await;
    assert_eq!(*told.lock_recover(), ["o1"]);
    two.release();
    graph.is_stored().await;
    quiet().await;
    assert_eq!(*told.lock_recover(), FIVE);
    let asked = graph.written.asked.lock_recover();
    assert!(asked.ends_with(&[before + 1, before + 5]), "{asked:?}");
}

/// The store has more than it was asked for, and nobody asks for the rest.
#[tokio::test(start_paused = true)]
async fn l1_an_answer_counts_for_every_write_that_it_names() {
    let graph = orders_alone(5).await;
    let before = graph.disk.writes();
    graph.written.syncs_late.store(true, SeqCst);
    let held = graph.disk.hold_stored();
    let pushes = graph.pushes_beside(FIVE);
    held.entered().await.expect("asked");
    quiet().await;
    held.release();
    pushes.await.expect("pushed");
    let asked = graph.written.asked.lock_recover();
    assert_eq!(asked.last(), Some(&(before + 1)));
}

#[tokio::test(start_paused = true)]
async fn l2_applied_writes_are_steps_that_the_store_does_not_have() {
    let graph = orders_alone(3).await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_stored();
    let pushes = graph.pushes_beside(["o1", "o2", "o3", "o4"]);
    held.entered().await.expect("asked");
    quiet().await;
    let now = graph.now();
    assert_eq!((graph.disk.writes(), now.not_stored), (before + 3, 3));
    assert_eq!((graph.pushed(), now.waiting), (3, vec![id("orders")]));
    held.release();
    pushes.await.expect("pushed");
    assert_eq!(graph.disk.writes(), before + 4);
}

/// Every write is applied, and the store has not said that it has one.
#[tokio::test(start_paused = true)]
async fn l3_l6_a15_who_waits_for_the_store_waits_for_the_sync() {
    let mut graph = Logged::new(9).await;
    graph.source("orders", 2).await;
    graph.reads::<ScriptedReaction>("email", "orders").await;
    graph.is_built::<ScriptedReaction>("audit", "orders").await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_stored();
    let pushes = ["o1", "o2", "o3"].map(|order| graph.push_beside("orders", order));
    held.entered().await.expect("asked");
    quiet().await;
    // The third one would drop the first one out of the buffer.
    assert_eq!((graph.disk.writes(), graph.pushed()), (before + 2, 2));
    graph.host.start("audit").await;
    quiet().await;
    assert_eq!(graph.now().not_stored as u64, graph.disk.writes() - before);
    assert_eq!(graph.host.received("email"), Vec::<String>::new());
    assert_eq!(graph.doing("audit"), Doing::Starts);
    assert_eq!(
        graph.now().waiting,
        [id("orders"), id("email"), id("audit")]
    );
    held.release();
    for push in pushes {
        answer(push).await.expect("a push");
    }
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2", "o3"]);
    assert_eq!(graph.doing("audit"), Doing::Processes);
}

/// `big-orders` has an index. Its next session begins when its last write is applied.
#[tokio::test(start_paused = true)]
async fn c6_a_component_goes_on_while_the_store_syncs() {
    let graph = stock_alone(9, Options::default()).await;
    let before = graph.disk.writes();
    let held = graph.disk.hold_stored();
    let pushes = graph.pushes_beside(["o1", "o2", "o3"]);
    held.entered().await.expect("asked");
    quiet().await;
    // The three pushes, and the three steps.
    assert_eq!((graph.sent(), graph.disk.writes()), (3, before + 6));
    assert_eq!(graph.now().not_stored, 6);
    held.release();
    pushes.await.expect("pushed");
}

enum End {
    /// The fourth write is not applied.
    Fails,
    /// The process ends at it, or when the store has it and nobody heard that.
    At,
    After,
}

/// Three writes are applied, and the store has said of the first `stored` ones that it has them.
/// The next process goes on from what the log has: the first orders, each of them once.
#[tokio::test(start_paused = true)]
async fn l1_l4_a_write_that_fails_behind_others_leaves_a_beginning_of_the_line() {
    for stored in [0, 1] {
        for (end, more) in [(End::Fails, 0), (End::At, 0), (End::After, 4 - stored)] {
            let mut graph = Logged::new(9).await;
            graph.source("orders", 100).await;
            graph.has_a_paused_reader("orders").await;
            for _ in 0..stored {
                graph.disk.hold_stored().release();
            }
            let _no_answer = graph.disk.hold_stored();
            match end {
                End::Fails => graph.disk.fail_write(4),
                End::At => graph.disk.crash_at_write(4),
                End::After => graph.disk.crash_after_write(4),
            }
            let pushes = FIVE.map(|order| graph.push_beside("orders", order));
            quiet().await;
            // The graph has ended at once, and who has no answer yet has this one.
            assert!(graph.host.runner.line().is_err());
            for (at, push) in pushes.into_iter().enumerate() {
                assert_eq!(answer(push).await.is_ok(), at < stored, "{at}");
            }
            graph.crashes(9).await;
            graph.all_go_on(&["orders", "email"]).await;
            graph.host.push("last").await.expect("a push");
            graph.is_stored().await;
            let mut expected = FIVE[..stored + more].to_vec();
            expected.push("last");
            assert_eq!(graph.host.received("email"), expected);
        }
    }
}

/// Also when the write after it has failed: nothing of the runner uses the log after `close`.
#[tokio::test(start_paused = true)]
async fn l1_a_runner_that_closes_waits_for_the_last_sync() {
    for fails in [false, true] {
        let graph = orders_alone(5).await;
        let held = graph.disk.hold_stored();
        if fails {
            graph.disk.fail_write(2);
        }
        let pushes = ["o1", "o2"].map(|order| graph.push_beside("orders", order));
        held.entered().await.expect("asked");
        quiet().await;
        let applied = graph.disk.writes();
        let runner = graph.host.runner.clone();
        let mut closes = Box::pin(runner.close());
        assert!(waits(&mut closes).await);
        quiet().await;
        assert!(waits(&mut closes).await, "{fails}");
        held.release();
        closes.await;
        assert_eq!(graph.written.log.stored_through(), applied);
        for push in pushes {
            assert_eq!(answer(push).await.is_err(), fails);
        }
    }
}
