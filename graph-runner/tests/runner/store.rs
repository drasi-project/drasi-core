// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A state store of the host that panics (S5, C6, C7): it is a failure of its
//! component, and nobody else notices it.

use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering::SeqCst},
    Arc,
};

use drasi_contracts::{contract::prelude::*, Role};
use drasi_graph_runner::{
    ComponentPlan, Doing, Failure, MemoryState, RunnerError, Start, StartedBy, StateRead,
    StateStore, StateWrites,
};
use drasi_scripted_components::{Hook, Keep, ScriptedModel, ScriptedReaction, ScriptedSource};
use futures_util::{future::BoxFuture, stream::BoxStream};
use serde_json::json;

use crate::host::{id, orders, quiet, Host};

/// What the store has is not known, so only an object that begins again can run.
async fn is_torn(host: &mut Host, name: &str) {
    let refused = host.try_start(name, StartedBy::Person).await;
    assert!(matches!(refused, Err(RunnerError::Torn(_))), "{refused:?}");
    let refused = host.try_build(name, true);
    assert!(matches!(refused, Err(RunnerError::Torn(_))), "{refused:?}");
}

const SNAPSHOT: u8 = 1;
pub const WRITE: u8 = 2;
const CLEAR: u8 = 3;
/// It has the first of the writes then.
const HALF_A_WRITE: u8 = 4;
/// The state is gone then.
const HALF_A_CLEAR: u8 = 5;

/// Panics once, at the next call that the test names.
#[derive(Default)]
pub struct Fragile {
    state: MemoryState,
    panics_at: AtomicU8,
    /// The next snapshot panics when it is dropped.
    pub gives_a_bad_snapshot: AtomicBool,
}

/// Code of the host that panics when it is dropped.
struct BadDrop(Arc<dyn StateRead>);

impl Drop for BadDrop {
    fn drop(&mut self) {
        panic!("a bad drop");
    }
}

impl StateRead for BadDrop {
    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>> {
        self.0.read(map, key)
    }

    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
        self.0.entries(map)
    }
}

impl StateStore for BadDrop {
    fn snapshot(&self) -> Arc<dyn StateRead> {
        self.0.clone()
    }

    fn write(&self, _: StateWrites) {}

    fn clear(&self) {}
}

impl Fragile {
    fn call(&self, call: u8) {
        let panics = self.panics_at.compare_exchange(call, 0, SeqCst, SeqCst);
        assert!(panics.is_err(), "a bad key");
    }

    pub fn panics_at(&self, call: u8) {
        self.panics_at.store(call, SeqCst);
    }
}

impl StateRead for Fragile {
    fn read(&self, map: &str, key: &str) -> BoxFuture<'static, Result<Option<Vec<u8>>>> {
        self.state.read(map, key)
    }

    fn entries(&self, map: &str) -> BoxStream<'static, Result<(String, Vec<u8>)>> {
        self.state.entries(map)
    }
}

impl StateStore for Fragile {
    fn snapshot(&self) -> Arc<dyn StateRead> {
        self.call(SNAPSHOT);
        let state = self.state.snapshot();
        match self.gives_a_bad_snapshot.swap(false, SeqCst) {
            true => Arc::new(BadDrop(state)),
            false => state,
        }
    }

    fn write(&self, writes: StateWrites) {
        self.call(WRITE);
        if self.panics_at.load(SeqCst) == HALF_A_WRITE {
            self.state.write(writes.into_iter().take(1).collect());
            return self.call(HALF_A_WRITE);
        }
        self.state.write(writes);
    }

    fn clear(&self) {
        self.call(CLEAR);
        self.state.clear();
        self.call(HALF_A_CLEAR);
    }
}

pub fn is_the_store(failure: &Failure) -> bool {
    let is = matches!(failure, Failure::State(error) if error.to_string().contains("a bad key"));
    is && !failure.is_retryable()
}

/// `orders` feeds `audit` and `big-orders`, which counts in this store and feeds
/// `email`.
async fn fragile_line(buffer: usize) -> (Host, Arc<Fragile>) {
    let store = Arc::new(Fragile::default());
    let mut host = Host::new();
    host.source("orders", buffer).await;
    host.script("big-orders").keep(Keep::Count);
    let state = store.clone();
    host.add_with::<ScriptedModel>("big-orders", 100, json!({}), |plan: &mut ComponentPlan| {
        plan.start = Start::Empty;
        plan.state = Some(state);
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    host.reaction("audit", "orders").await;
    (host, store)
}

fn counts(host: &Host, name: &str) -> Vec<Option<f64>> {
    let received = host.script(name).received();
    let counts = received.iter().map(|change| change.number("count"));
    counts.collect()
}

#[tokio::test(start_paused = true)]
async fn s5_c6_a_store_that_panics_at_a_step_fails_its_component_and_nobody_else() {
    let (mut host, store) = fragile_line(10).await;
    host.push("1").await.expect("a push");
    quiet().await;
    store.panics_at(WRITE);
    host.push("2").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(is_the_store(&failure), "{failure}");
    // Neither the state nor the record of the step is there.
    assert_eq!(counts(&host, "email"), [Some(1.0)]);
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    host.fail("big-orders").await;
    assert_eq!(host.damage("big-orders"), None);
    is_torn(&mut host, "big-orders").await;
    host.begins("big-orders").await;
    host.push("4").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host, "email"), [Some(1.0), Some(1.0)]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn s5_c6_a_store_that_panics_at_a_push_fails_the_source_and_nothing_is_sent() {
    let store = Arc::new(Fragile::default());
    let mut host = Host::new();
    let state = store.clone();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| plan.state = Some(state));
    host.begins("orders").await;
    host.reaction("email", "orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    store.panics_at(WRITE);
    let pushed = out.push("out", orders(["1"])).with_state("last", 1).await;
    assert!(matches!(pushed, Err(PushError::Store(_))), "{pushed:?}");
    let failure = host.failure("orders").await;
    assert!(is_the_store(&failure), "{failure}");
    assert!(host.received("email").is_empty());
    host.fail("orders").await;
    is_torn(&mut host, "orders").await;
    host.begins("orders").await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["2"]);
    host.no_event().await;
}

/// The reader is not at fault, and waits for the sender.
#[tokio::test(start_paused = true)]
async fn s5_b2_a_store_that_panics_at_a_snapshot_fails_the_sender_and_not_the_reader() {
    let (mut host, store) = fragile_line(10).await;
    host.push("1").await.expect("a push");
    quiet().await;
    store.panics_at(SNAPSHOT);
    host.starts::<ScriptedReaction>("log", "big-orders", Start::FromInputs)
        .await;
    let failure = host.failure("big-orders").await;
    assert!(is_the_store(&failure), "{failure}");
    assert_eq!(host.flow_of("log").doing, Doing::Starts);
    host.fail("big-orders").await;
    host.start("big-orders").await;
    assert_eq!(counts(&host, "log"), [Some(1.0)]);
    host.no_event().await;
}

/// The store is emptied before the flow has the new object, or not at all.
#[tokio::test(start_paused = true)]
async fn g6_an_object_whose_data_cannot_be_thrown_away_is_refused() {
    let (mut host, store) = fragile_line(10).await;
    host.push("1").await.expect("a push");
    quiet().await;
    host.stop("big-orders").await;
    let new = host.staged("big-orders");
    store.panics_at(CLEAR);
    let refused = host.try_build("big-orders", false);
    assert!(matches!(refused, Err(RunnerError::State { .. })));
    // The old object is still the one of the component, and nobody knows its data.
    is_torn(&mut host, "big-orders").await;
    host.switches_to("big-orders", new, false);
    host.start("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host, "email")[1..], [Some(1.0)]);

    // The same for a component that leaves.
    host.stop("big-orders").await;
    store.panics_at(CLEAR);
    let refused = host.runner.leaves(&id("big-orders"));
    assert!(matches!(refused, Err(RunnerError::State { .. })));
    host.leaves("big-orders").await;
    host.no_event().await;
}

/// A complete restart that cannot throw the state away has not begun.
#[tokio::test(start_paused = true)]
async fn b6_a_restart_whose_state_cannot_be_thrown_away_is_a_failure() {
    let (mut host, store) = fragile_line(1).await;
    host.push("1").await.expect("a push");
    quiet().await;
    let _gate = host.script("big-orders").hold(Hook::Step);
    host.push("2").await.expect("a push");
    quiet().await;
    host.push("3").await.expect("a push");
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    store.panics_at(CLEAR);
    host.start("big-orders").await;
    let failure = host.failure("big-orders").await;
    assert!(is_the_store(&failure), "{failure}");
    host.fail("big-orders").await;
    is_torn(&mut host, "big-orders").await;
    host.begins("big-orders").await;
    host.push("4").await.expect("a push");
    quiet().await;
    // The count began again.
    assert_eq!(counts(&host, "email"), [Some(1.0), Some(1.0)]);
    host.no_event().await;
}

/// A part of a step is no step, with or without an index store: the record comes again,
/// and its first part would count twice.
#[tokio::test(start_paused = true)]
async fn c6_a_store_that_panics_after_a_part_of_its_writes_is_not_gone_on_with() {
    let (mut host, store) = fragile_line(10).await;
    host.push("1").await.expect("a push");
    quiet().await;
    store.panics_at(HALF_A_WRITE);
    host.push("2").await.expect("a push");
    let failure = host.failure("big-orders").await;
    assert!(is_the_store(&failure), "{failure}");
    host.fail("big-orders").await;
    is_torn(&mut host, "big-orders").await;
    host.begins("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host, "email"), [Some(1.0), Some(1.0)]);
    host.no_event().await;
}

/// The same for a push of a source.
#[tokio::test(start_paused = true)]
async fn c6_a_push_that_the_store_has_a_part_of_is_not_gone_on_with() {
    let store = Arc::new(Fragile::default());
    let mut host = Host::new();
    let state = store.clone();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| plan.state = Some(state));
    host.begins("orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    store.panics_at(HALF_A_WRITE);
    let push = out.push("out", orders(["1"])).with_state("a", 1);
    let pushed = push.with_state("b", 1).await;
    assert!(matches!(pushed, Err(PushError::Store(_))), "{pushed:?}");
    host.failure("orders").await;
    host.fail("orders").await;
    is_torn(&mut host, "orders").await;
    host.begins("orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    let first: Option<u64> = out.state().get("a").await.expect("the state");
    assert_eq!(first, None);
    host.no_event().await;
}

/// The old object would go on with a state that is half empty.
#[tokio::test(start_paused = true)]
async fn c6_g6_a_store_that_panics_half_way_through_a_clear_is_not_gone_on_with() {
    let (mut host, store) = fragile_line(10).await;
    host.push("1").await.expect("a push");
    quiet().await;
    host.stop("big-orders").await;
    let new = host.staged("big-orders");
    store.panics_at(HALF_A_CLEAR);
    let refused = host.try_build("big-orders", false);
    assert!(matches!(refused, Err(RunnerError::State { .. })));
    is_torn(&mut host, "big-orders").await;
    host.switches_to("big-orders", new, false);
    host.start("big-orders").await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(counts(&host, "email"), [Some(1.0), Some(1.0)]);
    host.no_event().await;
}

/// The host's code is dropped without the lock of the graph, so its panic ends nothing.
#[tokio::test(start_paused = true)]
async fn c7_a_refused_plan_is_dropped_without_the_lock() {
    let host = Host::line().await;
    let plan = |name: &str| {
        let mut plan = ComponentPlan::new(id(name), name, Role::Reaction, Ports::default());
        plan.state = Some(Arc::new(BadDrop(Arc::new(MemoryState::default()))));
        plan
    };
    let there = host.runner.add(plan("email"));
    assert!(matches!(there, Err(RunnerError::IsThere(_))));
    let mut from_nowhere = plan("audit");
    from_nowhere.start = Start::FromProvider(id("history"));
    let unknown = host.runner.add(from_nowhere);
    assert!(matches!(unknown, Err(RunnerError::UnknownComponent(_))));
    host.push("1").await.expect("the graph goes on");
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
}

/// A component reads its state in the order of the keys, whatever store has it and
/// whichever of the values was written first.
#[tokio::test]
async fn c7_every_store_gives_the_entries_of_a_map_in_the_order_of_the_keys() {
    // More entries than a store reads at once.
    let expected: Vec<_> = (0..200).map(|key| format!("order-{key:03}")).collect();
    let fill = |store: &dyn StateStore| {
        for key in expected.iter().rev() {
            let write = (("orders".to_owned(), key.clone()), Some(b"1".to_vec()));
            store.write([write].into());
        }
    };
    let (memory, fragile, inside) = (
        MemoryState::default(),
        Fragile::default(),
        MemoryState::default(),
    );
    fill(&memory);
    fill(&fragile);
    fill(&inside);
    // It panics when it is dropped, so it is not.
    let bad_drop = std::mem::ManuallyDrop::new(BadDrop(Arc::new(inside)));
    let snapshots = [memory.snapshot(), fragile.snapshot(), bad_drop.snapshot()];
    let stores: [&dyn StateRead; 6] = [
        &memory,
        &fragile,
        &*bad_drop,
        &*snapshots[0],
        &*snapshots[1],
        &*snapshots[2],
    ];
    for (at, store) in stores.into_iter().enumerate() {
        let entries: Vec<_> = store.entries("orders").try_collect().await.expect("a read");
        let keys: Vec<_> = entries.into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, expected, "store {at}");
    }
}
