// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the page of call sites promises to an author, with components of these
//! tests: the scripted ones cannot say when a future of theirs is dropped.

use std::sync::{
    atomic::{AtomicU64, Ordering::SeqCst},
    Mutex, PoisonError,
};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::Failure;
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction};
use serde_json::json;

use crate::host::{id, order, orders, quiet, Host};

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn log(line: impl Into<String>) {
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.push(line.into());
}

fn logged() -> Vec<String> {
    std::mem::take(&mut *LOG.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Says when the future that has it is dropped.
struct Dropped(&'static str);

impl Drop for Dropped {
    fn drop(&mut self) {
        log(self.0);
    }
}

/// Never returns from `run` or from a step.
#[derive(Settings)]
struct Endless {}

#[component("example/endless")]
impl Reaction for Endless {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        log("start");
        Ok(())
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        log("stop");
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        let _dropped = Dropped("the step is dropped");
        std::future::pending().await
    }

    async fn run(&self) -> Result<()> {
        let _dropped = Dropped("`run` is dropped");
        std::future::pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn run_and_the_step_are_dropped_before_the_hook_is_called() {
    let _turn = TURN.lock().await;
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add::<Endless>("email", 1);
    host.connect("email", "orders");
    logged();
    host.begins("email").await;
    host.push("1").await.expect("a push");
    quiet().await;
    host.fail("email").await;
    let mut lines = logged();
    lines[1..3].sort();
    let dropped = ["`run` is dropped", "the step is dropped"];
    assert_eq!(lines, ["start", dropped[0], dropped[1], "stop"]);
}

/// The smallest source of the page, with a second port.
#[derive(Settings)]
struct Counter {
    #[setting(default = 1000, keeps_data)]
    every_ms: u64,
}

#[component("example/counter")]
impl Source for Counter {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        ports.output("lines");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut last: u64 = out.state().get("last").await?.unwrap_or(0);
        loop {
            sleep(Duration::from_millis(self.every_ms)).await;
            last += 1;
            out.push("out", order(&last.to_string(), 100))
                .and("lines", order(&format!("line-{last}"), 1))
                .with_state("last", last)
                .await?;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn c6_a_source_goes_on_from_the_state_that_went_with_its_last_push() {
    let mut host = Host::new();
    host.add::<Counter>("orders", 10);
    host.begins("orders").await;
    host.reaction("email", "orders").await;
    host.add::<ScriptedReaction>("audit", 1);
    host.connect_ports("audit", "in", "orders", "lines");
    host.begins("audit").await;
    let email = host.script("email");
    email.wait_records(2).await.expect("two orders");
    host.stop("orders").await;
    host.start("orders").await;
    email.wait_records(3).await.expect("a third order");
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    // C2, C6: the record of the second port of each push.
    quiet().await;
    assert_eq!(host.received("audit"), ["line-1", "line-2", "line-3"]);
    let position = email.records()[2].id().position();
    assert_eq!(position.number(), 3);
}

/// A step fails after it sent through both ports, and then it succeeds.
#[tokio::test(start_paused = true)]
async fn c2_c6_a_step_sends_through_two_ports_or_through_none() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let settings = json!({"outputs": ["big", "small"]});
    let empty = |plan: &mut drasi_graph_runner::ComponentPlan| {
        plan.start = drasi_graph_runner::Start::Empty;
    };
    host.add_with::<ScriptedModel>("big-orders", 10, settings, empty);
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    for (reader, port) in [("email", "big"), ("audit", "small"), ("log", "small")] {
        host.add::<ScriptedReaction>(reader, 1);
        host.connect_ports(reader, "in", "big-orders", port);
        host.begins(reader).await;
    }
    let model = host.script("big-orders");
    model.sends("small", |record| {
        let changes = record.changes().iter();
        let small = changes.map(|change| order(&format!("small-{}", change.id()), 1));
        small.collect()
    });
    model.fail_step(1, Error::retryable("no answer"));
    host.pushes(["1", "2"]).await;
    host.failure("big-orders").await;
    for reader in ["email", "audit", "log"] {
        assert!(host.received(reader).is_empty());
    }
    host.fail("big-orders").await;
    host.start("big-orders").await;
    assert_eq!(host.received("email"), ["1", "2"]);
    for reader in ["audit", "log"] {
        assert_eq!(host.received(reader), ["small-1", "small-2"]);
    }
    let ids = |name: &str| {
        let records = host.script(name).records().into_iter();
        records.map(|r| r.id().to_string()).collect::<Vec<_>>()
    };
    // C2: the two readers of a port get the same records, with the same ids.
    assert_eq!(ids("audit"), ids("log"));
    assert_ne!(ids("audit"), ids("email"));
}

#[tokio::test(start_paused = true)]
async fn c6_a_push_of_nothing_sends_nothing_and_stores_its_state() {
    let host = Host::line().await;
    let out = host.script("orders").outputs().await.expect("`run`");
    out.push("out", Changes::new())
        .with_state("last", 7)
        .await
        .expect("a push");
    let last: Option<u64> = out.state().get("last").await.expect("the state");
    assert_eq!(last, Some(7));

    let nowhere = out.push("other", orders(["1"])).with_state("last", 8);
    assert!(matches!(nowhere.await, Err(PushError::NoSuchPort { port }) if port == "other"));
    let twice = out.push("out", orders(["1"])).and("out", orders(["2"]));
    assert!(matches!(twice.await, Err(PushError::SecondPush { port }) if port == "out"));
    let last: Option<u64> = out.state().get("last").await.expect("the state");
    assert_eq!(last, Some(7));
    quiet().await;
    assert!(host.received("big-orders").is_empty());
}

/// Panics in its first step, and counts in a field what no error can undo.
#[derive(Settings)]
struct Fragile {}

static STEPS: AtomicU64 = AtomicU64::new(0);

#[component("example/fragile")]
impl Reaction for Fragile {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        assert!(STEPS.fetch_add(1, SeqCst) > 0, "the first step panics");
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn s5_a_panic_damages_one_object_and_the_controller_gets_it_back() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add::<Fragile>("email", 1);
    host.connect("email", "orders");
    host.begins("email").await;
    host.reaction("audit", "orders").await;
    host.push("1").await.expect("a push");
    let failure = host.failure("email").await;
    assert!(matches!(&failure, Failure::Panicked(text) if text.contains("the first step panics")));
    assert!(!failure.is_retryable());
    host.fail("email").await;
    // A new object that keeps the data gets the same record.
    host.build("email", true);
    host.start("email").await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(STEPS.load(SeqCst), 3);
    assert_eq!(host.received("audit"), ["1", "2"]);
    assert_eq!(host.script("audit").count(Hook::Run), 1);
    let readers = host.runner.readers(&id("orders"), "out").expect("a port");
    assert!(readers.iter().all(|reader| reader.behind == 0));
    host.no_event().await;
}
