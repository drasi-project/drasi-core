// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P5: what a component that has run waited for is in the graph again. It keeps its object.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Doing, Failure, Input, RunnerError, Start, StartedBy};
use drasi_scripted_components::{
    Hook, Keep, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;

use crate::{
    host::{id, orders, quiet, Host},
    observed::replays,
};

/// How the sender of a reader that has run is in the graph again.
#[derive(Clone, Copy, PartialEq)]
enum Back {
    /// As the flow core has it: the same component has a new object.
    InItsPlace,
    /// As another component, whose name is `new orders`.
    AsAnother,
}

/// `orders`, which feeds `big-orders`, which feeds `email`: all start from their inputs,
/// and have done one order.
async fn line() -> Host {
    let mut host = Host::new();
    host.script("orders").keep(Keep::Last);
    host.script("big-orders").keep(Keep::Last);
    host.source("orders", 10).await;
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    host.push_at("orders", "1", 1).await;
    quiet().await;
    host
}

/// `orders` leaves the graph and `big-orders` is stopped after its last order.
async fn orders_leaves(host: &mut Host) {
    host.stop("orders").await;
    host.stop("big-orders").await;
    host.leaves("orders").await;
}

fn swap(host: &Host) -> (Input, Input) {
    let gone = host.input("big-orders", "orders");
    let back = host.input("big-orders", "new orders");
    (gone, back)
}

/// The id of each order that a reader got, and whether it was starting data.
fn got(host: &Host, name: &str) -> Vec<(String, bool)> {
    let records = host.script(name).records();
    let of = |record: &Record| {
        let starts = record.is_starting_data();
        let changes = record.changes().iter();
        changes
            .map(|change| (change.id().to_owned(), starts))
            .collect::<Vec<_>>()
    };
    records.iter().flat_map(of).collect()
}

/// The epoch of each record that a reader got after its load.
fn epochs(host: &Host, name: &str) -> Vec<u64> {
    let records = host.script(name).records();
    let records = records.iter().filter(|record| !record.is_starting_data());
    let epochs = records.map(|record| record.id().position().epoch());
    epochs.collect()
}

async fn goes_and_comes(back: Back) -> (Host, &'static str) {
    let mut host = line().await;
    orders_leaves(&mut host).await;
    let sender = match back {
        Back::InItsPlace => "orders",
        Back::AsAnother => {
            host.add::<ScriptedSource>("new orders", 10);
            let (gone, back) = swap(&host);
            host.runner
                .sender_is_back(&gone, &back)
                .expect("it is back");
            host.runner.remove(&id("orders")).expect("nothing reads it");
            "new orders"
        }
    };
    host.script(sender).keep(Keep::Last);
    host.script(sender).present_state(orders(["7"]));
    host.begins(sender).await;
    host.start_as("big-orders", StartedBy::Graph).await;
    host.push_at(sender, "8", 8).await;
    quiet().await;
    (host, sender)
}

/// B6, B7, G6: the reader does what the flow core says of a reader whose sender is in the
/// graph again. It keeps its object and restarts completely, and so do its readers.
#[tokio::test(start_paused = true)]
async fn p5_g6_b6_b7_a_reader_restarts_with_its_object_when_its_sender_is_added_again() {
    let (as_the_core, _) = goes_and_comes(Back::InItsPlace).await;
    let (mut host, sender) = goes_and_comes(Back::AsAnother).await;
    for name in ["big-orders", "email"] {
        assert_eq!(got(&host, name), got(&as_the_core, name), "{name}");
        assert_eq!(host.flow_of(name), as_the_core.flow_of(name), "{name}");
        assert_eq!(host.flow_of(name).doing, Doing::Processes, "{name}");
        assert_eq!(host.script(name).objects().len(), 1, "{name}");
    }
    // `big-orders` begins its output again as the core has it.
    assert_eq!(epochs(&host, "email"), epochs(&as_the_core, "email"));
    let expected = [("1", false), ("7", true), ("8", false)];
    let expected = expected.map(|(id, starts)| (id.to_owned(), starts));
    assert_eq!(got(&host, "big-orders"), expected);
    assert_eq!(
        host.script("email").count(Hook::Start),
        1,
        "nobody stopped it"
    );
    let readers = host.runner.readers(&id(sender), "out").expect("a port");
    assert_eq!(readers.len(), 1);
    // Every action was one of the flow core.
    replays(&mut host, &[]);
    host.no_event().await;
}

/// G9: the first start of a reader that lost its place while it was stopped ends Failed, also
/// when its sender went and came back meanwhile, and the start of a person after it ends the
/// error.
#[tokio::test(start_paused = true)]
async fn g9_the_error_of_a_reader_outlives_a_sender_that_goes_and_comes() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.model("big-orders", "orders", 1).await;
    host.push("1").await.expect("a push");
    quiet().await;
    host.stop("big-orders").await;
    host.pushes(["2", "3"]).await;
    host.stop("orders").await;
    host.leaves("orders").await;
    host.source("new orders", 1).await;
    let (gone, back) = swap(&host);
    host.runner
        .sender_is_back(&gone, &back)
        .expect("it is back");

    host.start_now("big-orders").await;
    match host.failure("big-orders").await {
        Failure::LostItsPlace(inputs) => {
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].sender, "new orders");
        }
        other => panic!("another failure: {other}"),
    }
    host.fail("big-orders").await;
    let refused = host.try_start("big-orders", StartedBy::Graph).await;
    assert!(matches!(refused, Err(RunnerError::InError { .. })));
    host.start("big-orders").await;
    host.push_at("new orders", "4", 4).await;
    quiet().await;
    assert_eq!(host.received("big-orders"), ["1", "4"]);
    host.no_event().await;
}

/// G9, P5: the reader has given up its place when its sender comes back for the second time,
/// and its error is for the same input still.
#[tokio::test(start_paused = true)]
async fn g9_p5_the_error_of_a_reader_is_for_its_input_whoever_sends_on_it() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.model("big-orders", "orders", 1).await;
    host.stop("big-orders").await;
    host.pushes(["1", "2"]).await;
    for (gone, back) in [("orders", "new orders"), ("new orders", "last orders")] {
        host.stop(gone).await;
        host.leaves(gone).await;
        host.source(back, 1).await;
        let gone = host.input("big-orders", gone);
        let back = host.input("big-orders", back);
        let is_back = host.runner.sender_is_back(&gone, &back);
        is_back.expect("it is back");
        host.runner.remove(&gone.sender).expect("nothing reads it");
    }

    // The first start tells the loss, and the second one ends it.
    host.start_now("big-orders").await;
    match host.failure("big-orders").await {
        Failure::LostItsPlace(inputs) => {
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].sender, "last orders");
        }
        other => panic!("another failure: {other}"),
    }
    host.fail("big-orders").await;
    host.start("big-orders").await;
    host.push_at("last orders", "3", 3).await;
    quiet().await;
    assert_eq!(host.received("big-orders"), ["3"]);
    host.no_event().await;
}

/// G9: the reader in error holds no place when its connection is taken away. The error is for the IN
/// port, whoever sends there then. So the graph cannot start the reader, and a person can.
#[tokio::test(start_paused = true)]
async fn g9_the_error_of_a_reader_outlives_its_connection() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.model("big-orders", "orders", 1).await;
    let step = host.script("big-orders").hold_step();
    for order in ["1", "2", "3"] {
        host.push(order).await.expect("a push");
        quiet().await;
    }
    step.release();
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    host.stop("orders").await;
    host.leaves("orders").await;
    host.source("new orders", 1).await;
    let (gone, back) = swap(&host);
    let is_back = host.runner.sender_is_back(&gone, &back);
    is_back.expect("it is back");

    host.stop("new orders").await;
    host.leaves("new orders").await;
    host.runner.disconnect(&back).expect("it holds no place");
    host.runner.remove(&back.sender).expect("nothing reads it");
    // Without a sender it says which one the reader was too slow for.
    for (sender, comes) in [("orders", false), ("last orders", true)] {
        if comes {
            host.source(sender, 1).await;
            host.connect("big-orders", sender);
        }
        assert_eq!(host.flow_of("big-orders").doing, Doing::Failed);
        let refused = host.try_start("big-orders", StartedBy::Graph).await;
        let Err(RunnerError::InError { inputs, .. }) = &refused else {
            panic!("{refused:?}");
        };
        let its = inputs
            .iter()
            .map(|it| (it.port.as_str(), it.sender.as_str()));
        assert_eq!(its.collect::<Vec<_>>(), [("in", sender)]);
    }
    host.start("big-orders").await;
    host.push_at("last orders", "4", 4).await;
    quiet().await;
    assert_eq!(host.received("big-orders"), ["4"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn p5_a_change_of_the_sender_that_is_refused_changes_nothing() {
    let mut host = line().await;
    host.add::<ScriptedSource>("new orders", 10);
    let (gone, back) = swap(&host);
    let tries = |host: &Host, gone: &Input, back: &Input| host.runner.sender_is_back(gone, back);
    assert!(matches!(
        tries(&host, &gone, &back),
        Err(RunnerError::Works(_))
    ));
    host.stop("big-orders").await;
    assert!(matches!(
        tries(&host, &gone, &back),
        Err(RunnerError::SenderIsThere(_))
    ));
    host.stop("orders").await;
    host.leaves("orders").await;
    let other_port = Input {
        in_port: "other".to_owned(),
        ..back.clone()
    };
    assert!(tries(&host, &gone, &other_port).is_err());
    // `big-orders` cannot read `email`, nor itself.
    let cycle = Input {
        sender: id("big-orders"),
        ..back.clone()
    };
    assert!(matches!(
        tries(&host, &gone, &cycle),
        Err(RunnerError::Cycle(_))
    ));

    // The sender is there again in its place, and all is as it was.
    host.script("orders").present_state(orders(["7"]));
    host.begins("orders").await;
    host.start("big-orders").await;
    assert_eq!(host.received("big-orders"), ["1", "7"]);
    host.no_event().await;
}

/// K2, G6: a provider is no sender. `big-orders` goes on with its data when `history` is
/// back, and `email` sees nothing.
#[tokio::test(start_paused = true)]
async fn p5_k2_g6_a_reader_that_has_run_goes_on_when_its_provider_is_back() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.script("history").provide(orders(["h1"]));
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    let history = Start::FromProvider(id("history"));
    host.starts::<ScriptedModel>("big-orders", "orders", history)
        .await;
    host.reaction("email", "big-orders").await;
    host.push("1").await.expect("a push");
    quiet().await;

    let big_orders = id("big-orders");
    let works = host.runner.names_provider(&big_orders, None);
    assert!(matches!(works, Err(RunnerError::Works(_))));
    host.stop("big-orders").await;
    let without = host.runner.names_provider(&big_orders, None);
    without.expect("it names none");
    host.stop("history").await;
    host.leaves("history").await;
    host.runner.remove(&id("history")).expect("removed");
    host.push("2").await.expect("a push");
    let refused = host.try_start("big-orders", StartedBy::Person).await;
    assert!(matches!(refused, Err(RunnerError::WaitsForProvider(_))));

    host.script("new history").provide(orders(["h2"]));
    host.add_with::<ScriptedBootstrapProvider>("new history", 1, json!({}), |_| {});
    host.begins("new history").await;
    let named = host
        .runner
        .names_provider(&big_orders, Some(id("new history")));
    named.expect("it names the new one");
    host.start_as("big-orders", StartedBy::Graph).await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders"), ["h1", "1", "2", "3"]);
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    assert_eq!(host.script("big-orders").objects().len(), 1);
    assert_eq!(host.script("new history").count(Hook::Provide), 0);
    host.stop("email").await;
    let starts_empty = host.runner.names_provider(&id("email"), None);
    assert!(matches!(
        starts_empty,
        Err(RunnerError::StartsWithoutProvider(_))
    ));
    host.no_event().await;
}
