// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The exchange of an object (G5, G6, UF2), what an old object can still do, and
//! a controller that goes away.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{RunnerError, StartedBy};
use drasi_scripted_components::Keep;

use crate::host::{id, orders, quiet, Host};

fn counts(host: &Host) -> Vec<Option<f64>> {
    let received = host.script("email").received();
    let counts = received.iter().map(|change| change.number("count"));
    counts.collect()
}

/// `big-orders` has counted two orders, and is stopped.
async fn with_a_count_of_two() -> Host {
    let mut host = Host::line().await;
    host.script("big-orders").keep(Keep::Count);
    host.pushes(["1", "2"]).await;
    quiet().await;
    host.stop("big-orders").await;
    host
}

/// The controller forgets the old object first, and then says that the new one
/// keeps the data.
#[tokio::test(start_paused = true)]
async fn g6_an_object_after_none_cannot_keep_the_data() {
    let mut host = with_a_count_of_two().await;
    host.object_gone("big-orders").expect("it is gone");
    let refused = host.try_build("big-orders", true);
    assert!(
        matches!(refused, Err(RunnerError::NoDataToKeep(_))),
        "{refused:?}"
    );
    host.begins("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host), [Some(1.0), Some(2.0), Some(1.0)]);
    host.no_event().await;
}

/// The controller has the new object already when it disposes of the old one.
#[tokio::test(start_paused = true)]
async fn g6_uf2_the_old_object_that_is_gone_does_not_take_the_new_one_with_it() {
    let mut host = with_a_count_of_two().await;
    let old = host.numbers["big-orders"];
    host.build("big-orders", true);
    let refused = host.runner.object_gone(&id("big-orders"), old);
    assert!(
        matches!(&refused, Err(RunnerError::NotItsObject { object, .. }) if *object == old),
        "{refused:?}"
    );
    host.start("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host), [Some(1.0), Some(2.0), Some(3.0)]);
    // An object that is gone is not gone twice.
    host.stop("big-orders").await;
    host.object_gone("big-orders").expect("it is gone");
    assert!(host.object_gone("big-orders").is_err());
    host.no_event().await;
}

/// The one way back is a new object, with the plan that the component had.
#[tokio::test(start_paused = true)]
async fn g5_a_component_that_has_left_comes_back_with_a_new_object() {
    let mut host = with_a_count_of_two().await;
    host.leaves("big-orders").await;
    assert!(host.runner.remove(&id("big-orders")).is_err());
    host.begins("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host), [Some(1.0), Some(2.0), Some(1.0)]);
    host.no_event().await;
}

/// `out` was made for work that has ended.
async fn answers_nothing(out: &Outputs) {
    let last = out.state().get::<u64>("last").await;
    assert!(last.is_err(), "{last:?}");
    let port = out.port("out");
    assert!(matches!(port, Err(PushError::NotRunning)));
    let pushed = out.push("out", orders(["lost"])).with_state("last", 9);
    assert!(matches!(pushed.await, Err(PushError::NotRunning)));
}

/// A source gives `last` to its state, and a thread that it does not end keeps its
/// outputs.
async fn leaked(host: &mut Host, last: u64) -> Outputs {
    let out = host.script("orders").outputs().await.expect("`run`");
    let pushed = out.push("out", orders(["1"])).with_state("last", last);
    pushed.await.expect("a push");
    let read = out.state().get::<u64>("last").await;
    assert_eq!(read.expect("its own state"), Some(last));
    assert_eq!(out.port("out").expect("a port").size(), 100);
    out
}

#[tokio::test(start_paused = true)]
async fn c7_g5_outputs_that_outlive_a_component_do_not_reach_the_one_in_its_place() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    let out = leaked(&mut host, 1).await;
    host.stop("orders").await;
    answers_nothing(&out).await;
    host.leaves("orders").await;
    host.runner.remove(&id("orders")).expect("removed");

    host.source("returns", 100).await;
    host.reaction("email", "returns").await;
    let returns = host.script("returns").outputs().await.expect("`run`");
    let gate = host.script("email").hold_step();
    for n in 0..50 {
        let order = orders([&*n.to_string()]);
        let pushed = returns.push("out", order).with_state("last", n);
        pushed.await.expect("a push");
    }
    answers_nothing(&out).await;
    gate.release();
    quiet().await;
    assert_eq!(host.received("email").len(), 50);
    let last = returns.state().get::<u64>("last").await;
    assert_eq!(last.expect("the state"), Some(49));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c7_g6_outputs_of_an_old_object_do_not_reach_the_new_one() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    let first = leaked(&mut host, 1).await;
    host.stop("orders").await;
    host.start("orders").await;
    answers_nothing(&first).await;
    let second = leaked(&mut host, 2).await;
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    let third = leaked(&mut host, 3).await;
    answers_nothing(&first).await;
    answers_nothing(&second).await;
    let last = third.state().get::<u64>("last").await;
    assert_eq!(last.expect("the state"), Some(3));
    assert_eq!(third.port("out").expect("a port").size(), 100);
}

#[tokio::test(start_paused = true)]
async fn c7_a_port_that_a_step_gave_away_answers_nothing_after_the_work() {
    let mut host = Host::line().await;
    host.push("1").await.expect("a push");
    quiet().await;
    let port = host.script("big-orders").port("out").await;
    let port = port.expect("a port");
    assert_eq!(port.size(), 100);
    host.stop("big-orders").await;
    assert_eq!(port.size(), 0);
    host.start("big-orders").await;
    assert!(port.resize(1).await.is_err());
    assert!(port.readers().is_empty());
}

/// An object that comes back to nobody is lost, so no call lets that happen.
#[tokio::test(start_paused = true)]
async fn an_object_is_not_taken_when_nobody_reads_the_events() {
    let mut host = Host::line().await;
    host.stop("email").await;
    host.drops_the_events();
    let refused = host.try_start("email", StartedBy::Person).await;
    assert!(
        matches!(refused, Err(RunnerError::NobodyReadsTheEvents)),
        "{refused:?}"
    );
    host.object("email");
    let nobody = |answer: Result<(), RunnerError>| {
        assert!(
            matches!(answer, Err(RunnerError::NobodyReadsTheEvents)),
            "{answer:?}"
        );
    };
    for mode in [StopMode::Drain, StopMode::Abort] {
        nobody(host.runner.stops(&id("orders"), mode));
    }
    nobody(host.runner.pauses(&id("orders")));
    // `orders` works on, and nothing is lost.
    host.push("1").await.expect("a push");
}

// ---- A connection that comes or goes at a reader with an object (B1, G6)

#[tokio::test(start_paused = true)]
async fn g6_a_reader_that_has_never_run_keeps_its_object_when_a_connection_comes_or_goes() {
    let mut host = Host::new();
    host.source("returns", 10).await;
    host.add::<drasi_scripted_components::ScriptedReaction>("email", 1);
    host.connect("email", "returns");
    host.build("email", false);
    host.runner
        .disconnect(&host.input("email", "returns"))
        .expect("it has never run");
    host.source("orders", 10).await;
    host.connect("email", "orders");
    host.push("1").await.expect("a push");
    host.start("email").await;
    host.push("2").await.expect("a push");
    quiet().await;
    // The first object, and it starts empty.
    assert_eq!(host.script("email").objects().len(), 1);
    assert_eq!(host.received("email"), ["2"]);

    // It has run, so it needs a new object.
    host.stop("email").await;
    let refused = host.runner.disconnect(&host.input("email", "orders"));
    assert!(
        matches!(refused, Err(RunnerError::ReaderHasRun(_))),
        "{refused:?}"
    );
    host.source("more", 10).await;
    let more = drasi_graph_runner::Input {
        in_port: "more".to_owned(),
        ..host.input("email", "more")
    };
    assert!(host.runner.connect(&more).is_err());
    // So does an object that keeps the data of one that has run.
    host.build("email", true);
    assert!(host
        .runner
        .disconnect(&host.input("email", "orders"))
        .is_err());
    host.build("email", false);
    host.runner
        .disconnect(&host.input("email", "orders"))
        .expect("this object has never run");
    host.no_event().await;
}

/// `big-orders` is built and waits for `orders`, which is not in the graph yet.
#[tokio::test(start_paused = true)]
async fn b1_an_object_that_was_built_before_its_sender_came_stays() {
    let mut host = Host::new();
    host.add::<drasi_scripted_components::ScriptedModel>("big-orders", 10);
    host.build("big-orders", false);
    host.source("orders", 10).await;
    host.connect("big-orders", "orders");
    host.start("big-orders").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.script("big-orders").objects().len(), 1);
    assert_eq!(host.received("big-orders"), ["1"]);
    host.no_event().await;
}
