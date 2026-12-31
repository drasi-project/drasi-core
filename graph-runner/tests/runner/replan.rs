// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Another plan for a component that has never run, and another name.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, ComponentPlan, Doing, RunnerError, Start, StartedBy};
use drasi_scripted_components::{
    Hook, Keep, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction,
};
use serde_json::json;

use crate::{
    host::{id, orders, quiet, Host},
    observed::replays,
};

/// The plan of `big-orders`, with this way to start.
fn model(buffer: usize, start: Start) -> ComponentPlan {
    Host::plan::<ScriptedModel>("big-orders", buffer, &json!({}), |plan| plan.start = start)
}

/// `orders` runs and keeps its last state, and `big-orders` reads it. It is not built.
async fn with_model(start: Start) -> Host {
    let mut host = Host::new();
    host.script("orders").keep(Keep::Last);
    host.source("orders", 10).await;
    host.add_with::<ScriptedModel>("big-orders", 10, json!({}), |plan| plan.start = start);
    host.connect("big-orders", "orders");
    host
}

fn has_run(refused: &Result<(), RunnerError>, name: &str) -> bool {
    matches!(refused, Err(RunnerError::HasRun(its)) if its == name)
}

/// `big-orders` is built and waits for `history`, and `email` runs and waits for
/// `big-orders`.
#[tokio::test(start_paused = true)]
async fn b3_t2_a_provider_that_comes_late_is_named_while_a_reader_runs() {
    let mut host = with_model(Start::FromMissingProvider).await;
    host.build("big-orders", false);
    host.reaction("email", "big-orders").await;
    let refused = host.try_start("big-orders", StartedBy::Person).await;
    assert!(matches!(refused, Err(RunnerError::WaitsForProvider(name)) if name == "big-orders"));

    let history = Start::FromProvider(id("history"));
    let early = host.runner.replan(model(10, history.clone()));
    assert!(matches!(early, Err(RunnerError::UnknownComponent(its)) if its == id("history")));
    host.script("history").provide(orders(["h1", "h2"]));
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    host.runner.replan(model(10, history)).expect("a new plan");
    host.start("big-orders").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders"), ["h1", "h2", "1"]);
    assert_eq!(host.received("email"), ["1"]);
    // Both kept their object, and nobody stopped `email`.
    assert_eq!(host.script("big-orders").objects().len(), 1);
    assert_eq!(host.script("email").count(Hook::Start), 1);
    assert_eq!(host.script("email").count(Hook::Stop), 0);
    let kinds = replays(&mut host, &["orders", "big-orders", "email", "history"]);
    assert!(!kinds.contains("Removed"), "{kinds:?}");
    host.no_event().await;
}

/// A component that waits lets its provider go again.
#[tokio::test(start_paused = true)]
async fn b3_t3_a_provider_can_leave_before_its_reader_has_run() {
    let mut host = with_model(Start::FromMissingProvider).await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    let history = id("history");
    let named = host
        .runner
        .replan(model(10, Start::FromProvider(history.clone())));
    named.expect("a new plan");
    let refused = host.runner.remove(&history);
    assert!(matches!(
        refused,
        Err(RunnerError::GivesStartingData { .. })
    ));
    let waits = host.runner.replan(model(10, Start::FromMissingProvider));
    waits.expect("a new plan");
    host.runner.remove(&history).expect("removed");
}

/// Another way to start, other sizes and another window, with all connections and the
/// switch as they were.
#[tokio::test(start_paused = true)]
async fn b2_c5_s8_a_component_that_never_ran_gets_another_plan_and_keeps_its_connections() {
    let mut host = Host::new();
    host.script("left").keep(Keep::Last);
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    let settings = json!({"inputs": ["l", "r"], "notices": ["due"]});
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    host.add_with::<ScriptedModel>("joined", 10, settings.clone(), empty);
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.add::<ScriptedReaction>("email", 1);
    host.connect("email", "joined");
    // The object of the reader has never run, and stays.
    host.build("email", false);
    host.command("joined", Command::Stop);
    host.push_at("left", "1", 1).await;

    let other = Host::plan::<ScriptedModel>("joined", 3, &settings, |plan| {
        plan.start = Start::FromInputs;
        plan.reorder_window = Duration::from_millis(20);
    });
    host.runner.replan(other).expect("a new plan");
    assert!(!host.flow_of("joined").switched_on);
    host.command("joined", Command::Start);
    host.begins("joined").await;
    host.start("email").await;
    let port = host.script("joined").port("out").await.expect("a port");
    assert_eq!(port.size(), 3);
    assert_eq!(host.received("joined"), ["1"]);
    // The join waits the window for `left`.
    host.push_at("right", "3", 3).await;
    quiet().await;
    host.push_at("left", "2", 2).await;
    sleep(Duration::from_millis(50)).await;
    assert_eq!(host.received("joined"), ["1", "2", "3"]);
    assert_eq!(host.received("email"), ["2", "3"]);
    let names = ["left", "right", "joined"];
    let kinds = replays(&mut host, &names);
    assert!(kinds.contains("Removed"), "{kinds:?}");
    host.no_event().await;
}

/// The flow core has the sizes and the way to start, and lets them change only as a
/// component that goes and comes.
#[tokio::test(start_paused = true)]
async fn k2_a_plan_that_the_flow_cannot_take_changes_nothing() {
    let mut host = with_model(Start::Empty).await;
    host.build("big-orders", false);
    let refused = host.runner.replan(model(3, Start::Empty));
    assert!(matches!(refused, Err(RunnerError::HasAnObject(name)) if name == "big-orders"));
    host.object_gone("big-orders").expect("gone");
    // `audit` has never run, and `email` runs.
    host.add::<ScriptedReaction>("audit", 1);
    host.connect("audit", "big-orders");
    host.reaction("email", "big-orders").await;
    let refused = host.runner.replan(model(3, Start::Empty));
    let of_email = host.input("email", "big-orders");
    assert!(matches!(refused, Err(RunnerError::ReaderHasRun(input)) if input == of_email));

    host.begins("big-orders").await;
    host.begins("audit").await;
    host.push("1").await.expect("a push");
    quiet().await;
    for reader in ["audit", "email"] {
        assert_eq!(host.received(reader), ["1"], "{reader}");
    }
    let port = host.script("big-orders").port("out").await.expect("a port");
    assert_eq!(port.size(), 10);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g6_a_component_that_has_run_keeps_its_plan() {
    let mut host = Host::line().await;
    let same = || model(100, Start::Empty);
    assert!(has_run(&host.runner.replan(same()), "big-orders"));
    host.stop("big-orders").await;
    host.object_gone("big-orders").expect("gone");
    assert!(has_run(&host.runner.replan(same()), "big-orders"));
    // Its readers still have what it had sent.
    host.leaves_without_an_object("big-orders");
    assert!(has_run(&host.runner.replan(same()), "big-orders"));
}

#[tokio::test(start_paused = true)]
async fn the_mistakes_in_another_plan_have_names() {
    let host = with_model(Start::Empty).await;
    let unknown = Host::plan::<ScriptedModel>("other", 1, &json!({}), |_| {});
    let refused = host.runner.replan(unknown);
    assert!(matches!(refused, Err(RunnerError::UnknownComponent(its)) if its == id("other")));
    let two = json!({"outputs": ["big", "small"]});
    let ports = Host::plan::<ScriptedModel>("big-orders", 1, &two, |_| {});
    let refused = host.runner.replan(ports);
    assert!(matches!(refused, Err(RunnerError::OtherPorts(name)) if name == "big-orders"));
    let itself = Start::FromProvider(id("big-orders"));
    let refused = host.runner.replan(model(10, itself));
    assert!(matches!(refused, Err(RunnerError::UnknownComponent(its)) if its == id("big-orders")));
    let mut size = model(10, Start::Empty);
    size.buffers
        .insert("typo".to_owned(), std::num::NonZeroUsize::MIN);
    let refused = host.runner.replan(size);
    assert!(matches!(refused, Err(RunnerError::NoSuchPort { port, .. }) if port == "typo"));
}

// ---- Another name

#[tokio::test(start_paused = true)]
async fn the_messages_have_the_new_name_and_the_flow_does_not_change() {
    let mut host = Host::two_readers(1).await;
    let gate = host.script("audit").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    while host.observed.try_recv().is_ok() {}
    host.runner.renamed(&id("orders"), "sales").expect("a name");
    host.runner.renamed(&id("audit"), "log").expect("a name");
    assert!(host.observed.try_recv().is_err(), "an action of the flow");
    assert_eq!(host.flow_of("audit").doing, Doing::Processes);
    let readers = host.runner.readers(&id("orders"), "out").expect("a port");
    let names: Vec<_> = readers.iter().map(|reader| &*reader.name).collect();
    assert_eq!(names, ["email", "log"]);

    host.push("2").await.expect("a push");
    let failure = host.failure("audit").await.to_string();
    assert!(failure.contains("sales"), "{failure}");
    host.command("orders", Command::Stop);
    let refused = host.push("3").await.expect_err("switched off").to_string();
    assert!(refused.contains("`sales`"), "{refused}");
    host.fail("audit").await;
    // Also in an error that is told again.
    host.runner.renamed(&id("orders"), "shop").expect("a name");
    let refused = host.try_start("audit", StartedBy::Graph).await;
    let refused = refused.expect_err("in error").to_string();
    assert!(
        refused.contains("`log`") && refused.contains("shop"),
        "{refused}"
    );
    let unknown = host.runner.renamed(&id("other"), "other");
    assert!(matches!(unknown, Err(RunnerError::UnknownComponent(_))));
}
