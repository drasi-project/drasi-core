// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Records go from a source through a continuous model to a reaction.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Failure, Input, MemoryState, RunnerError, StateRead};
use drasi_scripted_components::{Hook, Keep, ScriptedModel, ScriptedReaction, ScriptedSource};

use crate::host::{id, order, orders, quiet, Host, BEGIN};

#[tokio::test(start_paused = true)]
async fn c1_an_in_port_reads_one_out_port_that_is_there() {
    let mut host = Host::new();
    host.add::<ScriptedSource>("orders", 1);
    host.add::<ScriptedSource>("returns", 1);
    host.add::<ScriptedReaction>("email", 1);
    host.connect("email", "orders");
    let input = |sender: &str, out_port: &str, in_port: &str| Input {
        reader: id("email"),
        in_port: in_port.to_owned(),
        sender: id(sender),
        out_port: out_port.to_owned(),
    };
    let second = host.runner.connect(&input("returns", "out", "in"));
    assert!(matches!(second, Err(RunnerError::HasASender { .. })));
    let no_out = host.runner.connect(&input("returns", "lines", "in"));
    assert!(matches!(no_out, Err(RunnerError::NoSuchPort { .. })));
    let no_in = host.runner.connect(&input("returns", "out", "other"));
    assert!(matches!(no_in, Err(RunnerError::NoSuchPort { .. })));

    host.runner
        .disconnect(&input("orders", "out", "in"))
        .expect("connected");
    host.connect("email", "returns");
}

#[tokio::test(start_paused = true)]
async fn c2_what_a_source_pushes_comes_to_a_reaction_in_order() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.reaction("email", "orders").await;
    host.pushes(["1", "2", "3"]).await;
    let email = host.script("email");
    email.wait_records(3).await.expect("three records");
    let received = email.received();
    // C8: they had no time, and got the one of the push.
    let time = received[0].time().expect("a time");
    let pushed = orders(["1", "2", "3"]).into_iter();
    let pushed: Changes = pushed.map(|order| order.at(time)).collect();
    assert_eq!(received, pushed);
    assert!(email.records().iter().all(|record| record.port() == "in"));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c2_a_record_is_stored_once_and_shared_by_its_readers() {
    let host = Host::two_readers(10).await;
    host.push("1").await.expect("a push");
    quiet().await;
    let [email, audit] = ["email", "audit"].map(|name| host.script(name).records());
    // The same changes in the same place, not equal ones.
    assert!(std::ptr::eq(email[0].changes(), audit[0].changes()));
    assert_eq!(email[0].id(), audit[0].id());
}

#[tokio::test(start_paused = true)]
async fn c6_a_step_of_a_model_sends_what_it_wrote() {
    let host = Host::line().await;
    host.script("big-orders").push_when(|record| {
        let total = record.changes()[0].number("total");
        total >= Some(100.0)
    });
    let source = host.script("orders");
    for (id, total) in [("1", 250), ("2", 20), ("3", 100)] {
        source.push("out", order(id, total)).await.expect("a push");
    }
    quiet().await;
    assert_eq!(host.received("big-orders"), ["1", "2", "3"]);
    assert_eq!(host.received("email"), ["1", "3"]);
}

/// The host says where the state of a component is kept.
#[tokio::test(start_paused = true)]
async fn c7_a_component_uses_the_store_that_it_was_given_or_none() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let stores = ["big-orders", "rush-orders"].map(|name| {
        let store = std::sync::Arc::new(MemoryState::default());
        host.add_with::<ScriptedModel>(name, 10, serde_json::json!({}), |plan| {
            plan.state = Some(store.clone());
        });
        host.connect(name, "orders");
        store
    });
    host.script("big-orders").keep(Keep::Count);
    host.begins("big-orders").await;
    host.begins("rush-orders").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("rush-orders"), ["1"]);
    let [big, rush] = stores;
    assert!(big.read("", "count").await.expect("a read").is_some());
    assert!(rush.read("", "count").await.expect("a read").is_none());
}

#[tokio::test(start_paused = true)]
async fn c6_a_failed_step_keeps_nothing() {
    let mut host = Host::line().await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    model.fail_step(2, Error::retryable("no answer"));
    host.pushes(["1", "2", "3"]).await;

    let failure = host.failure("big-orders").await;
    let Failure::Step { record, error } = &failure else {
        panic!("not a step: {failure}");
    };
    assert!(failure.is_retryable());
    assert_eq!(
        (record.position().number(), error.to_string()),
        (2, "no answer".to_owned())
    );
    quiet().await;
    // The graph does not try the step again in place, and does not skip the record.
    assert_eq!(model.count(Hook::Step), 2);
    assert_eq!(host.script("email").records().len(), 1);

    host.fail("big-orders").await;
    host.start("big-orders").await;
    quiet().await;
    // The step counted `2` before it failed. That was undone, so the count is right.
    let counts = host.script("email").received();
    let counts: Vec<_> = counts.iter().map(|change| change.number("count")).collect();
    assert_eq!(counts, [Some(1.0), Some(2.0), Some(3.0)]);
    let again = &model.records()[1];
    assert_eq!(again.id(), record);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c6_a_step_that_is_dropped_keeps_nothing() {
    let mut host = Host::line().await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    let gate = model.hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");

    host.fail("big-orders").await;
    gate.release();
    quiet().await;
    assert!(host.script("email").records().is_empty());

    host.start("big-orders").await;
    quiet().await;
    let counts = host.script("email").received();
    assert_eq!(counts[0].number("count"), Some(1.0));
    assert_eq!(counts.len(), 1);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c8_a_record_has_the_time_of_its_change_or_the_graph_time() {
    let host = Host::line().await;
    let source = host.script("orders");
    let given = SourceTime::from_millis(5);
    let timed = order("1", 100).at(given);
    source.push("out", timed).await.expect("a push");
    quiet().await;
    let now = host.runner.graph_time();
    source.push("out", order("2", 100)).await.expect("a push");
    quiet().await;
    // What a model sends has the time of the record that caused it.
    let times: Vec<_> = host.script("email").records();
    let times: Vec<_> = times.iter().map(Record::source_time).collect();
    let stamped = SourceTime::from_millis(now.as_millis());
    assert!(now > BEGIN);
    assert_eq!(times, [given, stamped]);
}

/// The changes of a record that `email` got, with their times.
fn times(record: &Record) -> Vec<(&str, Option<SourceTime>)> {
    let changes = record.changes().iter();
    changes.map(|change| (change.id(), change.time())).collect()
}

#[tokio::test(start_paused = true)]
async fn c8_a_change_never_gets_the_time_of_its_neighbour() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    host.reaction("email", "orders").await;
    let source = host.script("orders");
    let given = SourceTime::from_millis(5000);
    let now = SourceTime::from_millis(host.runner.graph_time().as_millis());
    let push = [order("1", 100).at(given), order("2", 100)].to_vec();
    source.push("out", push).await.expect("a push");
    let push = [order("3", 100), order("4", 100).at(given)].to_vec();
    source.push("out", push).await.expect("a push");
    quiet().await;
    let records = host.script("email").records();
    assert_eq!(times(&records[0]), [("1", Some(given)), ("2", Some(now))]);
    assert_eq!(times(&records[1]), [("3", Some(now)), ("4", Some(given))]);
    // The time of a record is the one of its first change.
    let of_records = records.iter().map(Record::source_time);
    assert_eq!(of_records.collect::<Vec<_>>(), [given, now]);
}

/// What a step sends without a time has the time of the record that caused it, as
/// the record that it is in has (C5).
#[tokio::test(start_paused = true)]
async fn c8_what_a_step_sends_has_the_time_of_its_cause() {
    let host = Host::line().await;
    host.script("big-orders").keep(Keep::Count);
    host.push_at("orders", "1", 5000).await;
    quiet().await;
    let records = host.script("email").records();
    let given = SourceTime::from_millis(5000);
    assert_eq!(times(&records[0]), [("count", Some(given))]);
    assert_eq!(records[0].source_time(), given);
}

#[tokio::test(start_paused = true)]
async fn c5_a_record_that_is_earlier_than_the_one_before_is_marked_late() {
    let host = Host::line().await;
    let source = host.script("orders");
    for (id, time) in [("1", 20), ("2", 10), ("3", 30)] {
        let change = order(id, 100).at(SourceTime::from_millis(time));
        source.push("out", change).await.expect("a push");
    }
    quiet().await;
    let late = host.script("email").records();
    let late: Vec<_> = late.iter().map(Record::is_late).collect();
    assert_eq!(late, [false, true, false]);
    assert_eq!(host.flow_of("email").late, 1);
}

#[tokio::test(start_paused = true)]
async fn c9_the_id_of_a_record_leads_back_to_the_change_of_the_source() {
    let host = Host::line().await;
    host.pushes(["1", "2"]).await;
    quiet().await;
    let records = host.script("email").records();
    let last = records[1].id();
    assert_eq!(
        (last.component(), last.port(), last.position().number()),
        (&id("big-orders"), "out", 2)
    );
    let cause = last.cause().expect("the record of `orders`");
    assert_eq!((cause.component(), cause.cause()), (&id("orders"), None));
    assert_eq!(cause, host.script("big-orders").records()[1].id());
}

/// Real tasks on several threads, and many more records than one turn of a task.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn c2_c6_a_long_run_on_several_threads_loses_nothing() {
    const RECORDS: usize = 5_000;
    let mut host = Host::new();
    host.source("orders", RECORDS).await;
    host.model("big-orders", "orders", RECORDS).await;
    host.reaction("email", "big-orders").await;
    host.script("big-orders").keep(Keep::Count);
    let out = host.script("orders").outputs().await.expect("`run`");
    for n in 0..RECORDS {
        out.push("out", order(&n.to_string(), 1))
            .await
            .expect("a push");
    }
    let email = host.script("email");
    email.wait_records(RECORDS).await.expect("every record");
    let counts = email.received();
    let right = |(at, change): (usize, &Change)| change.number("count") == Some(at as f64 + 1.0);
    assert!(counts.iter().enumerate().all(right));
}

/// One thread, and a source that never waits: the readers get their turn.
#[tokio::test(start_paused = true)]
async fn s3_a_source_in_a_tight_loop_leaves_room_for_its_readers() {
    let mut host = Host::new();
    host.source("orders", 1_000).await;
    host.add::<ScriptedModel>("big-orders", 1_000);
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    // `run` finds all of them at its next turn.
    for n in 0..3_000 {
        let order = order(&n.to_string(), 1);
        host.script("orders").push_in_run("out", order);
    }
    quiet().await;
    assert_eq!(host.script("big-orders").records().len(), 3_000);
    host.no_event().await;
}

/// Whatever the user and the controller do while data flows, `email` gets the
/// result of each accepted change once, in order, with the right count.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn c6_s5_stops_failures_and_the_switch_lose_nothing_and_count_nothing_twice() {
    let mut host = Host::new();
    host.source("orders", 100_000).await;
    host.model("big-orders", "orders", 100_000).await;
    host.reaction("email", "big-orders").await;
    host.script("big-orders").keep(Keep::Count);
    let names = ["orders", "big-orders", "email"];
    let (mut accepted, mut random) = (0_usize, 7_u64);
    for _ in 0..600 {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        let (what, name) = ((random >> 33) % 4, names[(random >> 40) as usize % 3]);
        for _ in 0..5 {
            let out = host.script("orders").outputs().await.expect("`run`");
            match out.push("out", order("1", 1)).await {
                Ok(()) => accepted += 1,
                Err(PushError::NotRunning | PushError::SwitchedOff(_)) => {}
                Err(error) => panic!("{error}"),
            }
        }
        match what {
            0 => {
                host.stop(name).await;
                host.start_now(name).await;
            }
            1 => {
                host.fail(name).await;
                host.start_now(name).await;
            }
            _ => {
                let on = host.flow_of(name).switched_on;
                let off = if what == 2 {
                    Command::Stop
                } else {
                    Command::Drain
                };
                host.command(name, if on { off } else { Command::Start });
            }
        }
    }
    for name in names {
        if !host.flow_of(name).switched_on {
            host.command(name, Command::Start);
        }
    }
    let email = host.script("email");
    let last = |call: &drasi_scripted_components::Call| {
        let count = call
            .record()
            .and_then(|record| record.changes()[0].number("count"));
        call.component == "email" && call.succeeded && count == Some(accepted as f64)
    };
    let all = host
        .scripts
        .wait_for("the last count", |calls| calls.iter().any(last));
    all.await.expect("every record");
    let mut records = email.records();
    let calls = records.len();
    // A stop at once can come between the end of a step and the moment in which
    // the graph takes it. The record then comes again, with the same id.
    records.dedup_by(|again, before| again.id() == before.id());
    let counts = records
        .iter()
        .map(|record| record.changes()[0].number("count"));
    let counts: Vec<_> = counts.collect();
    let right: Vec<_> = (1..=accepted).map(|n| Some(n as f64)).collect();
    assert!(accepted > 500);
    assert_eq!(counts, right, "{accepted} accepted, {calls} steps");
}
