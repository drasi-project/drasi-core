// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How `run` ends, what a failure does, and who has the object.

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Doing, Failure, Input, RunEnd, RunnerError, StartedBy};
use drasi_scripted_components::{Hook, ScriptedModel};
use serde_json::json;

use crate::host::{id, orders, quiet, Host};

#[tokio::test(start_paused = true)]
async fn run_that_returns_leaves_the_component_running_and_sends_nothing_more() {
    let mut host = Host::line().await;
    host.push("1").await.expect("a push");
    let out = host.script("orders").outputs().await.expect("`run`");
    host.script("orders").end_run();
    assert_eq!(host.run_returned("orders").await, RunEnd::Finished);
    quiet().await;
    assert_eq!(host.flow_of("orders").doing, Doing::Processes);
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    let late = out.push("out", orders(["2"])).await;
    assert!(matches!(late, Err(PushError::NotRunning)));
    assert_eq!(host.script("orders").count(Hook::Run), 1);
    host.no_event().await;
    host.stop("orders").await;
}

#[tokio::test(start_paused = true)]
async fn run_that_fails_fails_the_component_and_is_called_at_the_next_start() {
    let mut host = Host::line().await;
    let source = host.script("orders");
    quiet().await;
    source.fail_next(Hook::Run, Error::permanent("the log is gone"));
    let failure = host.failure("orders").await;
    assert!(matches!(&failure, Failure::Run(error) if error.to_string() == "the log is gone"));
    assert!(!failure.is_retryable());
    host.fail("orders").await;
    host.start("orders").await;
    host.push("1").await.expect("a push");
    assert_eq!(source.count(Hook::Run), 2);
    host.no_event().await;
}

/// The optional `run` of a reaction works beside its steps.
#[tokio::test(start_paused = true)]
async fn run_of_a_reaction_that_fails_fails_the_component() {
    let mut host = Host::line().await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.script("email").count(Hook::Run), 1);
    let gone = Error::retryable("the server went away");
    host.script("email").fail_next(Hook::Run, gone);
    assert!(matches!(host.failure("email").await, Failure::Run(_)));
    host.push("2").await.expect("a push");
    quiet().await;
    // It processes nothing more, also before the controller has answered.
    assert_eq!(host.received("email"), ["1"]);
}

#[tokio::test(start_paused = true)]
async fn s5_a_component_that_failed_goes_on_from_the_same_record() {
    let mut host = Host::two_readers(10).await;
    let email = host.script("email");
    email.fail_step(1, Error::permanent("no address"));
    host.push("1").await.expect("a push");
    assert!(!host.failure("email").await.is_retryable());
    host.fail("email").await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2"]);
    host.start("email").await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.no_event().await;
}

/// The runner has the object from `runs` until the work has ended, so the
/// controller has none to call a hook on.
#[tokio::test(start_paused = true)]
async fn the_object_is_with_the_runner_or_with_the_controller() {
    let mut host = Host::line().await;
    let email = id("email");
    let works = |answer: Result<(), RunnerError>| matches!(answer, Err(RunnerError::Works(_)));
    assert!(works(host.runner.rests(&email)));
    assert!(works(host.try_build("email", true)));
    assert!(works(host.object_gone("email")));
    assert!(works(host.runner.leaves(&email)));
    assert!(works(host.runner.remove(&email)));

    host.stop("email").await;
    let ends = host.runner.stops(&email, StopMode::Abort);
    assert!(matches!(ends, Err(RunnerError::DoesNotWork(_))));

    // An object that the runner does not know any more comes back with the refusal.
    host.object_gone("email").expect("it is gone");
    let object = host.take_object("email");
    let refused = host.runner.runs(object, StartedBy::Person);
    let refused = refused.expect_err("not built");
    assert!(matches!(refused.error, RunnerError::NotBuilt(_)));
    // The one that another has replaced is not taken either.
    host.build("email", false);
    let old = host.take_object("email");
    host.build("email", true);
    let refused = host.runner.runs(old, StartedBy::Person);
    let refused = refused.expect_err("the old object");
    assert!(matches!(refused.error, RunnerError::NotItsObject { .. }));
    host.start("email").await;
}

/// The usual mistakes of a controller have names, and no refused call changes anything.
#[tokio::test(start_paused = true)]
async fn k2_k6_f2_the_mistakes_of_a_controller_have_names() {
    let mut host = Host::line().await;
    let runner = &host.runner;
    let (email, model) = (id("email"), id("big-orders"));
    let on = runner.command(&email, Command::Start);
    let Err(RunnerError::SwitchIsThere {
        component,
        on: true,
    }) = on
    else {
        panic!("{on:?}");
    };
    assert_eq!(component, "email");
    let runs = runner.disconnect(&host.input("email", "big-orders"));
    assert!(
        matches!(runs, Err(RunnerError::ReaderHasRun(_))),
        "{runs:?}"
    );
    let reader = runner.connect(&host.input("orders", "email"));
    assert!(matches!(reader, Err(RunnerError::NoSuchPort { .. })));

    host.stop("email").await;
    host.stop("big-orders").await;
    let object = host.runner.remove(&email);
    assert!(
        matches!(object, Err(RunnerError::HasAnObject(_))),
        "{object:?}"
    );
    let reader = host.runner.remove(&model);
    let Err(RunnerError::HasAReader { component, reader }) = reader else {
        panic!("{reader:?}");
    };
    assert_eq!((&*component, &*reader), ("big-orders", "email"));

    host.add_with::<ScriptedModel>("joined", 10, json!({"inputs": ["l", "r"]}), |_| {});
    host.add_with::<ScriptedModel>("other", 10, json!({}), |_| {});
    host.connect_to("joined", "l", "other");
    let repeated = Input {
        in_port: "r".to_owned(),
        ..host.input("joined", "other")
    };
    let there = host.runner.connect(&repeated);
    assert!(matches!(there, Err(RunnerError::ConnectedTwice(input)) if input == repeated));
    let cycle = host.runner.connect(&host.input("other", "joined"));
    assert!(matches!(cycle, Err(RunnerError::Cycle(_))), "{cycle:?}");
    let nothing = host.runner.disconnect(&host.input("other", "joined"));
    assert!(matches!(nothing, Err(RunnerError::NotConnected(_))));

    host.runner.leaves(&email).expect("it leaves");
    let left = host.runner.command(&email, Command::Stop);
    assert!(matches!(left, Err(RunnerError::HasLeft(_))), "{left:?}");
}

/// The one call that a controller forgets after a failure, because it asked for no stop.
#[tokio::test(start_paused = true)]
async fn g4_a_start_before_rests_is_refused_by_its_name() {
    let mut host = Host::line().await;
    host.script("email")
        .fail_step(1, Error::retryable("no answer"));
    host.push("1").await.expect("a push");
    host.failure("email").await;
    host.gets_back("email").await;
    let refused = host.try_start("email", StartedBy::Person).await;
    assert!(
        matches!(refused, Err(RunnerError::NotAtRest(_))),
        "{refused:?}"
    );
    host.runner.rests(&id("email")).expect("at rest");
    host.start("email").await;
    assert_eq!(host.received("email"), ["1"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn a_runner_that_is_dropped_drops_the_work() {
    let host = Host::line().await;
    let out = host.script("orders").outputs().await.expect("`run`");
    let scripts = host.scripts.clone();
    out.push("out", orders(["1"])).await.expect("a push");
    quiet().await;
    drop(host);
    quiet().await;
    let late = out.push("out", orders(["2"])).await;
    assert!(matches!(late, Err(PushError::NotRunning)), "{late:?}");
    assert!(out.state().get::<u64>("last").await.is_err());
    quiet().await;
    assert_eq!(scripts.script("big-orders").records().len(), 1);
}
