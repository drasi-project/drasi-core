// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The join of a component with several inputs (C5). `left` and `right` feed
//! `joined`, and `audit` reads `left` too.

use std::sync::{
    atomic::{AtomicU64, Ordering::SeqCst},
    Arc,
};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Doing, Observed, Options, Switch};
use drasi_scripted_components::{ScriptedModel, ScriptedSource};
use serde_json::json;
use tokio::time::{sleep_until, Instant};

use crate::{
    host::{id, order, quiet, Host},
    observed::replays,
};

const WINDOW: Duration = Duration::from_millis(200);

/// Sends the records, by sender, id and Source Time, and lets nobody read them
/// before all are there.
async fn push_together(host: &Host, records: &[(&str, &str, u64)]) {
    host.command("joined", Command::Stop);
    for (sender, id, time) in records {
        host.push_at(sender, id, *time).await;
    }
    host.command("joined", Command::Start);
    quiet().await;
}

#[tokio::test(start_paused = true)]
async fn c5_the_join_takes_the_earliest_record_of_its_senders() {
    let mut host = Host::joined(Duration::ZERO).await;
    let records = [
        ("left", "10", 10),
        ("left", "30", 30),
        ("right", "20", 20),
        ("right", "40", 40),
    ];
    push_together(&host, &records).await;
    assert_eq!(host.received("joined"), ["10", "20", "30", "40"]);
    let records = host.script("joined").records();
    let ports: Vec<_> = records.iter().map(Record::port).collect();
    assert_eq!(ports, ["l", "r", "l", "r"]);
    assert!(!records.iter().any(Record::is_late));
    // The join of `joined` does not matter to another reader of `left`.
    assert_eq!(host.received("audit"), ["10", "30"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c5_the_join_keeps_the_order_of_each_sender() {
    let host = Host::joined(Duration::ZERO).await;
    // `left` sent the later one first.
    let records = [("left", "30", 30), ("left", "10", 10), ("right", "20", 20)];
    push_together(&host, &records).await;
    assert_eq!(host.received("joined"), ["20", "30", "10"]);
    let records = host.script("joined").records();
    let late: Vec<_> = records.iter().map(Record::is_late).collect();
    assert_eq!(late, [false, false, true]);
    assert_eq!(host.flow_of("joined").late, 1);
}

#[tokio::test(start_paused = true)]
async fn c5_the_join_waits_for_a_sender_that_lags_and_the_earlier_record_goes_first() {
    let host = Host::joined(WINDOW).await;
    host.push_at("right", "20", 20).await;
    sleep(Duration::from_millis(100)).await;
    assert!(host.received("joined").is_empty());
    host.push_at("left", "10", 10).await;
    quiet().await;
    // Both senders have a record, so nothing waits.
    assert_eq!(host.received("joined"), ["10"]);
    assert_eq!(host.received("audit"), ["10"]);
    // Now `left` lags again. "20" waits the rest of its window, from when it arrived.
    sleep(Duration::from_millis(90)).await;
    assert_eq!(host.received("joined"), ["10"]);
    sleep(Duration::from_millis(20)).await;
    assert_eq!(host.received("joined"), ["10", "20"]);
    assert_eq!(host.flow_of("joined").late, 0);
}

#[tokio::test(start_paused = true)]
async fn c5_after_its_window_the_join_goes_on_and_an_earlier_record_comes_late() {
    let mut host = Host::joined(WINDOW).await;
    // The time in which no join waited does not count.
    sleep(Duration::from_secs(5)).await;
    host.push_at("right", "20", 20).await;
    sleep(WINDOW - Duration::from_millis(2)).await;
    assert!(host.received("joined").is_empty());
    sleep(Duration::from_millis(4)).await;
    assert_eq!(host.received("joined"), ["20"]);

    host.push_at("left", "10", 10).await;
    sleep(WINDOW * 2).await;
    let records = host.script("joined").records();
    let late: Vec<_> = records.iter().map(Record::is_late).collect();
    assert_eq!(host.received("joined"), ["20", "10"]);
    assert_eq!(late, [false, true]);
    assert_eq!(host.flow_of("joined").late, 1);
    host.no_event().await;
}

/// The window of a record counts from its arrival. So behind a quiet `left`, `joined`
/// takes all three records of `right` after one window.
#[tokio::test(start_paused = true)]
async fn c5_records_that_arrived_together_wait_one_window_together() {
    let host = Host::joined(WINDOW).await;
    for (id, time) in [("1", 1), ("2", 2), ("3", 3)] {
        host.push_at("right", id, time).await;
    }
    sleep(WINDOW - Duration::from_millis(2)).await;
    assert!(host.received("joined").is_empty());
    sleep(Duration::from_millis(4)).await;
    assert_eq!(host.received("joined"), ["1", "2", "3"]);
}

/// `left` is quiet, and `right` sends a record in every 50 ms.
#[tokio::test(start_paused = true)]
async fn c5_each_record_reaches_the_reader_one_window_after_it_arrived() {
    let host = Host::joined(WINDOW).await;
    let begin = Instant::now();
    let at = |ms: u64| sleep_until(begin + Duration::from_millis(ms));
    for slot in 0..=9_u64 {
        let now = slot * 50;
        at(now).await;
        if slot < 6 {
            host.push_at("right", &slot.to_string(), slot).await;
        }
        // The record that came 200 ms ago is there now, and no later one.
        let come = slot.saturating_sub(3).min(6);
        let come: Vec<String> = (0..come).map(|n| n.to_string()).collect();
        at(now + 3).await;
        assert_eq!(host.received("joined"), come, "at {now} ms");
        at(now + 47).await;
        assert_eq!(host.received("joined"), come, "at {now} ms");
    }
    assert_eq!(host.flow_of("joined").late, 0);
}

/// `other` waits for `left` too, and so the records of `right` get older while the switch of
/// `joined` is off. That time does not count for `joined`: `left` has one window more.
#[tokio::test(start_paused = true)]
async fn c5_the_window_counts_from_when_the_reader_works_again() {
    let mut host = Host::joined(WINDOW).await;
    host.add_with::<ScriptedModel>("other", 100, json!({"inputs": ["l", "r"]}), |plan| {
        plan.start = drasi_graph_runner::Start::Empty;
        plan.reorder_window = WINDOW * 100;
    });
    host.connect_to("other", "l", "left");
    host.connect_to("other", "r", "right");
    host.begins("other").await;
    host.command("joined", Command::Stop);
    host.push_at("right", "20", 20).await;
    host.push_at("right", "30", 30).await;
    sleep(WINDOW * 3).await;
    assert!(host.received("joined").is_empty());

    host.command("joined", Command::Start);
    sleep(WINDOW / 2).await;
    assert!(host.received("joined").is_empty());
    host.push_at("left", "10", 10).await;
    quiet().await;
    assert_eq!(host.received("joined"), ["10"]);
    sleep(WINDOW / 2 - Duration::from_millis(2)).await;
    assert_eq!(host.received("joined"), ["10"]);
    sleep(Duration::from_millis(4)).await;
    assert_eq!(host.received("joined"), ["10", "20", "30"]);
    assert_eq!(host.flow_of("joined").late, 0);
}

/// `left` is quiet, and `right` sends a record in every 50 ms, for twenty windows. The buffer of
/// `right` holds what it sends in one window, and one record more.
#[tokio::test(start_paused = true)]
async fn c5_s3_a_steady_sender_does_not_drop_a_reader_that_waits_for_a_quiet_one() {
    let mut host = Host::joined_with(WINDOW, 5).await;
    let begin = Instant::now();
    let mut sent = Vec::new();
    for n in 0..80_u64 {
        sleep_until(begin + Duration::from_millis(n * 50)).await;
        host.push_at("right", &n.to_string(), n).await;
        sent.push(n.to_string());
        assert_eq!(host.flow_of("joined").doing, Doing::Processes, "{n}");
    }
    sleep(WINDOW * 2).await;
    assert_eq!(host.received("joined"), sent);
    assert_eq!(host.flow_of("joined").late, 0);
    host.no_event().await;
}

/// The step for "1" lasts from 200 to 300 ms. "2" came at 50 ms, so its window ends in that step.
#[tokio::test(start_paused = true)]
async fn c5_a_record_whose_window_ends_in_a_step_comes_right_after_the_step() {
    let host = Host::joined(WINDOW).await;
    let begin = Instant::now();
    let at = |ms: u64| sleep_until(begin + Duration::from_millis(ms));
    let gate = host.script("joined").hold_step();
    host.push_at("right", "1", 1).await;
    at(50).await;
    host.push_at("right", "2", 2).await;
    gate.entered().await.expect("the step for \"1\"");
    let entered = begin.elapsed().as_millis();
    assert!((200..=202).contains(&entered), "{entered}");
    at(300).await;
    assert!(host.received("joined").len() < 2);
    gate.release();
    quiet().await;
    assert_eq!(host.received("joined"), ["1", "2"]);
}

/// As above, and each step of `joined` lasts 30 ms. It is still faster than `right`.
#[tokio::test(start_paused = true)]
async fn c5_s3_the_steps_of_a_reader_that_waits_for_a_quiet_sender_do_not_put_it_behind() {
    let mut host = Host::joined_with(WINDOW, 5).await;
    let begin = Instant::now();
    let script = host.script("joined");
    let mut gate = script.hold_step();
    let steps = tokio::spawn(async move {
        while gate.entered().await.is_ok() {
            sleep(Duration::from_millis(30)).await;
            let next = script.hold_step();
            std::mem::replace(&mut gate, next).release();
        }
    });
    let mut sent = Vec::new();
    for n in 0..80_u64 {
        sleep_until(begin + Duration::from_millis(n * 50)).await;
        host.push_at("right", &n.to_string(), n).await;
        sent.push(n.to_string());
        assert_eq!(host.flow_of("joined").doing, Doing::Processes, "{n}");
    }
    sleep(WINDOW * 2).await;
    assert_eq!(host.received("joined"), sent);
    // Every step was held for its 30 ms.
    assert!(!steps.is_finished());
    steps.abort();
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c5_a_component_with_one_input_never_waits_its_window() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add_with::<ScriptedModel>("big-orders", 10, json!({}), |plan| {
        plan.start = drasi_graph_runner::Start::Empty;
        plan.reorder_window = Duration::from_secs(3600);
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    let before = host.runner.graph_time();
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    assert_eq!(host.received("big-orders"), ["1", "2", "3"]);
    let waited = host.runner.graph_time().as_millis() - before.as_millis();
    assert!(waited <= 2, "{waited} ms");
    host.no_event().await;
}

/// Time passes for `joined` until it has worked for its window, and for a record until it is as old as
/// the window. Then the clock of the flow stands still. A long window ends too.
#[tokio::test(start_paused = true)]
async fn c5_a_tick_is_a_millisecond_and_comes_while_a_record_or_a_join_is_younger_than_the_window()
{
    let mut host = Host::joined(Duration::from_secs(600)).await;
    let ticks = |host: &mut Host| {
        let mut ticks = Vec::new();
        while let Ok(action) = host.observed.try_recv() {
            if let Observed::Tick(n) = action {
                ticks.push(n);
            }
        }
        ticks
    };
    // Each look at the flow gives it the ticks up to now.
    let _ = host.flow_of("joined");
    let begun = ticks(&mut host).iter().sum::<u64>();
    let before = host.runner.graph_time().as_millis();
    sleep(Duration::from_secs(60)).await;
    let _ = host.flow_of("joined");
    let passed = host.runner.graph_time().as_millis() - before;
    let first = ticks(&mut host).iter().sum::<u64>();
    assert_eq!(first, passed);
    sleep(Duration::from_secs(600)).await;
    let _ = host.flow_of("joined");
    let rest = ticks(&mut host).iter().sum::<u64>();
    assert_eq!(begun + first + rest, 600_000);
    sleep(Duration::from_secs(60)).await;
    let _ = host.flow_of("joined");
    assert!(ticks(&mut host).is_empty());
    host.push_at("right", "1", 1).await;
    sleep(Duration::from_secs(601)).await;
    assert_eq!(host.received("joined"), ["1"]);
    let given = ticks(&mut host);
    assert_eq!(given.iter().sum::<u64>(), 600_000);
    // A wait gives its ticks a little at a time, so nobody waits long for the flow.
    assert!(given.iter().all(|n| *n <= 1_001), "{given:?}");
    sleep(Duration::from_secs(60)).await;
    let _ = host.flow_of("joined");
    assert!(ticks(&mut host).is_empty());
}

/// A12: a drain processes what the component may still process, also when the
/// join has to wait for it.
#[tokio::test(start_paused = true)]
async fn c5_f2_a_drain_is_over_after_the_window() {
    let mut host = Host::joined(WINDOW).await;
    host.push_at("right", "20", 20).await;
    quiet().await;
    host.command("joined", Command::Drain);
    quiet().await;
    assert_eq!(host.flow_of("joined").switch, Switch::Draining);
    sleep(WINDOW).await;
    assert_eq!(host.received("joined"), ["20"]);
    assert_eq!(host.flow_of("joined").switch, Switch::Off);
    host.no_event().await;
}

/// One sender, two of its OUT ports, one reader of both.
#[tokio::test(start_paused = true)]
async fn c5_the_order_of_one_sender_is_kept_over_two_of_its_ports() {
    let mut host = Host::new();
    let outputs = json!({"outputs": ["big", "small"]});
    host.add_with::<ScriptedSource>("orders", 10, outputs, |_| {});
    host.begins("orders").await;
    host.add_with::<ScriptedModel>("joined", 10, json!({"inputs": ["b", "s"]}), |plan| {
        plan.start = drasi_graph_runner::Start::Empty;
        plan.reorder_window = WINDOW;
    });
    host.connect_ports("joined", "b", "orders", "big");
    host.connect_ports("joined", "s", "orders", "small");
    host.begins("joined").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    // The same time, a later one, and one that goes back.
    let pushes = [
        ("small", "1", 5),
        ("big", "2", 5),
        ("small", "3", 5),
        ("big", "4", 9),
        ("small", "5", 7),
        ("big", "6", 7),
    ];
    for (port, id, time) in pushes {
        let change = order(id, 1).at(SourceTime::from_millis(time));
        out.push(port, change).await.expect("a push");
    }
    sleep(WINDOW * 10).await;
    assert_eq!(host.received("joined"), ["1", "2", "3", "4", "5", "6"]);
}

/// The laptop sleeps for eight hours, and the clock of the runtime stands still. While the
/// clock outside stands still or is behind, so does the Graph Time.
#[tokio::test(start_paused = true)]
async fn c8_the_graph_time_follows_the_clock_outside_forward_and_never_back() {
    let outside = Arc::new(AtomicU64::new(1_000_000));
    let read = outside.clone();
    let host = Host::with(Options {
        clock: Some(Arc::new(move || GraphTime::from_millis(read.load(SeqCst)))),
        ..Options::default()
    });
    let now = || host.runner.graph_time().as_millis();
    assert_eq!(now(), 1_000_000);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(now(), 1_000_000);
    outside.store(29_800_000, SeqCst);
    assert_eq!(now(), 29_800_000);
    outside.store(7, SeqCst);
    assert_eq!(now(), 29_800_000);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(now(), 29_800_000);
    outside.store(29_800_001, SeqCst);
    assert_eq!(now(), 29_800_001);
}

// ---- A sender that ceases (S1, S2)

#[tokio::test(start_paused = true)]
async fn s1_s2_when_one_sender_stops_the_reader_takes_the_other_only_up_to_that_time() {
    let mut host = Host::joined(WINDOW).await;
    host.reaction("email", "joined").await;
    let gate = host.script("joined").hold_step();
    host.push_at("left", "10", 10).await;
    host.push_at("right", "20", 20).await;
    gate.entered().await.expect("the step has begun");
    host.stop("left").await;
    host.push_at("right", "30", 30).await;
    gate.release();
    quiet().await;
    // "20" was logged before `left` ceased, and nobody waits a window for a
    // sender that does not run. "30" came after it.
    assert_eq!(host.received("email"), ["10", "20"]);
    assert_eq!(host.received("audit"), ["10"]);
    // S6: `joined` waits, so the rule goes on to its own reader.
    for reader in ["joined", "email", "audit"] {
        assert_eq!(host.flow_of(reader).doing, Doing::Waits, "{reader}");
    }
    sleep(WINDOW * 5).await;
    assert_eq!(host.received("joined"), ["10", "20"]);

    host.start("left").await;
    host.push_at("left", "25", 25).await;
    quiet().await;
    assert_eq!(host.received("email"), ["10", "20", "25"]);
    sleep(WINDOW * 2).await;
    assert_eq!(host.received("email"), ["10", "20", "25", "30"]);
    assert_eq!(host.flow_of("joined").late, 0);
    host.no_event().await;
}

/// S2: all the senders, not one of them.
#[tokio::test(start_paused = true)]
async fn s2_a_reader_goes_on_when_all_its_senders_run_again() {
    let mut host = Host::joined(Duration::ZERO).await;
    host.stop("left").await;
    host.stop("right").await;
    host.start("right").await;
    host.push_at("right", "1", 1).await;
    quiet().await;
    assert!(host.received("joined").is_empty());
    assert_eq!(host.flow_of("joined").doing, Doing::Waits);
    host.start("left").await;
    assert_eq!(host.received("joined"), ["1"]);
}

/// P5, G5: both leave in one change, and `right` is done later than `left`.
#[tokio::test(start_paused = true)]
async fn g5_a_reader_of_two_removed_senders_gets_the_output_of_both() {
    let mut host = Host::joined(Duration::ZERO).await;
    for sender in ["left", "right"] {
        let leaves = host.runner.begins_to_leave(&id(sender));
        leaves.expect("it leaves");
    }
    host.push_at("left", "1", 1).await;
    host.stop("left").await;
    host.push_at("right", "2", 2).await;
    host.stop("right").await;
    quiet().await;
    assert_eq!(host.received("joined"), ["1", "2"]);
    replays(&mut host, &["left", "right", "joined", "audit"]);
    host.no_event().await;
}

/// The reader is told, so it does not wait for the next record.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_goes_on_when_the_sender_that_it_waits_for_is_removed() {
    let mut host = Host::joined(Duration::ZERO).await;
    host.stop("left").await;
    host.push_at("right", "1", 1).await;
    quiet().await;
    assert_eq!(host.flow_of("joined").doing, Doing::Waits);
    let leaves = host.runner.begins_to_leave(&id("left"));
    leaves.expect("it leaves");
    quiet().await;
    assert_eq!(host.received("joined"), ["1"]);
    // The change is put back, so `left` comes back with its data.
    host.runner.stays(&id("left")).expect("it stays");
    host.push_at("right", "2", 2).await;
    quiet().await;
    assert_eq!(host.received("joined"), ["1"]);
    host.start("left").await;
    quiet().await;
    assert_eq!(host.received("joined"), ["1", "2"]);
    replays(&mut host, &["left", "right", "joined", "audit"]);
}
