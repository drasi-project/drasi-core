// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the watcher hears of the data: each moment once, with the increase of the number that
//! it is about, and never under the lock of the graph.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

use drasi_contracts::{contract::prelude::*, definition::TransformEntry, sync::MutexExt};
use drasi_graph_runner::{
    Command, Failure, Moment, Options, ReaderOf, Runner, Start, StepOutcome, Watcher,
};
use drasi_scripted_components::{
    Hook, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;
use tokio::time::sleep;

use crate::{
    fit::{typed, wrong, Typed},
    host::{id, order, orders, quiet, Host, BEGIN},
    index::{index_store, Counted, Store},
    store::{Fragile, WRITE},
};

const NAMES: [&str; 7] = [
    "orders",
    "big-orders",
    "email",
    "audit",
    "left",
    "right",
    "joined",
];

fn name(component: &ComponentId) -> &'static str {
    let mut names = NAMES.into_iter();
    names.find(|name| id(name) == *component).expect("a name")
}

/// Keeps every moment.
#[derive(Default)]
pub struct Seen(Mutex<Vec<Moment>>);

impl Watcher for Seen {
    fn sees(&self, moment: Moment) {
        self.0.lock_recover().push(moment);
    }
}

fn component(moment: &Moment) -> &ComponentId {
    match moment {
        Moment::Pushed { component, .. }
        | Moment::PushRefused { component, .. }
        | Moment::Sent { component, .. }
        | Moment::Taken { component, .. }
        | Moment::StepBegan { component, .. }
        | Moment::Processed { component, .. }
        | Moment::StepEnded { component, .. }
        | Moment::NoticeDue { component, .. }
        | Moment::Slow(ReaderOf { component, .. })
        | Moment::PlaceLost(ReaderOf { component, .. })
        | Moment::Resized { component, .. }
        | Moment::LoadBegan { component }
        | Moment::LoadWentOn { component, .. }
        | Moment::LoadEnded { component, .. }
        | Moment::BeganAgain { component } => component,
        // It is about the graph, and no memory graph has it.
        Moment::Stored { .. } => panic!("a moment of no component: {moment:?}"),
    }
}

/// A moment in short, without its component, its record and its times.
fn short(moment: &Moment) -> String {
    let mark = |is: bool, mark: &'static str| if is { mark } else { "" };
    match moment {
        Moment::Pushed {
            port,
            records,
            changes,
            ..
        } => format!("pushed {records} with {} at {port:?}", changes.all()),
        Moment::PushRefused { port, reason, .. } => format!("refused {reason:?} at {port:?}"),
        Moment::Sent { port, changes, .. } => format!("sent {} at {port}", changes.all()),
        Moment::Taken { port, notice, .. } => {
            format!("took {port}{}", mark(*notice, " notice"))
        }
        Moment::StepBegan {
            port,
            notice,
            late,
            changes,
            ..
        } => {
            let marks = [mark(*notice, " notice"), mark(*late, " late")].concat();
            format!("began {changes} of {port}{marks}")
        }
        Moment::Processed {
            port,
            notice,
            late,
            step,
            changes,
            ..
        } => {
            let marks = [
                mark(*notice, " notice"),
                mark(*late, " late"),
                mark(!*step, " without a step"),
            ];
            format!("processed {changes} of {port}{}", marks.concat())
        }
        Moment::StepEnded { port, outcome, .. } => format!("ended {port} {outcome:?}"),
        Moment::NoticeDue { port, .. } => format!("notice at {port}"),
        Moment::Slow(of) => format!("slow {}", input(of)),
        Moment::PlaceLost(of) => format!("lost {}", input(of)),
        Moment::Resized { port, size, .. } => format!("resized {port} to {size}"),
        Moment::LoadBegan { .. } => "load".to_owned(),
        Moment::LoadWentOn { port, changes, .. } => format!("loaded {changes} of {port}"),
        Moment::LoadEnded { outcome, .. } => format!("load {outcome:?}"),
        Moment::BeganAgain { .. } => "began again".to_owned(),
        Moment::Stored { not_stored, .. } => format!("stored, and {not_stored} are not"),
    }
}

fn input(of: &ReaderOf) -> String {
    format!("{} of {} {}", of.port, name(&of.sender), of.sender_port)
}

impl Seen {
    fn all(&self) -> Vec<Moment> {
        self.0.lock_recover().clone()
    }

    /// What was told of this component, and is not told by this again. Nothing else is
    /// forgotten.
    pub fn of(&self, name: &str) -> Vec<String> {
        let mut told = Vec::new();
        self.0.lock_recover().retain(|moment| {
            let is_a_write = matches!(moment, Moment::Stored { .. });
            let is_its = !is_a_write && *component(moment) == id(name);
            if is_its {
                told.push(short(moment));
            }
            !is_its
        });
        told
    }

    /// How many steps the store lacked after each of its writes.
    pub fn writes(&self) -> Vec<usize> {
        let writes = self.all().into_iter().filter_map(|moment| match moment {
            Moment::Stored { not_stored, .. } => Some(not_stored),
            _ => None,
        });
        writes.collect()
    }

    /// Those of this kind, by the first word.
    fn only(&self, name: &str, kind: &str) -> Vec<String> {
        let mut told = self.of(name);
        told.retain(|told| told.starts_with(kind));
        told
    }

    /// The outcome, the time and the commit of each step of the component.
    fn steps(&self, name: &str) -> Vec<(StepOutcome, Duration, Option<Duration>)> {
        let ended = self.all().into_iter().filter_map(|moment| match moment {
            Moment::StepEnded {
                component,
                outcome,
                took,
                commit,
                ..
            } if component == id(name) => Some((outcome, took, commit)),
            _ => None,
        });
        ended.collect()
    }
}

fn hears(watcher: Arc<dyn Watcher>) -> Host {
    Host::with(Options {
        graph_time: Some(BEGIN),
        watcher: Some(watcher),
        ..Options::default()
    })
}

fn watched() -> (Host, Arc<Seen>) {
    let seen = Arc::<Seen>::default();
    (hears(seen.clone()), seen)
}

/// `orders` and its reader `email`.
async fn one_reader(buffer: usize) -> (Host, Arc<Seen>) {
    let (mut host, seen) = watched();
    host.source("orders", buffer).await;
    host.reaction("email", "orders").await;
    (host, seen)
}

/// The three components of a line.
async fn line(host: &mut Host) {
    host.source("orders", 1000).await;
    host.model("big-orders", "orders", 1000).await;
    host.reaction("email", "big-orders").await;
}

// ---- A push

#[tokio::test(start_paused = true)]
async fn c6_a_push_tells_its_records_and_its_changes_by_kind() {
    let (host, seen) = one_reader(10).await;
    let changes = vec![
        order("1", 1),
        order("2", 1),
        Change::update(Node::new("Order", "1").set("total", 2)),
        Change::delete("2"),
    ];
    let pushed = host.script("orders").push("out", changes).await;
    pushed.expect("a push");
    // No changes send nothing, and the graph takes the push.
    let pushed = host.script("orders").push("out", Changes::new()).await;
    pushed.expect("a push");
    let told = seen.all();
    let [Moment::Pushed { changes, .. }, Moment::Sent { changes: sent, .. }, ..] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(changes, sent);
    let kinds = (changes.inserts, changes.updates, changes.deletes);
    assert_eq!(kinds, (2, 1, 1));
    assert_eq!(
        seen.of("orders"),
        [
            "pushed 1 with 4 at Some(\"out\")",
            "sent 4 at out",
            "pushed 0 with 0 at None"
        ]
    );
}

/// `orders` with the port of [`Typed`], and with this transform at it.
async fn typed_orders(transforms: Vec<TransformEntry>) -> (Host, Arc<Seen>) {
    let (mut host, seen) = watched();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| {
        let mut ports = Ports::default();
        typed(&mut ports);
        plan.ports = ports;
        plan.transforms.insert("out".to_owned(), transforms);
    });
    host.begins("orders").await;
    (host, seen)
}

#[tokio::test(start_paused = true)]
async fn f3_a_refused_push_is_told_with_its_reason() {
    let (mut host, seen) = one_reader(10).await;
    let source = host.script("orders");
    let out = source.outputs().await.expect("`run`");
    // The name that the author gave is no port, so it is not told.
    out.push("other", orders(["1"]))
        .await
        .expect_err("no such port");
    assert_eq!(seen.of("orders"), ["refused NoSuchPort at None"]);

    source.push_as_of("out", 5, orders(["1"])).await.expect("5");
    seen.of("orders");
    let refused = source.push_as_of("out", 4, orders(["2"])).await;
    refused.expect_err("4 is before 5");
    let expected = "refused WrongPosition at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);

    let state = out.state_to_write();
    let mut of_the_graph = state.map("\0ports.in.transforms[0]");
    of_the_graph.put("1", 1).await.expect("the push refuses it");
    let refused = out.push("out", orders(["2"])).and_state(state).await;
    refused.expect_err("a map of the graph");
    assert_eq!(seen.of("orders"), ["refused NotStorable at None"]);

    host.command("orders", Command::Stop);
    host.push("2").await.expect_err("the switch is off");
    let expected = "refused SwitchedOff at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);

    host.command("orders", Command::Start);
    quiet().await;
    host.stop("orders").await;
    out.push("out", orders(["2"])).await.expect_err("stopped");
    assert_eq!(seen.of("orders"), ["refused NotRunning at None"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn f3_a_push_that_the_store_does_not_take_is_told() {
    let store = Arc::new(Fragile::default());
    let (mut host, seen) = watched();
    let state = store.clone();
    host.add_with::<ScriptedSource>("orders", 10, json!({}), |plan| plan.state = Some(state));
    host.begins("orders").await;
    let out = host.script("orders").outputs().await.expect("`run`");
    store.panics_at(WRITE);
    let pushed = out.push("out", orders(["1"])).with_state("last", 1).await;
    pushed.expect_err("a panic of the store");
    let expected = "refused Store at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);
    assert!(matches!(host.failure("orders").await, Failure::State(_)));
}

#[tokio::test(start_paused = true)]
async fn c3_a_record_that_does_not_fit_the_schema_is_told_at_its_port() {
    let (host, seen) = typed_orders(Vec::new()).await;
    let pushed = host.script("orders").push("out", wrong("1")).await;
    pushed.expect_err("not a number");
    let expected = "refused Schema at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);

    // The same in a step, which then sends the right record.
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    host.add_with::<Typed>("big-orders", 10, json!({"corrects": true}), |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    let pushed = host.script("orders").push("out", wrong("1")).await;
    pushed.expect("`orders` promises nothing");
    quiet().await;
    assert_eq!(
        seen.of("big-orders"),
        [
            "took in",
            "began 1 of in",
            expected,
            "processed 1 of in",
            "sent 1 at out",
            "ended in Done"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn c3_a_record_that_a_transform_refuses_is_told_at_its_port() {
    let decoder = json!({ "kind": "decoder", "config": {
        "encodingType": "base64", "targetProperty": "total", "onError": "fail" } });
    let entry = serde_json::from_value(decoder).expect("a transform");
    let (host, seen) = typed_orders(vec![entry]).await;
    let change = Change::insert(Node::new("Order", "1").set("total", "%%"));
    let pushed = host.script("orders").push("out", change).await;
    pushed.expect_err("no base64");
    let expected = "refused Transform at Some(\"out\")";
    assert_eq!(seen.of("orders"), [expected]);
}

// ---- A step

#[tokio::test(start_paused = true)]
async fn c6_a_step_tells_its_record_its_changes_and_its_times() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let store = Arc::new(Store::default());
    host.add_with::<Counted>("big-orders", 10, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(index_store(&store));
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    let gate = host.script("email").hold_step();
    store.commit.set();
    let pushed = host.script("orders").push("out", orders(["1", "2"])).await;
    pushed.expect("a push");
    store.commit.entered().await;
    sleep(Duration::from_millis(30)).await;
    store.commit.release();
    gate.entered().await.expect("a step");
    sleep(Duration::from_millis(20)).await;
    gate.release();
    quiet().await;

    let ms = Duration::from_millis;
    let done = StepOutcome::Done;
    assert_eq!(seen.steps("big-orders"), [(done, ms(30), Some(ms(30)))]);
    assert_eq!(seen.steps("email"), [(done, ms(20), None)]);
    // The record that `email` got, and no other.
    let its = host.script("email").records()[0].id().clone();
    let records = seen.all().into_iter().filter_map(|moment| match moment {
        Moment::StepBegan {
            component, record, ..
        }
        | Moment::StepEnded {
            component, record, ..
        } if component == id("email") => Some(record),
        _ => None,
    });
    assert_eq!(records.collect::<Vec<_>>(), [its.clone(), its]);
    let expected = [
        "took in",
        "began 2 of in",
        "processed 2 of in",
        "sent 2 at out",
        "ended in Done",
    ];
    assert_eq!(seen.of("big-orders"), expected);
    let [.., processed, _, ended] = expected;
    let expected = ["took in", "began 2 of in", processed, ended];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn c6_a_failed_step_and_its_retry_are_two_steps_and_one_record() {
    let (mut host, seen) = one_reader(10).await;
    let email = host.script("email");
    email.fail_next(Hook::Step, Error::retryable("no answer"));
    host.push("1").await.expect("a push");
    assert!(matches!(host.failure("email").await, Failure::Step { .. }));
    assert_eq!(
        seen.of("email"),
        ["took in", "began 1 of in", "ended in Failed"]
    );
    host.stops_now("email", StopMode::Abort).await;
    host.start("email").await;
    quiet().await;
    assert_eq!(
        seen.of("email"),
        [
            "took in",
            "began 1 of in",
            "processed 1 of in",
            "ended in Done"
        ]
    );
}

/// A stop drops the step. Each beginning has one end all the same.
#[tokio::test(start_paused = true)]
async fn a11_a_step_that_is_dropped_is_told_as_undone() {
    let (mut host, seen) = one_reader(10).await;
    let gate = host.script("email").hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("a step");
    host.fail("email").await;
    let steps: Vec<_> = seen.steps("email").iter().map(|step| step.0).collect();
    assert_eq!(steps, [StepOutcome::Undone]);
    assert!(seen.only("email", "processed").is_empty());
}

/// The commit was good, but the reader had lost its place meanwhile.
#[tokio::test(start_paused = true)]
async fn s3_a_step_that_is_committed_too_late_is_told_as_undone() {
    let (mut host, seen) = watched();
    host.source("orders", 1).await;
    let store = Arc::new(Store::default());
    host.add_with::<Counted>("big-orders", 10, json!({}), |plan| {
        plan.start = Start::Empty;
        plan.index = Some(index_store(&store));
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    store.commit.set();
    host.push("1").await.expect("a push");
    store.commit.entered().await;
    host.push("2").await.expect("a push");
    store.commit.release();
    quiet().await;
    assert_eq!(
        seen.of("big-orders"),
        [
            "slow in of orders out",
            "took in",
            "began 1 of in",
            "lost in of orders out",
            "ended in Undone"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn c5_a_late_record_is_told_once() {
    let (mut host, seen) = watched();
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    host.add_with::<ScriptedReaction>("joined", 1, json!({"inputs": ["l", "r"]}), |plan| {
        plan.start = Start::Empty;
    });
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    host.push_at("right", "20", 20).await;
    quiet().await;
    // It is tried twice, and it is one late record.
    host.script("joined")
        .fail_next(Hook::Step, Error::retryable("no answer"));
    host.push_at("left", "10", 10).await;
    host.failure("joined").await;
    host.stops_now("joined", StopMode::Abort).await;
    host.start("joined").await;
    assert_eq!(host.flow_of("joined").late, 1);
    let told = seen.of("joined");
    let processed = told.iter().filter(|told| told.starts_with("processed"));
    let processed: Vec<_> = processed.collect();
    assert_eq!(processed, ["processed 1 of r", "processed 1 of l late"]);
    let began = told.iter().filter(|told| *told == "began 1 of l late");
    assert_eq!(began.count(), 2);
}

#[tokio::test(start_paused = true)]
async fn c10_a_notice_is_told_under_its_own_name() {
    let (mut host, seen) = watched();
    host.source("orders", 100).await;
    host.add_with::<ScriptedModel>("big-orders", 100, json!({"notices": ["due"]}), |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    let model = host.script("big-orders");
    model.push_when(Record::is_notice);
    model.notify("due", "look", Duration::from_secs(60));
    host.push("1").await.expect("a push");
    quiet().await;
    seen.of("big-orders");
    sleep(Duration::from_secs(61)).await;
    assert_eq!(
        seen.of("big-orders"),
        [
            "notice at due",
            "took due notice",
            "began 1 of due notice",
            "processed 1 of due notice",
            "sent 1 at out",
            "ended due Done"
        ]
    );
    // The component begins again with the sender of its notices, and that is one beginning.
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    quiet().await;
    assert_eq!(seen.of("big-orders"), ["began again"]);
}

// ---- The readers and the buffers

#[tokio::test(start_paused = true)]
async fn s4_a_slow_reader_is_told_once_until_it_catches_up() {
    let (host, seen) = one_reader(3).await;
    for round in 0..2 {
        let gate = host.script("email").hold_step();
        for order in 0..3 {
            let order = format!("{round}-{order}");
            host.push(&order).await.expect("a push");
            quiet().await;
        }
        gate.entered().await.expect("the step has begun");
        assert_eq!(seen.only("email", "slow"), ["slow in of orders out"]);
        gate.release();
        quiet().await;
        assert!(seen.only("email", "slow").is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn s3_a_lost_place_is_told_once() {
    let (mut host, seen) = one_reader(2).await;
    for round in 0..2 {
        let _gate = host.script("email").hold_step();
        for order in 0..6 {
            let order = format!("{round}-{order}");
            host.push(&order).await.expect("a push");
            quiet().await;
        }
        assert!(matches!(
            host.failure("email").await,
            Failure::LostItsPlace(_)
        ));
        host.fail("email").await;
        // The next round is another loss.
        host.start("email").await;
        let told = seen.only("email", "lost");
        assert_eq!(told, ["lost in of orders out"], "{round}");
    }
}

#[tokio::test(start_paused = true)]
async fn g9_a_place_lost_while_stopped_is_told_once() {
    let (mut host, seen) = one_reader(2).await;
    host.stop("email").await;
    for order in ["1", "2", "3", "4"] {
        host.push(order).await.expect("a push");
    }
    assert_eq!(seen.only("email", "lost"), ["lost in of orders out"]);
    host.start("email").await;
    assert!(matches!(
        host.failure("email").await,
        Failure::LostItsPlace(_)
    ));
    host.fail("email").await;
    host.start("email").await;
    host.push("5").await.expect("a push");
    assert!(seen.only("email", "lost").is_empty());
}

/// The starting data needs a record from before the place of the reader.
#[tokio::test(start_paused = true)]
async fn s3_a_place_that_a_load_loses_is_told_once() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let source = host.script("orders");
    for position in 1..=3 {
        let pushed = source.push_as_of("out", position, orders(["1"])).await;
        pushed.expect("a push");
    }
    source.present_state_as_of(2, orders(["1"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    host.failure("email").await;
    host.stops_now("email", StopMode::Abort).await;
    let pushed = source.push_as_of("out", 4, orders(["4"])).await;
    pushed.expect("a push");
    let expected = ["load", "lost in of orders out", "load Failed"];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn s8_a_resize_is_told_with_its_size() {
    let (mut host, seen) = one_reader(4).await;
    let _gate = host.script("email").hold_step();
    host.pushes(["1", "2", "3"]).await;
    let port = host.script("orders").outputs().await.expect("`run`");
    let port = port.port("out").expect("a port");
    seen.of("orders");
    for size in [8, 8, 1] {
        port.resize(size).await.expect("a size");
    }
    assert_eq!(seen.of("orders"), ["resized out to 8", "resized out to 1"]);
    // The smaller buffer has no room for the record that `email` is at.
    assert_eq!(seen.only("email", "lost"), ["lost in of orders out"]);
    host.failure("email").await;
}

// ---- The beginnings

#[tokio::test(start_paused = true)]
async fn b2_a_load_tells_its_changes() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let many: Changes = (0..150).map(|n| order(&n.to_string(), 1)).collect();
    host.script("orders").present_state(many);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    // Nothing of a load is a step.
    let expected = ["load", "loaded 100 of in", "loaded 50 of in", "load Done"];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn b3_a_load_that_fails_or_is_given_up_has_one_end() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    host.add::<ScriptedBootstrapProvider>("left", 1);
    host.begins("left").await;
    let provider = host.script("left");
    provider.provide(orders(["1"]));
    provider.fail_next(Hook::Provide, Error::retryable("no answer"));
    let start = Start::FromProvider(id("left"));
    host.starts::<ScriptedReaction>("email", "orders", start)
        .await;
    host.failure("email").await;
    host.stops_now("email", StopMode::Abort).await;
    assert_eq!(seen.of("email"), ["load", "load Failed"]);

    // A stop in the middle, and then the whole load.
    let gate = provider.hold(Hook::Provide);
    host.start_now("email").await;
    gate.entered().await.expect("it is asked");
    sleep(Duration::from_millis(40)).await;
    host.stop("email").await;
    let took = seen.all().into_iter().find_map(|moment| match moment {
        Moment::LoadEnded { took, .. } => Some(took),
        _ => None,
    });
    assert_eq!(took, Some(Duration::from_millis(40)));
    assert_eq!(seen.of("email"), ["load", "load GivenUp"]);
    gate.release();
    host.start("email").await;
    let expected = ["load", "loaded 1 of in", "load Done"];
    assert_eq!(seen.of("email"), expected);
}

#[tokio::test(start_paused = true)]
async fn b4_a_record_that_passes_without_a_step_is_marked() {
    let (mut host, seen) = watched();
    host.source("orders", 10).await;
    let source = host.script("orders");
    source.present_state_as_of(2, orders(["1", "2"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    seen.of("email");
    for position in 2..=3 {
        let pushed = source.push_as_of("out", position, orders(["n"])).await;
        pushed.expect("a push");
    }
    quiet().await;
    assert_eq!(
        seen.of("email"),
        [
            "took in",
            "processed 1 of in without a step",
            "took in",
            "began 1 of in",
            "processed 1 of in",
            "ended in Done"
        ]
    );
}

/// What the watcher was told of each number, summed.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
struct Sums {
    sent: u64,
    processed: u64,
    late: u64,
}

fn sums(told: &[Moment]) -> BTreeMap<&'static str, Sums> {
    let mut sums = BTreeMap::<_, Sums>::new();
    for moment in told {
        let sum = sums.entry(name(component(moment))).or_default();
        match moment {
            Moment::Sent { .. } => sum.sent += 1,
            Moment::Processed { notice, late, .. } => {
                sum.processed += u64::from(!notice);
                sum.late += u64::from(*late);
            }
            _ => {}
        }
    }
    sums
}

/// The same numbers, as the runner has them.
fn numbers(host: &Host, name: &str) -> Sums {
    let ports = host.runner.ports_of(&id(name)).expect("a component");
    Sums {
        sent: ports.outputs.iter().map(|port| port.sent).sum(),
        processed: ports.inputs.iter().filter_map(|port| port.position).sum(),
        late: host.flow_of(name).late,
    }
}

#[tokio::test(start_paused = true)]
async fn b7_the_increase_goes_on_when_the_numbers_begin_again() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    let told = seen.all();
    let again = told
        .iter()
        .filter(|moment| matches!(moment, Moment::BeganAgain { .. }));
    let again: Vec<_> = again.map(|moment| name(component(moment))).collect();
    assert_eq!(again, ["big-orders", "email"]);
    host.pushes(["4", "5"]).await;
    quiet().await;
    let sums = sums(&seen.all());
    for name in ["orders", "big-orders"] {
        assert_eq!((numbers(&host, name).sent, sums[name].sent), (2, 5));
    }
    for name in ["big-orders", "email"] {
        let processed = (numbers(&host, name).processed, sums[name].processed);
        assert_eq!(processed, (2, 5));
    }
}

#[tokio::test(start_paused = true)]
async fn the_increases_add_up_to_the_numbers_of_the_runner() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    let model = host.script("big-orders");
    model.push_when(|record| record.changes()[0].number("total") >= Some(50.0));
    for n in 0..100_u64 {
        // Every tenth order is older than the one before it.
        let time = if n % 10 == 9 { n - 5 } else { n };
        let change = order(&n.to_string(), n as i64).at(SourceTime::from_millis(time));
        let pushed = host.script("orders").push("out", change).await;
        pushed.expect("a push");
    }
    quiet().await;
    let sums = sums(&seen.all());
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(numbers(&host, name), sums[name], "{name}");
    }
    let all = Sums {
        sent: 50,
        processed: 100,
        late: 10,
    };
    assert_eq!(sums["big-orders"], all);
}

// ---- The watcher is code of the host

/// Asks the runner for everything at each moment.
#[derive(Default)]
struct Asks {
    runner: OnceLock<Weak<Runner>>,
    answers: Mutex<Vec<(u64, usize)>>,
}

impl Watcher for Asks {
    fn sees(&self, moment: Moment) {
        let Some(runner) = self.runner.get().and_then(Weak::upgrade) else {
            return;
        };
        let component = component(&moment);
        let flow = runner.flow_of(component).expect("its flow");
        let ports = runner.ports_of(component).expect("its ports");
        for port in &ports.outputs {
            runner.readers(component, &port.name).expect("its readers");
        }
        self.answers
            .lock_recover()
            .push((flow.late, ports.outputs.len()));
    }
}

#[tokio::test(start_paused = true)]
async fn a_watcher_that_asks_the_runner_does_not_hang() {
    let asks = Arc::<Asks>::default();
    let mut host = hears(asks.clone());
    let runner = Arc::clone(&host.runner);
    asks.runner.set(Arc::downgrade(&runner)).expect("once");
    line(&mut host).await;
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    // Two for a push, five for a step of `big-orders`, four for one of `email`, and nothing
    // is lost while the watcher asks.
    assert_eq!(asks.answers.lock_recover().len(), 3 * (2 + 5 + 4));
}

/// Panics at every moment, and counts them.
#[derive(Default)]
struct Panics(Mutex<usize>);

impl Watcher for Panics {
    fn sees(&self, _: Moment) {
        *self.0.lock_recover() += 1;
        panic!("a panic of the watcher");
    }
}

#[tokio::test(start_paused = true)]
async fn a_watcher_that_panics_does_not_stop_the_graph() {
    let panics = Arc::<Panics>::default();
    let mut host = hears(panics.clone());
    line(&mut host).await;
    host.pushes(["1", "2", "3"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    assert_eq!(*panics.0.lock_recover(), 3 * (2 + 5 + 4));
    host.no_event().await;

    // It hears of the end of the step while the panic of the step unwinds, and panics there.
    host.script("email").panic_next(Hook::Step);
    host.push("4").await.expect("a push");
    let failure = host.failure("email").await;
    assert!(matches!(failure, Failure::Panicked(_)), "{failure}");
    host.push("5").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders").len(), 5);
}

/// A step that panics has failed.
#[tokio::test(start_paused = true)]
async fn s5_a_step_that_panics_is_told_as_failed() {
    let (mut host, seen) = one_reader(10).await;
    host.script("email").panic_next(Hook::Step);
    host.push("1").await.expect("a push");
    host.failure("email").await;
    let expected = ["took in", "began 1 of in", "ended in Failed"];
    assert_eq!(seen.of("email"), expected);
}

/// On several threads, with a watcher that all of them call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_moments_of_one_component_come_in_their_order() {
    let (mut host, seen) = watched();
    line(&mut host).await;
    for n in 0..500 {
        host.push(&n.to_string()).await.expect("a push");
    }
    let email = host.script("email");
    email.wait_records(500).await.expect("every record");
    host.runner.idle().await.expect("no work");
    // After this nothing more is told: the last step can end after its record was seen.
    host.runner.close().await;
    let one = |told: &[&str]| -> Vec<String> {
        let all = std::iter::repeat_n(told, 500).flatten();
        all.map(|told| (*told).to_owned()).collect()
    };
    let took = ["took in", "began 1 of in", "processed 1 of in"];
    let [took, began, processed] = took;
    let (sent, ended) = ("sent 1 at out", "ended in Done");
    let model = one(&[took, began, processed, sent, ended]);
    assert_eq!(seen.of("big-orders"), model);
    assert_eq!(seen.of("email"), one(&[took, began, processed, ended]));
    let source = one(&["pushed 1 with 1 at Some(\"out\")", sent]);
    assert_eq!(seen.of("orders"), source);
}
