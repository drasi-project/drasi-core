// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An object that is disposed before the next one is built, and whose data waits for that one
//! ([`Runner::object_gone_data_stays`]).
//!
//! [`Runner::object_gone_data_stays`]: drasi_graph_runner::Runner::object_gone_data_stays

use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_graph_runner::{Doing, Failure, RunnerError, Start, StartedBy};
use drasi_scripted_components::{
    Hook, Keep, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction,
};
use serde_json::json;

use crate::{
    host::{id, orders, quiet, Host},
    logged::Logged,
    observed::replays,
};

/// The controller has disposed of the object, and the component answered that it keeps its data.
fn data_stays(host: &Host, name: &str) -> Result<(), RunnerError> {
    let runner = &host.runner;
    runner.object_gone_data_stays(&id(name), host.numbers[name])
}

/// The component is stopped, and its data waits for its next object.
async fn waits_for_an_object(host: &mut Host, name: &str) {
    host.stop(name).await;
    data_stays(host, name).expect("the object is gone");
}

/// The epoch and the number in the id of each record that the component got, and the count that
/// `big-orders` gave it.
fn counts(host: &Host, name: &str) -> Vec<(u64, u64, i64)> {
    let records = host.script(name).records();
    let counts = records.iter().map(|record| {
        let place = record.id().position();
        let count = record.changes()[0].number("count").expect("a count");
        (place.epoch(), place.number(), count as i64)
    });
    counts.collect()
}

/// `big-orders` has counted two orders, and `email` got both.
async fn with_a_count_of_two() -> Host {
    let host = Host::line().await;
    host.script("big-orders").keep(Keep::Count);
    host.pushes(["1", "2"]).await;
    quiet().await;
    host
}

/// `both` reads `orders`, which begins again, and `returns`, whose data waits. `late` reads
/// `returns`, and starts while its data waits.
#[tokio::test(start_paused = true)]
async fn g10_a_reader_waits_for_a_sender_whose_object_is_gone_and_whose_data_stays() {
    let history = Start::FromProvider(id("history"));
    for (start, waiting) in [(Start::Empty, Doing::Starts), (history, Doing::Loads)] {
        let mut host = Host::new();
        host.source("orders", 10).await;
        host.source("returns", 10).await;
        host.add::<ScriptedBootstrapProvider>("history", 1);
        host.script("history").provide(orders(["h"]));
        host.begins("history").await;
        let two = json!({"inputs": ["o", "r"]});
        host.add_with::<ScriptedReaction>("both", 1, two, |plan| plan.start = start.clone());
        host.connect_to("both", "o", "orders");
        host.connect_to("both", "r", "returns");
        host.begins("both").await;
        host.push_at("orders", "o1", 1).await;
        quiet().await;
        let waits_for = |host: &Host, name: &str| host.flow_of(name).senders_without_an_object;

        waits_for_an_object(&mut host, "returns").await;
        // It has its place, and waits for `returns` as for any sender that is stopped.
        assert_eq!(waits_for(&host, "both"), []);
        assert_eq!(host.flow_of("both").doing, Doing::Waits);
        host.stop("orders").await;
        host.begins("orders").await;
        host.starts::<ScriptedReaction>("late", "returns", start)
            .await;
        for name in ["both", "late"] {
            assert_eq!(waits_for(&host, name), [id("returns")], "{name}");
            assert_eq!(host.flow_of(name).doing, waiting, "{name}");
        }
        assert_eq!(host.times_ready("both").await, 1);
        assert_eq!(host.times_ready("late").await, 0);
        let before = host.received("both");
        host.push_at("orders", "o2", 2).await;
        quiet().await;
        assert_eq!(host.received("both"), before);

        // The place comes with the object, before `returns` runs and with no call for a reader.
        host.build("returns", true);
        for name in ["both", "late"] {
            assert_eq!(waits_for(&host, name), [], "{name}");
            assert_eq!(host.flow_of(name).doing, Doing::Processes, "{name}");
        }
        for (name, times) in [("both", 2), ("late", 1)] {
            assert_eq!(host.times_ready(name).await, times, "{name}");
            assert_eq!(host.script(name).count(Hook::Start), 1, "{name}");
        }
        host.start("returns").await;
        host.push_at("orders", "o3", 3).await;
        quiet().await;
        host.push_at("returns", "r1", 4).await;
        quiet().await;
        // B1: nothing from before its place.
        assert_eq!(host.received("both")[before.len()..], ["o3", "r1"]);
        assert_eq!(host.received("late").last(), Some(&"r1".to_owned()));
        replays(&mut host, &["orders", "returns", "both", "late"]);
        host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn g6_the_next_object_goes_on_with_the_data_that_stayed() {
    let mut host = with_a_count_of_two().await;
    waits_for_an_object(&mut host, "big-orders").await;
    // `big-orders` has its place too, so this record waits for it.
    host.push("3").await.expect("a push");
    quiet().await;
    host.build("big-orders", true);
    host.start("big-orders").await;
    host.push("4").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders"), ["1", "2", "3", "4"]);
    let email = counts(&host, "email");
    let (epoch, first, _) = email[0];
    let expected = [0, 1, 2, 3].map(|n| (epoch, first + n, 1 + n as i64));
    assert_eq!(email, expected);
    assert_eq!(host.script("big-orders").objects().len(), 2);
    assert_eq!(host.times_ready("email").await, 1);
    replays(&mut host, &["orders", "big-orders", "email"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g5_g6_a_reader_that_has_its_place_keeps_it_while_the_data_waits() {
    let mut host = Host::two_readers(10).await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    waits_for_an_object(&mut host, "orders").await;
    // What `orders` had sent stays for `email`, also after a stop and a start of it.
    host.fail("email").await;
    gate.release();
    host.start("email").await;
    assert_eq!(host.received("email"), ["1", "2"]);
    for name in ["email", "audit"] {
        assert_eq!(host.flow_of(name).senders_without_an_object, [], "{name}");
        assert_eq!(host.times_ready(name).await, 1, "{name}");
    }
    host.build("orders", true);
    host.start("orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    for name in ["email", "audit"] {
        assert_eq!(host.received(name), ["1", "2", "3"], "{name}");
        assert_eq!(host.times_ready(name).await, 1, "{name}");
    }
    replays(&mut host, &["orders", "email", "audit"]);
    host.no_event().await;
}

/// Also by the next object alone, when that begins again.
#[tokio::test(start_paused = true)]
async fn g6_the_data_that_waited_is_given_up() {
    for by_the_word in [true, false] {
        let mut host = with_a_count_of_two().await;
        waits_for_an_object(&mut host, "big-orders").await;
        if by_the_word {
            host.object_gone("big-orders").expect("the data is gone");
            let refused = host.try_build("big-orders", true);
            assert!(
                matches!(refused, Err(RunnerError::NoDataToKeep(_))),
                "{refused:?}"
            );
            assert!(host.object_gone("big-orders").is_err());
        }
        host.begins("big-orders").await;
        host.push("3").await.expect("a push");
        quiet().await;
        let numbers: Vec<_> = counts(&host, "email").iter().map(|it| it.2).collect();
        assert_eq!(numbers, [1, 2, 1]);
        replays(&mut host, &["orders", "big-orders", "email"]);
        host.no_event().await;
    }
}

/// An exchange needs an object to exchange. A component whose data waits has none: it is built
/// with `built`, which goes on with the data.
#[tokio::test(start_paused = true)]
async fn g10_a_component_whose_data_waits_is_not_prepared_for_an_exchange() {
    let mut host = with_a_count_of_two().await;
    waits_for_an_object(&mut host, "big-orders").await;
    let prepared = host.prepares::<ScriptedModel>("big-orders", &json!({}), &[], |_| {});
    let refused = prepared.map(|_| ()).expect_err("a refusal");
    assert!(matches!(refused, RunnerError::NotBuilt(_)), "{refused:?}");
    host.build("big-orders", true);
    host.start("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    let numbers: Vec<_> = counts(&host, "email").iter().map(|it| it.2).collect();
    assert_eq!(numbers, [1, 2, 3]);
    replays(&mut host, &["orders", "big-orders", "email"]);
    host.no_event().await;
}

/// The rows that the store got and what the flow did, when the object of `big-orders` went in
/// this way.
async fn in_a_logged_graph(
    steps_behind: usize,
    gone: fn(&Host, &str) -> Result<(), RunnerError>,
) -> (Vec<String>, Vec<String>) {
    let mut graph = Logged::line(steps_behind).await;
    graph.host.push("o1").await.expect("a push");
    graph.is_stored().await;
    graph.host.stop("big-orders").await;
    graph.is_stored().await;
    gone(&graph.host, "big-orders").expect("it is gone");
    graph.is_stored().await;
    // It is gone, and no data waits for a word of the controller.
    assert!(data_stays(&graph.host, "big-orders").is_err());
    assert!(graph.host.object_gone("big-orders").is_err());
    graph.reads::<ScriptedReaction>("audit", "big-orders").await;
    let audit = graph.host.flow_of("audit");
    assert_eq!(audit.senders_without_an_object, [id("big-orders")]);
    graph.host.build("big-orders", true);
    graph.is_stored().await;
    graph.host.start("big-orders").await;
    graph.host.push("o2").await.expect("a push");
    graph.is_stored().await;
    assert_eq!(graph.host.received("email"), ["o1", "o2"]);
    assert_eq!(graph.host.times_ready("audit").await, 1);
    graph.host.no_event().await;
    let mut observed = Vec::new();
    while let Ok(action) = graph.host.observed.try_recv() {
        observed.push(format!("{action:?}"));
    }
    let writes = graph.written.writes.lock_recover();
    let rows = writes.iter().map(|write| format!("{:?}", write.changes));
    (rows.collect(), observed)
}

#[tokio::test(start_paused = true)]
async fn lg2_in_a_logged_graph_the_word_is_the_end_of_an_object() {
    for steps_behind in [0, 1, 3] {
        let word = in_a_logged_graph(steps_behind, data_stays).await;
        let end = in_a_logged_graph(steps_behind, Host::object_gone).await;
        assert!(!word.0.is_empty() && !word.1.is_empty());
        assert_eq!(word, end);
    }
}

#[tokio::test(start_paused = true)]
async fn g10_the_word_is_refused_as_the_end_of_an_object_is() {
    let is_not_its = |refused: Result<(), RunnerError>| {
        assert!(
            matches!(refused, Err(RunnerError::NotItsObject { .. })),
            "{refused:?}"
        );
    };
    let mut host = Host::line().await;
    let refused = data_stays(&host, "email");
    assert!(matches!(refused, Err(RunnerError::Works(_))), "{refused:?}");
    host.stop("email").await;
    let old = host.numbers["email"];
    host.build("email", true);
    is_not_its(host.runner.object_gone_data_stays(&id("email"), old));
    // The refusals have changed nothing.
    host.start("email").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);

    waits_for_an_object(&mut host, "email").await;
    is_not_its(data_stays(&host, "email"));
    // An object that is gone does not run.
    let refused = host.try_start("email", StartedBy::Person).await;
    assert!(
        matches!(refused, Err(RunnerError::NotBuilt(_))),
        "{refused:?}"
    );
    // A component that leaves takes the data that waited with it.
    host.leaves_without_an_object("email");
    let refused = host.try_build("email", true);
    assert!(
        matches!(refused, Err(RunnerError::NoDataToKeep(_))),
        "{refused:?}"
    );
    is_not_its(data_stays(&host, "email"));
    replays(&mut host, &["orders", "big-orders", "email"]);
    host.no_event().await;
}

fn lost(failure: &Failure) {
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
}

/// A push took the place of `audit`: the first start of its next object fails for that (G9).
#[tokio::test(start_paused = true)]
async fn uf5_the_error_of_a_lost_place_stays_with_the_data_that_waits() {
    let mut host = Host::two_readers(1).await;
    let gate = host.script("audit").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.push("2").await.expect("a push");
    lost(&host.failure("audit").await);
    host.fail("audit").await;
    data_stays(&host, "audit").expect("the object is gone");
    host.build("audit", true);
    host.start("audit").await;
    lost(&host.failure("audit").await);
    host.fail("audit").await;
    host.start("audit").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("audit").last(), Some(&"3".to_owned()));
    replays(&mut host, &["orders", "email", "audit"]);
    host.no_event().await;
}

/// The starting data of `email` was too old, which only the runner knows. That error was told, so
/// the graph cannot start the next object, and a person can (G9).
#[tokio::test(start_paused = true)]
async fn uf5_the_error_of_a_load_stays_with_the_data_that_waits() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let source = host.script("orders");
    for position in 1..=3 {
        let order = orders([&*position.to_string()]);
        let pushed = source.push_as_of("out", position, order).await;
        pushed.expect("a push");
    }
    source.present_state_as_of(2, orders(["1", "2"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    lost(&host.failure("email").await);
    host.fail("email").await;
    data_stays(&host, "email").expect("the object is gone");
    assert_eq!(host.flow_of("email").doing, Doing::Failed);
    source.present_state_as_of(3, orders(["1", "2", "3"]));
    host.build("email", true);
    let refused = host.try_start("email", StartedBy::Graph).await;
    assert!(
        matches!(refused, Err(RunnerError::InError { .. })),
        "{refused:?}"
    );
    host.start("email").await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    replays(&mut host, &["orders", "email"]);
    host.no_event().await;
}
