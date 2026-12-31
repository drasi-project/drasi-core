// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The process begins again (C9). A runner has the graph of one process, so the next
//! runner is the next process, with the same components.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use drasi_contracts::{contract::prelude::*, sync::MutexExt};
use drasi_graph_runner::{MemoryState, Options, RunnerError, Start};
use drasi_scripted_components::{Keep, ScriptedModel};
use serde_json::json;

use crate::host::{id, quiet, Host};

/// 2026-12-30, and an hour later.
const FIRST: u64 = 1_798_588_800_000;
const SECOND: u64 = FIRST + 3_600_000;

/// A process whose clock stands at this time.
fn process(time: u64) -> Host {
    Host::with(Options {
        clock: Some(Arc::new(move || GraphTime::from_millis(time))),
        ..Options::default()
    })
}

/// What `big-orders` and `email` got in one process: starting data, records, a notice of
/// `big-orders`, and the records of its second object.
async fn records_of(time: u64) -> Vec<Record> {
    let mut host = process(time);
    host.script("orders").keep(Keep::Last);
    host.source("orders", 100).await;
    host.push("1").await.expect("a push");
    let settings = json!({"notices": ["due"]});
    host.add_with::<ScriptedModel>("big-orders", 100, settings, |plan| {
        plan.start = Start::FromInputs;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    let model = host.script("big-orders");
    model.notify("due", "look", Duration::ZERO);
    host.push("2").await.expect("a push");
    quiet().await;
    host.stop("big-orders").await;
    host.build("big-orders", false);
    host.start("big-orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    host.no_event().await;
    let records = [model.records(), host.script("email").records()].concat();
    assert!(records.iter().any(Record::is_starting_data));
    assert!(records.iter().any(Record::is_notice));
    records
}

/// Each link of each id, as it is shown.
fn ids(records: &[Record]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for record in records {
        let mut link = Some(record.id());
        while let Some(id) = link {
            ids.insert(id.to_string());
            link = id.cause();
        }
    }
    ids
}

#[tokio::test(start_paused = true)]
async fn c9_no_record_has_the_id_of_a_record_of_the_process_before() {
    let first = ids(&records_of(FIRST).await);
    let second = ids(&records_of(SECOND).await);
    assert_eq!(first.len(), second.len());
    let both: Vec<_> = first.intersection(&second).collect();
    assert!(both.is_empty(), "{both:?}");
}

/// The epochs of the outputs are the even numbers. The first one is twice the Graph Time at
/// which the runner was made, and each new object has the next one.
#[tokio::test(start_paused = true)]
async fn c9_a6_the_epochs_begin_at_the_graph_time_of_the_process() {
    let mut epochs: Vec<_> = records_of(FIRST)
        .await
        .iter()
        .filter(|record| *record.id().component() == id("big-orders"))
        .filter(|record| !record.is_starting_data() && !record.is_notice())
        .map(|record| record.id().position().epoch())
        .collect();
    epochs.dedup();
    assert_eq!(epochs, [2 * FIRST, 2 * FIRST + 2]);
}

/// C9, B2, C10: an input can have the name of the port for notices, so the starting data and
/// the notices of `big-orders` both have (`big-orders`, `due`) in their ids. The runner counts
/// the loads and the flow counts the epochs of the notices, and the second count reaches a
/// number of the first when `big-orders` begins again often enough.
#[tokio::test(start_paused = true)]
async fn c9_a_record_of_starting_data_and_an_output_record_never_have_one_id() {
    let mut host = process(FIRST);
    host.script("orders").keep(Keep::Last);
    host.source("orders", 100).await;
    host.push("1").await.expect("a push");
    let settings = json!({"inputs": ["due"], "notices": ["due"]});
    host.add_with::<ScriptedModel>("big-orders", 100, settings, |plan| {
        plan.start = Start::FromInputs;
    });
    host.connect_to("big-orders", "due", "orders");
    host.begins("big-orders").await;
    let model = host.script("big-orders");
    for _ in 0..20 {
        model.notify("due", "look", Duration::ZERO);
        host.push("2").await.expect("a push");
        quiet().await;
        host.stop("big-orders").await;
        host.build("big-orders", false);
        host.start("big-orders").await;
    }
    host.no_event().await;
    let records = model.records();
    let notices: Vec<_> = records.iter().filter(|r| r.is_notice()).collect();
    assert_eq!(notices.len(), 20);
    let mut seen = BTreeMap::new();
    for record in &records {
        if let Some(other) = seen.insert(record.id().to_string(), record) {
            panic!("two records have one id:\n{other:?}\n{record:?}");
        }
    }
}

/// C9, LG3: `orders` leaves the graph and is added again under the same id. Another component
/// can have its place in the flow by then, which counts the epochs of each place.
#[tokio::test(start_paused = true)]
async fn c9_a_component_that_is_added_again_never_gives_an_id_a_second_time() {
    let mut host = process(FIRST);
    let mut epochs = Vec::new();
    let mut seen = BTreeSet::new();
    for (round, reader) in ["email", "audit", "sms", "archive"].into_iter().enumerate() {
        host.source("orders", 100).await;
        host.reaction(reader, "orders").await;
        for order in ["1", "2"] {
            host.push(order).await.expect("a push");
        }
        quiet().await;
        let records = host.script(reader).records();
        assert_eq!(records.len(), 2);
        for record in &records {
            assert!(seen.insert(record.id().to_string()), "{:?}", record.id());
        }
        epochs.push(records[0].id().position().epoch());
        for name in [reader, "orders"] {
            host.stop(name).await;
            host.leaves(name).await;
            host.runner.remove(&id(name)).expect("removed");
        }
        // The first one takes the place that `orders` had, and the others are not there long.
        let other = format!("returns{round}");
        host.source(&other, 100).await;
        if round == 2 {
            host.stop(&other).await;
            host.leaves(&other).await;
            host.runner.remove(&id(&other)).expect("removed");
        }
    }
    assert!(epochs.is_sorted_by(|a, b| a < b), "{epochs:?}");
}

/// C8: without a clock of the host the first epoch is the time of the system, from the first
/// moment on. The clock of the runtime runs here, as it does in a program.
#[tokio::test]
async fn c9_c8_without_a_clock_the_epochs_begin_at_the_time_of_the_system() {
    let now = || {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        now.expect("a time after 1970").as_millis()
    };
    let before = now();
    let mut host = Host::with(Options::default());
    let made = now();
    host.source("orders", 100).await;
    host.reaction("email", "orders").await;
    host.push("1").await.expect("a push");
    let email = host.script("email");
    email.wait_records(1).await.expect("an order");
    let epoch = u128::from(email.records()[0].id().position().epoch());
    let range = 2 * before..=2 * made;
    assert!(
        epoch % 2 == 0 && range.contains(&epoch),
        "{before} {epoch} {made}"
    );
}

/// The price of a clock of the host: one that says the same time in two processes gives
/// the same ids again. A test wants that, and a host whose ids an outside system keeps
/// must give a clock that goes on.
#[tokio::test(start_paused = true)]
async fn c9_a_clock_that_begins_again_at_the_same_time_gives_the_same_ids() {
    let first = records_of(FIRST).await;
    let second = records_of(FIRST).await;
    assert_eq!(first, second);
}

/// What a [`Keeper`] knew at each of its steps, and what came: in its state, the place of
/// the record before; outside of the graph, whether it had the place already.
type Seen = Mutex<Vec<(Option<Place>, bool, Record)>>;
type Place = (u64, u64);
static SEEN: Seen = Mutex::new(Vec::new());

/// Keeps the place of its last record in its state, and each place in a system outside.
#[derive(Settings)]
struct Keeper {}

#[component("example/keeper")]
impl Reaction for Keeper {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let before = step.state().get("place").await?;
        let place = record.id().position();
        let place = (place.epoch(), place.number());
        step.state().put("place", place).await?;
        let mut seen = SEEN.lock_recover();
        let is_there = seen.iter().any(|(_, _, old)| old.id() == record.id());
        seen.push((before, is_there, record));
        Ok(())
    }
}

/// B6, G6, C9: the store of `email` outlives the process and has a place of the first one.
/// The numbers of the second one begin again, so that place would be the one of another
/// record. The new process has no object that could go on with the state, so `email` starts
/// completely: nothing is kept, and it gets everything that `orders` has.
#[tokio::test(start_paused = true)]
async fn c9_b6_a_place_that_was_kept_is_no_place_of_the_next_process() {
    let kept = Arc::new(MemoryState::default());
    for time in [FIRST, SECOND] {
        let mut host = process(time);
        host.script("orders").keep(Keep::Last);
        host.source("orders", 100).await;
        host.push("1").await.expect("a push");
        let state = kept.clone();
        host.add_with::<Keeper>("email", 1, json!({}), |plan| {
            plan.start = Start::FromInputs;
            plan.state = Some(state);
        });
        host.connect("email", "orders");
        let goes_on = host.try_build("email", true);
        assert!(matches!(goes_on, Err(RunnerError::NoDataToKeep(_))));
        host.begins("email").await;
        host.push("2").await.expect("a push");
        quiet().await;
        host.no_event().await;
    }
    let seen = std::mem::take(&mut *SEEN.lock_recover());
    let shown: Vec<_> = seen
        .iter()
        .map(|(before, is_there, record)| {
            let order = record.changes()[0].id();
            (
                before.is_some(),
                *is_there,
                record.is_starting_data(),
                order,
            )
        })
        .collect();
    let of_one_process = [(false, false, true, "1"), (true, false, false, "2")];
    assert_eq!(shown, of_one_process.repeat(2));
    // The place that was kept has the number of a record of the second process, and is
    // before every place there.
    let place = |at: usize| seen[at].2.id().position();
    assert_eq!(place(1).number(), place(3).number());
    assert!(place(1) < place(3));
}
