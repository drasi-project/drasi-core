// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a failure does at the moment at which it happens, and which object can
//! work again (P3, S1, S4, S5, G9).

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Doing, Failure, RunnerError, Start, StartedBy};
use drasi_scripted_components::{Hook, Keep, ScriptedModel, ScriptedReaction};
use serde_json::json;

use crate::host::{id, quiet, Host};

/// Panics when it is dropped.
struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        assert!(std::thread::panicking(), "a panic of a drop");
    }
}

/// Its step for the order `drop` never returns, and panics when it is dropped.
/// Its `run` panics at once when the settings say so.
#[derive(Settings)]
struct Explosive {
    #[setting(default = false, keeps_data)]
    run_panics: bool,
    #[setting(default = false, keeps_data)]
    state_panics: bool,
}

#[component("example/explosive")]
impl ContinuousModel for Explosive {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        assert!(!self.run_panics, "a panic of `run`");
        std::future::pending().await
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.changes()[0].id() == "drop" {
            let _bomb = Bomb;
            std::future::pending::<()>().await;
        }
        Ok(step.push("out", record.changes().to_vec())?)
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        assert!(!self.state_panics, "a panic of `present_state`");
        Ok(Present::empty())
    }
}

/// `orders`, with a buffer of this size, and `big-orders` as an [`Explosive`].
async fn explosive(buffer: usize, settings: serde_json::Value) -> Host {
    let mut host = Host::new();
    host.source("orders", buffer).await;
    host.add_with::<Explosive>("big-orders", 10, settings, |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host
}

/// The object is damaged, so it comes back without the number that `runs` needs. A new
/// one that keeps the data goes on.
async fn is_damaged(host: &mut Host, name: &str) {
    assert!(host.damage(name).is_some());
    host.build(name, true);
    host.start(name).await;
}

// ---- An object that a panic damaged

#[tokio::test(start_paused = true)]
async fn s5_a_panic_in_a_drop_at_an_abort_damages_the_object() {
    let mut host = explosive(10, json!({})).await;
    host.push("drop").await.expect("a push");
    quiet().await;
    // The controller stops it, and there is no failure to tell.
    host.fail("big-orders").await;
    let damage = host.damage("big-orders").expect("a damaged object");
    assert!(damage.contains("a panic of a drop"), "{damage}");
    is_damaged(&mut host, "big-orders").await;
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn s5_a_panic_in_a_drop_at_a_lost_place_damages_the_object() {
    let mut host = explosive(1, json!({})).await;
    host.push("drop").await.expect("a push");
    quiet().await;
    host.push("2").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::LostItsPlace(_)), "{failure}");
    host.fail("big-orders").await;
    let damage = host.damage("big-orders").expect("a damaged object");
    assert!(damage.contains("a panic of a drop"), "{damage}");
}

#[tokio::test(start_paused = true)]
async fn s5_a_panic_in_run_damages_the_object() {
    let mut host = explosive(10, json!({"runPanics": true})).await;
    let failure = host.failure("big-orders").await;
    assert!(matches!(&failure, Failure::Panicked(text) if text.contains("a panic of `run`")));
    host.fail("big-orders").await;
    host.settings("big-orders", json!({}));
    is_damaged(&mut host, "big-orders").await;
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn s5_a_panic_in_the_present_state_damages_the_sender_and_not_the_reader() {
    let mut host = explosive(10, json!({"statePanics": true})).await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    let failure = host.failure("big-orders").await;
    let text = "a panic of `present_state`";
    assert!(matches!(&failure, Failure::Panicked(why) if why.contains(text)));
    host.fail("big-orders").await;
    host.settings("big-orders", json!({}));
    is_damaged(&mut host, "big-orders").await;
    host.push("1").await.expect("a push");
    quiet().await;
    // `email` had given up its load and began it again by itself (A8).
    assert_eq!(host.received("email"), ["1"]);
    host.no_event().await;
}

/// C10: a step for a notice is a step.
#[tokio::test(start_paused = true)]
async fn s5_c10_a_panic_in_the_step_for_a_notice_damages_the_object() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", Duration::from_secs(1));
    host.push("1").await.expect("a push");
    quiet().await;
    model.panic_next(Hook::Step);
    sleep(Duration::from_secs(2)).await;
    assert!(matches!(
        host.failure("big-orders").await,
        Failure::Panicked(_)
    ));
    host.fail("big-orders").await;
    is_damaged(&mut host, "big-orders").await;
    // The notice comes again to the new object.
    assert_eq!(host.received("email"), ["1", "look"]);
    host.no_event().await;
}

// ---- The flow stops at the failure, however slow the controller is

/// The controller is busy for 5 seconds when `left` fails.
#[tokio::test(start_paused = true)]
async fn s1_a_reader_takes_the_other_sender_only_up_to_the_failure() {
    let mut host = Host::joined(Duration::from_millis(100)).await;
    host.push_at("right", "1", 1).await;
    host.script("left")
        .fail_next(Hook::Run, Error::permanent("the log is gone"));
    quiet().await;
    for n in 2..=50 {
        host.push_at("right", &n.to_string(), n).await;
        sleep(Duration::from_millis(100)).await;
    }
    // "1" was logged before `left` ceased.
    assert_eq!(host.received("joined"), ["1"]);
    assert_eq!(host.flow_of("joined").doing, Doing::Waits);
    host.failure("left").await;
    host.fail("left").await;
    host.start("left").await;
    sleep(Duration::from_secs(6)).await;
    assert_eq!(host.received("joined").len(), 50);
    host.no_event().await;
}

/// `email` starts from `big-orders`, which has failed.
#[tokio::test(start_paused = true)]
async fn b2_a_reader_does_not_load_from_a_sender_that_has_failed() {
    let mut host = Host::line().await;
    let model = host.script("big-orders");
    model.keep(Keep::Last);
    host.push("1").await.expect("a push");
    quiet().await;
    model.fail_step(1, Error::permanent("no answer"));
    host.push("2").await.expect("a push");
    quiet().await;
    host.starts::<ScriptedReaction>("audit", "big-orders", Start::FromInputs)
        .await;
    assert_eq!(host.flow_of("audit").doing, Doing::Starts);
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    host.start("big-orders").await;
    assert_eq!(host.received("audit"), ["1", "2"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn s4_a_reader_that_has_failed_is_never_called_slow() {
    let mut host = Host::two_readers(1).await;
    let email = host.script("email");
    email.fail_step(1, Error::permanent("no address"));
    host.push("1").await.expect("a push");
    quiet().await;
    let readers = host.runner.readers(&id("orders"), "out").expect("a port");
    assert_eq!(readers[0].activity, Activity::Failed);
    assert_eq!((readers[0].behind, readers[0].slow), (1, false));
    host.failure("email").await;
}

/// The controller has only the hooks left to call: the object comes by itself.
#[tokio::test(start_paused = true)]
async fn p3_g4_a_failure_ends_the_work_and_the_object_comes_back_without_a_call() {
    let mut host = Host::line().await;
    let email = host.script("email");
    let gate = email.hold_step();
    email.fail_step(2, Error::retryable("no answer"));
    host.pushes(["1", "2", "3"]).await;
    gate.entered().await.expect("the step has begun");
    // Also when the failure comes in the middle of a drain.
    let stop = host.runner.stops(&id("email"), StopMode::Drain);
    stop.expect("a stop");
    gate.release();
    host.failure("email").await;
    host.gets_back("email").await;
    // Both are accepted, and change nothing.
    for mode in [StopMode::Abort, StopMode::Drain] {
        host.runner.stops(&id("email"), mode).expect("accepted");
    }
    let stopped = host.object("email").hooks().stop(StopMode::Abort).await;
    stopped.expect("`stop`");
    host.runner.rests(&id("email")).expect("at rest");
    let ended = host.runner.stops(&id("email"), StopMode::Abort);
    assert!(matches!(ended, Err(RunnerError::DoesNotWork(_))));
    host.start("email").await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}

// ---- Who asks for a start (G9)

/// A step of `email` fails, and `orders` pushes at the full buffer before the
/// controller has done anything.
#[tokio::test(start_paused = true)]
async fn g9_one_stop_has_one_failure_and_a_retry_does_not_end_an_error() {
    let mut host = Host::two_readers(1).await;
    host.script("email")
        .fail_step(1, Error::retryable("no answer"));
    host.push("1").await.expect("a push");
    quiet().await;
    host.push("2").await.expect("a push");
    quiet().await;
    let failure = host.failure("email").await;
    assert!(matches!(failure, Failure::Step { .. }) && failure.is_retryable());
    host.fail("email").await;
    host.no_event().await;

    // The graph tries again by itself, and hears of the error.
    host.start_as("email", StartedBy::Graph).await;
    assert!(matches!(
        host.failure("email").await,
        Failure::LostItsPlace(_)
    ));
    host.fail("email").await;
    let refused = host.try_start("email", StartedBy::Graph).await;
    let Err(RunnerError::InError { inputs, .. }) = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(inputs[0].sender, "orders");
    assert_eq!(host.flow_of("email").doing, Doing::Failed);
    host.start("email").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["3"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g9_a_component_that_has_failed_or_drains_cannot_pause() {
    let mut host = Host::two_readers(1).await;
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.runner
        .stops(&id("email"), StopMode::Drain)
        .expect("a stop");
    let refused = host.runner.pauses(&id("email"));
    assert!(matches!(refused, Err(RunnerError::Stops(_))), "{refused:?}");
    gate.release();
    host.stops_now("email", StopMode::Drain).await;
    host.start("email").await;

    // The controller has not read that `email` lost its place.
    let _gate = host.script("email").hold_step();
    host.push("2").await.expect("a push");
    quiet().await;
    host.push("3").await.expect("a push");
    let refused = host.runner.pauses(&id("email"));
    assert!(
        matches!(refused, Err(RunnerError::HasFailed(_))),
        "{refused:?}"
    );
    host.failure("email").await;
    host.gets_back("email").await;
    assert!(host.runner.pauses(&id("email")).is_err());
}

/// A component that lost its place while it was paused: the resume ends in the
/// failure, which the user sees before anything begins again.
#[tokio::test(start_paused = true)]
async fn g9_a_resume_tells_the_error_and_does_not_end_it() {
    let mut host = Host::two_readers(1).await;
    host.runner.pauses(&id("email")).expect("a pause");
    host.gets_back("email").await;
    for order in ["1", "2"] {
        host.push(order).await.expect("a push");
        quiet().await;
    }
    host.start_as("email", StartedBy::Graph).await;
    assert!(matches!(
        host.failure("email").await,
        Failure::LostItsPlace(_)
    ));
    host.fail("email").await;
    assert!(host.received("email").is_empty());
    let refused = host.try_start("email", StartedBy::Graph).await;
    assert!(matches!(refused, Err(RunnerError::InError { .. })));
}

/// `email` reads `big-orders`, which loses its place in the middle of a drain.
#[tokio::test(start_paused = true)]
async fn s1_s7_the_readers_of_a_component_in_error_hear_it_at_once() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.add::<ScriptedModel>("big-orders", 10);
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    let _gate = host.script("big-orders").hold_step();
    host.push("1").await.expect("a push");
    quiet().await;
    let stop = host.runner.stops(&id("big-orders"), StopMode::Drain);
    stop.expect("a stop");
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(host.flow_of("email").doing, Doing::Waits);
    let readers = host.runner.readers(&id("big-orders"), "out");
    let readers = readers.expect("a port");
    assert_eq!(readers[0].activity, Activity::WaitingForSender);
    // The drain has lost a record, so it does not end as one that is whole.
    let failure = host.failure("big-orders").await;
    let Failure::LostItsPlace(inputs) = &failure else {
        panic!("{failure}");
    };
    assert_eq!((&*inputs[0].port, &*inputs[0].sender), ("in", "orders"));
    host.stops_now("big-orders", StopMode::Drain).await;
    host.no_event().await;
    // G9: the next start is answered with the failure too, and the one after it ends
    // the error.
    host.start("big-orders").await;
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    host.start("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(
        host.received("big-orders").last().map(String::as_str),
        Some("3")
    );
    host.no_event().await;
}

/// Silence after a drain means that each record was done.
#[tokio::test(start_paused = true)]
async fn g4_a_drain_that_loses_nothing_ends_without_a_failure() {
    let mut host = Host::two_readers(3).await;
    let gate = host.script("email").hold_step();
    host.pushes(["1", "2"]).await;
    let stop = host.runner.stops(&id("email"), StopMode::Drain);
    stop.expect("a stop");
    host.push("3").await.expect("a push");
    gate.release();
    host.stops_now("email", StopMode::Drain).await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.no_event().await;
}

/// G4: a stop with a drain after one at once is no way back to the data.
#[tokio::test(start_paused = true)]
async fn g4_a_drain_that_is_asked_for_after_an_abort_changes_nothing() {
    let mut host = Host::line().await;
    let gate = host.script("big-orders").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    let model = id("big-orders");
    for mode in [StopMode::Drain, StopMode::Abort, StopMode::Drain] {
        host.runner.stops(&model, mode).expect("a stop");
    }
    host.stops_now("big-orders", StopMode::Abort).await;
    assert!(host.received("email").is_empty());
    drop(gate);
    host.start("big-orders").await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.no_event().await;
}
