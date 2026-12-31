// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The moment at which the work of the graph is done: [`Runner::idle`]. The clock is
//! paused, so a wait that ends with no time passed ended by a signal and by no timer.
//!
//! [`Runner::idle`]: drasi_graph_runner::Runner::idle

use std::{
    future::{poll_fn, Future},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc,
    },
    task::Poll,
};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Command, Doing, Options, RunnerError, Start};
use drasi_scripted_components::{
    Hook, Outcome, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;
use tokio::time::Instant;

use crate::host::{id, orders, Host, BEGIN};

const MINUTE: Duration = Duration::from_secs(60);

/// Waits until the graph has no work, in no time.
async fn is_done(host: &Host) {
    let began = Instant::now();
    let idle = tokio::time::timeout(MINUTE, host.runner.idle()).await;
    idle.expect("the work ends").expect("a graph");
    assert_eq!(began.elapsed(), Duration::ZERO, "a timer ended the wait");
}

/// The graph has work for as long as nobody does something.
async fn works_on(host: &Host) {
    let idle = tokio::time::timeout(MINUTE, host.runner.idle()).await;
    assert!(idle.is_err(), "it has work: {idle:?}");
}

/// A graph whose time stands still until a test moves it, with `big-orders`, which has the
/// port `due` for notices.
async fn with_a_clock_that_stands() -> (Host, Arc<AtomicU64>) {
    let clock = Arc::new(AtomicU64::new(BEGIN.as_millis()));
    let read = clock.clone();
    let mut host = Host::with(Options {
        clock: Some(Arc::new(move || GraphTime::from_millis(read.load(SeqCst)))),
        ..Options::default()
    });
    host.source("orders", 100).await;
    let settings = json!({"notices": ["due"]});
    host.add_with::<ScriptedModel>("big-orders", 100, settings, |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    (host, clock)
}

#[tokio::test(start_paused = true)]
async fn it_ends_when_the_last_record_is_processed() {
    let host = Host::line().await;
    is_done(&host).await;
    for round in 1..20 {
        host.pushes(["1", "2", "3"]).await;
        is_done(&host).await;
        assert_eq!(host.received("email").len(), 3 * round);
    }
}

#[tokio::test(start_paused = true)]
async fn it_does_not_end_while_a_step_is_held() {
    let host = Host::line().await;
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    works_on(&host).await;
    // It waits already when the step ends.
    let (ended, ()) = tokio::join!(host.runner.idle(), async {
        gate.entered().await.expect("the step has begun");
        gate.release();
    });
    ended.expect("a graph");
    assert_eq!(host.received("email"), ["1"]);
    is_done(&host).await;
}

#[tokio::test(start_paused = true)]
async fn c10_a_due_notice_holds_it_and_a_later_one_does_not() {
    let (host, clock) = with_a_clock_that_stands().await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("7").await.expect("a push");
    is_done(&host).await;
    assert_eq!(model.records().len(), 1);
    clock.fetch_add(59_999, SeqCst);
    is_done(&host).await;
    assert_eq!(model.records().len(), 1);

    // The task of the component looks at the clock once in a second. This is no reason to
    // wait: whoever waits for the end of the work wakes it.
    let gate = model.hold_step();
    clock.fetch_add(1, SeqCst);
    works_on(&host).await;
    gate.release();
    is_done(&host).await;
    let records = model.records();
    assert_eq!(records.len(), 2);
    assert!(records[1].is_notice());
}

/// C5: a record that waits for a sender that lags cannot be processed yet. When the clock
/// passes its window, it can.
#[tokio::test(start_paused = true)]
async fn c5_a_record_in_its_window_does_not_hold_it() {
    let clock = Arc::new(AtomicU64::new(BEGIN.as_millis()));
    let read = clock.clone();
    let mut host = Host::with(Options {
        clock: Some(Arc::new(move || GraphTime::from_millis(read.load(SeqCst)))),
        ..Options::default()
    });
    host.source("left", 10).await;
    host.source("right", 10).await;
    let inputs = json!({"inputs": ["l", "r"]});
    host.add_with::<ScriptedReaction>("joined", 1, inputs, |plan| {
        plan.start = Start::Empty;
        plan.reorder_window = MINUTE;
    });
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    host.push_at("left", "1", 5).await;
    is_done(&host).await;
    assert!(host.received("joined").is_empty());
    clock.fetch_add(60_000, SeqCst);
    is_done(&host).await;
    assert_eq!(host.received("joined"), ["1"]);
}

#[tokio::test(start_paused = true)]
async fn s5_a_reader_that_has_failed_does_not_hold_it() {
    let mut host = Host::two_readers(100).await;
    let email = host.script("email");
    email.fail_step(1, Error::permanent("no such address"));
    host.push("1").await.expect("a push");
    host.failure("email").await;
    host.fail("email").await;
    host.pushes(["2", "3"]).await;
    is_done(&host).await;
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    assert_eq!(host.flow_of("email").doing, Doing::Stopped);
}

/// S3: a push that would lose a reader gives up its turn once. It goes on meanwhile.
#[tokio::test(start_paused = true)]
async fn a_push_that_has_given_up_its_turn_holds_it() {
    let mut host = Host::new();
    host.source("orders", 1).await;
    host.reaction("email", "orders").await;
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    let mut push = Box::pin(host.push("2"));
    let at_once = poll_fn(|context| Poll::Ready(push.as_mut().poll(context).is_ready())).await;
    assert!(!at_once, "it gives up its turn");
    // Nobody but the push has work.
    host.command("email", Command::Stop);
    works_on(&host).await;
    push.await.expect("a push");
    is_done(&host).await;
}

/// The object of a component that failed is on its way back: the work is not done.
#[tokio::test(start_paused = true)]
async fn s5_it_ends_after_the_events_of_a_failure() {
    let mut host = Host::two_readers(100).await;
    let email = host.script("email");
    email.fail_step(1, Error::permanent("no such address"));
    let told = host.runner.idle().await.expect("a graph");
    host.push("1").await.expect("a push");
    let now = host.runner.idle().await.expect("a graph");
    // `Failed` and `WorkEnded`.
    assert_eq!(now, told + 2);
    host.failure("email").await;
    host.fail("email").await;
}

#[tokio::test(start_paused = true)]
async fn a_reader_that_does_not_process_does_not_hold_it() {
    let mut host = Host::line().await;
    host.command("email", Command::Stop);
    host.push("1").await.expect("a push");
    is_done(&host).await;
    assert_eq!(host.flow_of("email").doing, Doing::Stopped);
    host.command("email", Command::Start);
    is_done(&host).await;
    assert_eq!(host.received("email"), ["1"]);

    // `email` waits for `big-orders`, which is stopped.
    host.stop("big-orders").await;
    host.push("2").await.expect("a push");
    is_done(&host).await;
    assert_eq!(host.flow_of("email").doing, Doing::Waits);
}

/// B3: the starting data is work, and what a provider that is stopped does not give is none.
#[tokio::test(start_paused = true)]
async fn b3_a_load_holds_it_while_somebody_gives_the_data() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.build("history", false);
    let history = Start::FromProvider(id("history"));
    host.script("history").provide(orders(["1", "2"]));
    let gate = host.script("history").hold(Hook::Provide);
    host.add_with::<ScriptedReaction>("email", 1, json!({}), |plan| plan.start = history);
    host.connect("email", "orders");
    host.build("email", false);
    host.start_now("email").await;
    is_done(&host).await;
    assert_eq!(host.flow_of("email").doing, Doing::Loads);
    host.start("history").await;
    works_on(&host).await;
    gate.release();
    is_done(&host).await;
    assert_eq!(host.received("email"), ["1", "2"]);
}

/// A12: a drain has nothing to wait for either.
#[tokio::test(start_paused = true)]
async fn g10_idle_returns_while_a_reader_waits_for_the_object_of_a_sender() {
    let history = Start::FromProvider(id("history"));
    for (start, doing) in [(Start::Empty, Doing::Starts), (history, Doing::Loads)] {
        let mut host = Host::new();
        host.add::<ScriptedSource>("orders", 10);
        host.add::<ScriptedBootstrapProvider>("history", 1);
        host.script("history").provide(orders(["h1"]));
        host.begins("history").await;
        host.add_with::<ScriptedReaction>("email", 1, json!({}), |plan| plan.start = start);
        host.connect("email", "orders");
        host.build("email", false);
        host.start_now("email").await;
        is_done(&host).await;
        assert_eq!(host.flow_of("email").doing, doing);
        let loaded = host.received("email");
        assert_eq!(loaded.is_empty(), doing == Doing::Starts);

        // The switch of the user, and then the stop of the component.
        host.command("email", Command::Drain);
        assert_eq!(host.flow_of("email").doing, Doing::Stopped);
        host.command("email", Command::Start);
        is_done(&host).await;
        assert_eq!(host.flow_of("email").doing, doing);
        let began = Instant::now();
        host.runner
            .stops(&id("email"), StopMode::Drain)
            .expect("a stop");
        host.stops_now("email", StopMode::Drain).await;
        assert_eq!(began.elapsed(), Duration::ZERO, "nothing is left to do");

        host.start_now("email").await;
        is_done(&host).await;
        let before = host.received("email").len();
        host.begins("orders").await;
        host.push("1").await.expect("a push");
        is_done(&host).await;
        assert_eq!(host.received("email")[before..], ["1"]);
        host.no_event().await;
    }
}

#[tokio::test(start_paused = true)]
async fn new_settings_hold_it_until_the_object_has_answered() {
    let mut host = Host::line().await;
    let gate = host.script("email").hold(Hook::SettingsChanged);
    let sent = host.runner.settings_changed(&id("email"), json!({}));
    sent.expect("it works");
    works_on(&host).await;
    gate.release();
    is_done(&host).await;
    host.settings_answer("email").await;
}

/// It never waits for the end of `run`, which a source has for as long as it is Running.
#[tokio::test(start_paused = true)]
async fn a_run_that_goes_on_does_not_hold_it_and_a_closed_runner_refuses() {
    let host = Host::line().await;
    host.script("email").next(Hook::Run, Outcome::Succeed);
    is_done(&host).await;
    // One who waits hears of the end too.
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    let (idle, ()) = tokio::join!(host.runner.idle(), host.runner.close());
    assert!(matches!(idle, Err(RunnerError::Closed)), "{idle:?}");
}

/// Whether a step of a [`Slow`] goes on.
static GOES_ON: AtomicBool = AtomicBool::new(false);

struct Call;

impl Drop for Call {
    fn drop(&mut self) {
        GOES_ON.store(false, SeqCst);
    }
}

/// Its step for the order `slow` ends only when the graph drops it.
#[derive(Settings)]
struct Slow {}

#[component("example/slow")]
impl Reaction for Slow {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        if record.changes()[0].id() == "slow" {
            GOES_ON.store(true, SeqCst);
            let _call = Call;
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

/// The component has just given up what its step is for. The graph has work until the call has
/// returned.
async fn ends_after_the_call(host: &Host) {
    assert!(GOES_ON.load(SeqCst), "the step has begun");
    is_done(host).await;
    assert!(!GOES_ON.load(SeqCst), "a call goes on");
}

/// A8, A11: a reader that gives up its load, or its record, has a step that goes on still.
/// This is so too when another load has begun meanwhile and waits for its provider (A10).
#[tokio::test(start_paused = true)]
async fn a8_a11_a_step_whose_record_was_given_up_holds_it_until_the_call_has_returned() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.script("history").provide(orders(["slow"]));
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    host.add_with::<Slow>("email", 1, json!({}), |plan| {
        plan.start = Start::FromProvider(id("history"));
    });
    host.connect("email", "orders");
    host.begins("email").await;
    works_on(&host).await;
    assert_eq!(host.flow_of("email").doing, Doing::Loads);

    host.command("email", Command::Stop);
    ends_after_the_call(&host).await;

    host.command("email", Command::Start);
    works_on(&host).await;
    host.command("history", Command::Stop);
    host.command("email", Command::Stop);
    host.command("email", Command::Start);
    assert_eq!(host.flow_of("email").doing, Doing::Loads);
    ends_after_the_call(&host).await;

    host.script("history").provide(orders(["1"]));
    host.command("history", Command::Start);
    is_done(&host).await;
    host.push("slow").await.expect("a push");
    works_on(&host).await;
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    host.command("email", Command::Stop);
    ends_after_the_call(&host).await;
    host.no_event().await;
}
