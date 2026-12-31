// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a component waits for wakes it, and no timer has to: each test lets the
//! component wait, does the thing that it waits for, and gives the tasks their turns
//! while the clock stands still. A wake that is missing would show here also where a
//! timer hides it at other times.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Doing, Start, Switch};
use drasi_scripted_components::{Hook, ScriptedReaction};
use tokio::task::yield_now;

use crate::host::{id, quiet, Host};

/// So long that its end is no answer.
const HOUR: Duration = Duration::from_secs(3600);

/// The tasks have their turns until this holds. The clock is paused and moves only
/// when no task has anything to do, and this one always has.
async fn with_no_time(host: &Host, holds: impl Fn(&Host) -> bool) {
    let before = host.runner.graph_time();
    for _ in 0..10_000 {
        if holds(host) {
            break;
        }
        yield_now().await;
    }
    assert!(holds(host), "nothing woke the component");
    assert_eq!(host.runner.graph_time(), before);
}

#[tokio::test(start_paused = true)]
async fn c5_the_push_of_the_sender_that_lags_ends_the_wait_of_the_join() {
    let host = Host::joined(HOUR).await;
    for n in 1..=100_u64 {
        let (right, left) = ((n * 2).to_string(), (n * 2 - 1).to_string());
        host.push_at("right", &right, n * 2).await;
        quiet().await;
        // `left` has no record, so the later one of `right` waits.
        let had = host.received("joined").len();
        assert_eq!(had, if n == 1 { 0 } else { (n as usize - 1) * 2 - 1 });
        host.push_at("left", &left, n * 2 - 1).await;
        with_no_time(&host, |host| {
            host.received("joined").len() == n as usize * 2 - 1
        })
        .await;
    }
    assert_eq!(host.flow_of("joined").late, 0);
}

/// S1, S2: `left` that ceases ends the wait too, and so does its next start.
#[tokio::test(start_paused = true)]
async fn c5_s1_s2_a_sender_that_ceases_or_runs_again_ends_the_wait_of_the_join() {
    let mut host = Host::joined(HOUR).await;
    host.push_at("right", "1", 1).await;
    quiet().await;
    assert!(host.received("joined").is_empty());
    let stop = host.runner.stops(&id("left"), StopMode::Drain);
    stop.expect("a stop");
    with_no_time(&host, |host| host.received("joined") == ["1"]).await;
    host.stops_now("left", StopMode::Drain).await;

    host.push_at("right", "3", 3).await;
    quiet().await;
    assert_eq!(host.flow_of("joined").doing, Doing::Waits);
    host.start("left").await;
    host.push_at("left", "2", 2).await;
    with_no_time(&host, |host| host.received("joined") == ["1", "2"]).await;
}

/// No timer runs at all for a component with a window of zero.
#[tokio::test(start_paused = true)]
async fn c5_f2_without_a_window_a_push_a_start_and_a_command_each_wake_the_reader() {
    let mut host = Host::joined(Duration::ZERO).await;
    host.push_at("right", "1", 1).await;
    with_no_time(&host, |host| host.received("joined") == ["1"]).await;

    host.command("joined", Command::Stop);
    host.push_at("left", "2", 2).await;
    quiet().await;
    host.command("joined", Command::Start);
    with_no_time(&host, |host| host.received("joined") == ["1", "2"]).await;

    host.stop("left").await;
    host.push_at("right", "3", 3).await;
    quiet().await;
    assert_eq!(host.received("joined"), ["1", "2"]);
    host.start_now("left").await;
    with_no_time(&host, |host| host.received("joined") == ["1", "2", "3"]).await;
}

#[tokio::test(start_paused = true)]
async fn c5_f2_a_drain_that_waits_for_a_step_is_over_with_the_step() {
    let mut host = Host::joined(Duration::ZERO).await;
    let gate = host.script("joined").hold_step();
    host.push_at("right", "1", 1).await;
    gate.entered().await.expect("the step has begun");
    host.command("joined", Command::Drain);
    quiet().await;
    assert_eq!(host.flow_of("joined").switch, Switch::Draining);
    gate.release();
    with_no_time(&host, |host| host.flow_of("joined").switch == Switch::Off).await;
    host.no_event().await;
}

/// The runner has room for one notice at a time. The others come with the step that
/// makes the room.
#[tokio::test(start_paused = true)]
async fn c10_a_notice_that_waits_for_room_comes_with_the_step_that_makes_it() {
    let host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    let soon = Duration::from_secs(60);
    for key in ["a", "b", "c"] {
        model.notify("due", key, soon);
    }
    host.push("1").await.expect("a push");
    quiet().await;
    let gate = model.hold_step();
    sleep(soon * 2).await;
    gate.entered().await.expect("the step for `a`");
    gate.release();
    let all = ["1", "a", "b", "c"];
    with_no_time(&host, |host| host.received("email") == all).await;
}

/// B2: a sender that has nothing to do gives its present state, and the end of the load
/// of `email` lets it process what was sent meanwhile.
#[tokio::test(start_paused = true)]
async fn b2_the_ask_wakes_the_sender_and_the_end_of_the_load_wakes_the_reader() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let orders = host.script("orders");
    orders.present_state([crate::host::order("1", 100)]);
    host.add_with::<ScriptedReaction>("email", 1, serde_json::json!({}), |plan| {
        plan.start = Start::FromInputs;
    });
    host.connect("email", "orders");
    host.build("email", false);
    let gate = orders.hold(Hook::PresentState);
    host.start_now("email").await;
    gate.entered().await.expect("the ask");
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(host.flow_of("email").doing, Doing::Loads);
    gate.release();
    with_no_time(&host, |host| host.received("email") == ["1", "2"]).await;
}
