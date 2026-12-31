// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component whose own `run` never waits: its readers that start get their
//! answer (B2, B4, B5), and its steps get their turn.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{Observed, Start};
use drasi_scripted_components::{Keep, ScriptedModel, ScriptedReaction};
use serde_json::json;
use tokio::task::{coop::consume_budget, yield_now};

use crate::host::{order, quiet, Host};

fn name(n: usize) -> String {
    format!("{n:05}")
}

/// One thread. `run` of `orders` has 20,000 orders to push, and `big-orders` starts
/// in the middle of them, with a buffer of 1,000 places.
#[tokio::test(start_paused = true)]
async fn b2_b4_b5_a_reader_starts_beside_a_run_that_never_waits() {
    const ORDERS: usize = 20_000;
    let mut host = Host::new();
    let source = host.script("orders");
    source.keep(Keep::Last);
    host.source("orders", 1_000).await;
    for n in 0..ORDERS {
        source.push_in_run("out", order(&name(n), 1));
    }
    // `run` has begun, and it is far from its end.
    let mut pushed = 0;
    while pushed < 100 {
        yield_now().await;
        while let Ok(action) = host.observed.try_recv() {
            pushed += usize::from(matches!(action, Observed::Create { .. }));
        }
    }
    assert!(pushed < ORDERS);
    host.add_with::<ScriptedModel>("big-orders", 1_000, json!({}), |plan| {
        plan.start = Start::FromInputs;
    });
    host.connect("big-orders", "orders");
    host.build("big-orders", false);
    host.start_now("big-orders").await;
    quiet().await;
    host.no_event().await;
    let records = host.script("big-orders").records();
    let first_live = records.iter().position(|record| !record.is_starting_data());
    let (data, live) = records.split_at(first_live.expect("a live record"));
    assert!(!data.is_empty(), "it started before the first push");
    // B5: the live records come after all of the data.
    assert!(live.iter().all(|record| !record.is_starting_data()));
    let ids = records.iter().flat_map(Record::changes).map(Change::id);
    assert!(ids.eq((0..ORDERS).map(name)));
}

/// Pushes one order after another for ever.
#[derive(Default)]
struct Endless {
    pushed: AtomicUsize,
}

#[derive(Settings)]
struct NoSettings {}

#[component("example/endless-source")]
impl Source for Endless {
    type Settings = NoSettings;

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self::default())
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        for n in 0_usize.. {
            let push = out.push("out", order(&name(n), 1)).with_state("last", n);
            push.await?;
            self.pushed.store(n, SeqCst);
        }
        Ok(())
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        let last: Option<usize> = state.get("last").await?;
        // The pushes since the reader took its place, for which it has waited.
        let pushed = self.pushed.load(SeqCst);
        let state = last.map(|n| order(&name(n), pushed.saturating_sub(n) as i64));
        Ok(Present::of(state))
    }
}

async fn starts_beside_an_endless_run() {
    let mut host = Host::new();
    host.add::<Endless>("orders", 10_000_000);
    host.build("orders", false);
    host.start_now("orders").await;
    for reader in ["email", "audit"] {
        host.add_with::<ScriptedReaction>(reader, 1, json!({}), |plan| {
            plan.start = Start::FromInputs;
        });
        host.connect(reader, "orders");
        host.build(reader, false);
        host.start_now(reader).await;
        // The first can start before the first push, and has no data then.
        let script = host.script(reader);
        script.wait_records(3).await.expect("orders");
        let ids = script.received();
        let ids: Vec<usize> = ids[..3]
            .iter()
            .map(|change| change.id().parse().expect("a number"))
            .collect();
        assert!(ids.is_sorted_by(|a, b| a + 1 == *b), "{ids:?}");
        if reader == "audit" {
            assert!(script.records()[0].is_starting_data());
            // A push gives up its turn for the answer, before the runtime asks for it.
            let waited = script.received()[0].number("total");
            assert!(waited.is_some_and(|n| n < 10.0), "{waited:?} pushes");
        }
    }
    host.fail("orders").await;
}

#[tokio::test]
async fn b2_a_run_that_never_ends_answers_its_readers_on_one_thread() {
    starts_beside_an_endless_run().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn b2_a_run_that_never_ends_answers_its_readers_on_several_threads() {
    starts_beside_an_endless_run().await;
}

/// Its `run` is always ready.
#[derive(Settings)]
struct Restless {}

static STEPS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(0);

#[component("example/restless")]
impl Reaction for Restless {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        loop {
            consume_budget().await;
        }
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        STEPS.add_permits(1);
        Ok(())
    }
}

#[tokio::test]
async fn a_run_that_is_always_ready_leaves_room_for_the_steps() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add::<Restless>("email", 1);
    host.connect("email", "orders");
    host.build("email", false);
    host.start_now("email").await;
    host.pushes(["1", "2", "3"]).await;
    let steps = tokio::time::timeout(Duration::from_secs(20), STEPS.acquire_many(3));
    let _three = steps.await.expect("three steps").expect("open");
    host.fail("email").await;
}
