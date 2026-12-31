// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The switch of the user (F1 to F3), and the flow that follows the states (G1
//! to G4).

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Doing, Observed, RunEnd, RunnerError, Switch};
use drasi_scripted_components::{Hook, Keep, ScriptedReaction};

use crate::host::{id, orders, quiet, Host};

fn is_off(answer: &Result<(), PushError>) -> bool {
    matches!(answer, Err(PushError::SwitchedOff(why)) if why.contains("`orders`"))
}

#[tokio::test(start_paused = true)]
async fn f1_a_component_whose_switch_is_off_processes_nothing_and_goes_on_later() {
    let mut host = Host::line().await;
    host.command("big-orders", Command::Stop);
    host.pushes(["1", "2"]).await;
    quiet().await;
    assert!(host.received("big-orders").is_empty());
    // It is still Running, and nothing was called on it.
    assert_eq!(host.script("big-orders").count(Hook::Stop), 0);
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn f2_a_stop_of_the_switch_drops_the_step_and_the_record_comes_again() {
    let mut host = Host::line().await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    let gate = model.hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.command("big-orders", Command::Stop);
    quiet().await;
    assert!(host.received("email").is_empty());
    // The gate stays closed: nothing waits for the step that was dropped.
    host.command("big-orders", Command::Start);
    quiet().await;
    let counts = host.script("email").received();
    assert_eq!(counts.len(), 1);
    assert_eq!(counts[0].number("count"), Some(1.0));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn f2_a_drain_processes_what_waited_and_then_the_switch_is_off() {
    let host = Host::line().await;
    let gate = host.script("big-orders").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    host.command("big-orders", Command::Drain);
    host.push("3").await.expect("a push");
    assert_eq!(host.flow_of("big-orders").switch, Switch::Draining);
    gate.release();
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    assert_eq!(host.flow_of("big-orders").switch, Switch::Off);
}

#[tokio::test(start_paused = true)]
async fn f2_a_stop_ends_a_drain_at_once_and_the_records_come_again() {
    let mut host = Host::line().await;
    let model = host.script("big-orders");
    let gate = model.hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    host.command("big-orders", Command::Drain);
    host.push("3").await.expect("a push");
    assert_eq!(host.flow_of("big-orders").switch, Switch::Draining);
    while host.observed.try_recv().is_ok() {}
    host.command("big-orders", Command::Stop);
    // At once, and the gate stays closed: the step that was open is dropped.
    let flow = host.flow_of("big-orders");
    assert_eq!((flow.switch, flow.doing), (Switch::Off, Doing::Stopped));
    quiet().await;
    assert!(host.received("email").is_empty());
    assert_eq!(model.count(Hook::Step), 1);
    // The flow took a stop, and `email` waits for its sender from now on. No drain has
    // come to its end. The component is still Running.
    let mut seen = Vec::new();
    while let Ok(action) = host.observed.try_recv() {
        seen.push(action);
    }
    assert!(
        matches!(
            seen[..],
            [Observed::Command(_, Command::Stop), Observed::Hold(_)]
        ),
        "{seen:?}"
    );
    assert_eq!(model.count(Hook::Stop), 0);
    host.no_event().await;
    let again = host.runner.command(&id("big-orders"), Command::Stop);
    assert!(matches!(
        again,
        Err(RunnerError::SwitchIsThere { on: false, .. })
    ));
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}

/// G4: the drain of a stop goes on. G3: the switch is off when the component runs again.
#[tokio::test(start_paused = true)]
async fn g3_g4_a_stop_of_the_switch_does_not_end_the_drain_of_a_stop() {
    let mut host = Host::line().await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    host.runner
        .stops(&id("email"), StopMode::Drain)
        .expect("a stop");
    host.command("email", Command::Stop);
    host.command("email", Command::Stop);
    assert_eq!(host.flow_of("email").switch, Switch::Draining);
    host.push("3").await.expect("a push");
    host.no_event().await;
    gate.release();
    host.stops_now("email", StopMode::Drain).await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.start("email").await;
    assert_eq!(host.flow_of("email").switch, Switch::Off);
    assert_eq!(host.received("email"), ["1", "2"]);
    host.command("email", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn f3_a_push_with_the_switch_off_is_refused_with_the_reason() {
    let mut host = Host::line().await;
    let out = host.script("orders").outputs().await.expect("`run`");
    host.command("orders", Command::Stop);
    let refused = out.push("out", orders(["1"])).with_state("last", 1);
    assert!(is_off(&refused.await));
    // The port kept nothing, and the state was not written.
    host.command("orders", Command::Start);
    quiet().await;
    assert!(host.received("big-orders").is_empty());
    let last: Option<u64> = out.state().get("last").await.expect("the state");
    assert_eq!(last, None);
    // The switch did not end `run`.
    host.pushes(["2"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["2"]);
    assert_eq!(host.script("orders").count(Hook::Run), 1);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn f3_run_that_ends_with_the_refusal_is_called_again_when_the_switch_is_on() {
    let mut host = Host::line().await;
    let source = host.script("orders");
    quiet().await;
    host.command("orders", Command::Stop);
    source.push_in_run("out", orders(["1"]));
    assert_eq!(host.run_returned("orders").await, RunEnd::SwitchedOff);
    quiet().await;
    // Not before the switch is on.
    assert_eq!(source.count(Hook::Run), 1);
    host.command("orders", Command::Start);
    quiet().await;
    assert_eq!(source.count(Hook::Run), 2);
    assert_eq!(host.received("email"), ["1"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g1_data_flows_only_through_a_component_that_is_running() {
    let mut host = Host::line().await;
    let out = host.script("orders").outputs().await.expect("`run`");
    host.stop("email").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders"), ["1"]);
    assert!(host.received("email").is_empty());

    host.stop("orders").await;
    // A clone of the outputs outlived `run`.
    let refused = out.push("out", orders(["2"])).await;
    assert!(matches!(refused, Err(PushError::NotRunning)));
    host.start("orders").await;
    quiet().await;
    let refused = out.push("out", orders(["2"])).await;
    assert!(matches!(refused, Err(PushError::NotRunning)));

    // S5: `email` goes on from where it was.
    host.start("email").await;
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g2_s1_s2_a_reader_waits_for_a_sender_that_stopped_and_goes_on_by_itself() {
    let mut host = Host::line().await;
    host.push("1").await.expect("a push");
    host.stop("orders").await;
    quiet().await;
    // The readers finished what was logged before. Then each waits, down the line.
    assert_eq!(host.received("email"), ["1"]);
    for reader in ["big-orders", "email"] {
        assert_eq!(host.flow_of(reader).doing, Doing::Waits, "{reader}");
        assert_eq!(host.script(reader).count(Hook::Stop), 0);
    }
    host.start("orders").await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g2_a_reader_can_run_before_its_sender_is_built() {
    let mut host = Host::new();
    host.add::<drasi_scripted_components::ScriptedSource>("orders", 10);
    host.reaction("email", "orders").await;
    quiet().await;
    host.begins("orders").await;
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g3_the_switch_stays_as_the_user_set_it_over_a_stop_and_a_start() {
    let mut host = Host::line().await;
    host.command("orders", Command::Stop);
    host.stop("orders").await;
    host.start("orders").await;
    assert!(is_off(&host.push("1").await));
    // A command for a component that does not run has its effect at the start.
    host.stop("orders").await;
    host.command("orders", Command::Start);
    assert_eq!(host.flow_of("orders").switch, Switch::Off);
    host.start("orders").await;
    host.push("2").await.expect("a push");
}

#[tokio::test(start_paused = true)]
async fn g4_a_stop_with_a_drain_gives_the_object_back_after_the_drain() {
    let mut host = Host::line().await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    let email = id("email");
    host.runner.stops(&email, StopMode::Drain).expect("a stop");
    host.push("3").await.expect("a push");
    host.no_event().await;
    gate.release();
    host.gets_back("email").await;
    assert_eq!(host.received("email"), ["1", "2"]);
    let stopped = host.object("email").hooks().stop(StopMode::Drain).await;
    stopped.expect("`stop`");
    host.runner.rests(&email).expect("at rest");
    host.start("email").await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
}

#[tokio::test(start_paused = true)]
async fn g4_a_stop_with_abort_ends_a_drain_that_goes_on() {
    let mut host = Host::line().await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    let email = id("email");
    host.runner.stops(&email, StopMode::Drain).expect("a stop");
    host.no_event().await;
    host.fail("email").await;
    assert!(host.received("email").is_empty());
    host.start("email").await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
}

/// The models have no failure of a component that is Stopping. The runner
/// reports it, and the failure ends the stop.
#[tokio::test(start_paused = true)]
async fn g4_a_step_that_fails_in_a_drain_is_reported_and_the_record_comes_again() {
    let mut host = Host::line().await;
    let email = host.script("email");
    let gate = email.hold_step();
    email.fail_step(2, Error::retryable("no answer"));
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    host.runner
        .stops(&id("email"), StopMode::Drain)
        .expect("a stop");
    gate.release();
    assert!(host.failure("email").await.is_retryable());
    host.fail("email").await;
    host.no_event().await;
    host.start("email").await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
}

/// The user asks for a stop before the controller has read the failure.
#[tokio::test(start_paused = true)]
async fn g4_after_a_failure_there_is_no_drain() {
    let mut host = Host::line().await;
    let email = host.script("email");
    email.fail_step(1, Error::retryable("no answer"));
    host.pushes(["1", "2"]).await;
    quiet().await;
    let asked = host.runner.stops(&id("email"), StopMode::Drain);
    asked.expect("a stop");
    host.failure("email").await;
    host.gets_back("email").await;
    assert_eq!(email.count(Hook::Step), 1);
}

#[tokio::test(start_paused = true)]
async fn g4_a_pause_ends_the_work_at_once_and_the_component_goes_on() {
    let mut host = Host::line().await;
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.runner.pauses(&id("email")).expect("a pause");
    host.gets_back("email").await;
    let hooks = host.object("email").hooks();
    hooks.pause().await.expect("`pause`");
    hooks.resume().await.expect("`resume`");
    host.start("email").await;
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
}

#[tokio::test(start_paused = true)]
async fn g5_a_reader_finishes_what_a_removed_sender_had_logged() {
    let mut host = Host::line().await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    host.stop("big-orders").await;
    host.leaves("big-orders").await;
    gate.release();
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    assert_eq!(host.flow_of("email").doing, Doing::Waits);
    // Nothing is kept for a component that has gone, and nothing of it is left.
    host.push("3").await.expect("a push");
    let readers = host.runner.readers(&id("orders"), "out").expect("a port");
    assert_eq!(readers[0].behind, 0);
    // It is forgotten when it has no reader.
    assert!(host.runner.remove(&id("big-orders")).is_err());
    host.stop("email").await;
    host.leaves("email").await;
    for gone in ["email", "big-orders"] {
        host.runner.remove(&id(gone)).expect("removed");
        assert!(host.runner.flow_of(&id(gone)).is_err());
    }
    // The place of a removed component can be used again.
    host.add::<ScriptedReaction>("audit", 1);
    host.connect("audit", "orders");
    host.begins("audit").await;
    host.push("4").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("audit"), ["4"]);
}

#[tokio::test(start_paused = true)]
async fn g6_a_new_object_keeps_the_data_or_begins_again() {
    let mut host = Host::line().await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    host.pushes(["1", "2"]).await;
    quiet().await;
    let count = |host: &Host| {
        let counts = host.script("email").received();
        counts.last().and_then(|change| change.number("count"))
    };
    host.stop("big-orders").await;
    host.build("big-orders", true);
    host.start("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(count(&host), Some(3.0));

    host.stop("big-orders").await;
    host.build("big-orders", false);
    host.start("big-orders").await;
    host.push("4").await.expect("a push");
    quiet().await;
    // B7: `email` begins again too, and its record has a number of the new epoch.
    assert_eq!(count(&host), Some(1.0));
    let ids = host.script("email").records();
    let places: Vec<_> = ids.iter().map(|record| record.id().position()).collect();
    assert!(places[3].epoch() > places[2].epoch());
    assert_eq!(places[3].number(), 1);
    host.no_event().await;
}
