// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The three ways to start (B1 to B7), with starting data that takes time,
//! fails, or stands somewhere in the log of an outside system.

use std::sync::{
    atomic::{AtomicBool, Ordering::SeqCst},
    Arc,
};

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{
    Doing, EndedBy, Failure, LostInput, Options, RunnerError, Start, StartedBy,
};
use drasi_scripted_components::{
    Call, Hook, Keep, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
    With,
};
use futures_util::{stream::unfold, StreamExt};
use serde_json::json;
use tokio::sync::watch;

use crate::{
    host::{id, order, orders, quiet, Host, BEGIN},
    observed::replays,
    watch::Seen,
};

/// The orders with these numbers as ids.
fn numbered(ids: std::ops::Range<u64>) -> Changes {
    ids.map(|id| order(&id.to_string(), 100)).collect()
}

/// For each record that the component processed: if it was starting data, and
/// the ids of its orders.
fn seen(host: &Host, name: &str) -> Vec<(bool, Vec<String>)> {
    let records = host.script(name).records();
    let ids = |record: &Record| {
        let changes = record.changes().iter();
        changes.map(|change| change.id().to_owned()).collect()
    };
    let seen = records.iter();
    seen.map(|record| (record.is_starting_data(), ids(record)))
        .collect()
}

fn starting(ids: &[&str]) -> (bool, Vec<String>) {
    (true, ids.iter().map(ToString::to_string).collect())
}

fn live(id: &str) -> (bool, Vec<String>) {
    (false, vec![id.to_owned()])
}

/// `orders` keeps the last state of each order and has sent "1" and "2".
async fn with_two_orders(buffer: usize) -> Host {
    let mut host = Host::new();
    host.script("orders").keep(Keep::Last);
    host.source("orders", buffer).await;
    host.pushes(["1", "2"]).await;
    host
}

fn is_starting_data(failure: &Failure, port: &str, from: &str, why: &str) -> bool {
    matches!(failure, Failure::StartingData { port: p, from: f, error }
        if p == port && f == from && error.to_string().contains(why))
}

fn lost(failure: &Failure) -> bool {
    let input = LostInput {
        port: "in".to_owned(),
        sender: "orders".to_owned(),
    };
    matches!(failure, Failure::LostItsPlace(inputs) if *inputs == [input])
}

// ---- B1

#[tokio::test(start_paused = true)]
async fn b1_a_reader_that_starts_empty_asks_for_no_state() {
    let mut host = with_two_orders(10).await;
    host.starts::<ScriptedReaction>("email", "orders", Start::Empty)
        .await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(seen(&host, "email"), [live("3")]);
    assert_eq!(host.script("orders").count(Hook::PresentState), 0);
}

// ---- G10: a place needs the object of each sender

/// `audit` reads `orders`, which is built last, and `returns`, which runs all the time.
#[tokio::test(start_paused = true)]
async fn g10_a_reader_that_starts_empty_takes_its_place_when_its_last_sender_is_built() {
    let mut host = Host::new();
    host.source("returns", 10).await;
    host.add::<ScriptedSource>("orders", 10);
    let settings = json!({"inputs": ["o", "r"], "notices": ["due"]});
    host.add_with::<ScriptedReaction>("audit", 1, settings, |plan| plan.start = Start::Empty);
    host.connect_to("audit", "o", "orders");
    host.connect_to("audit", "r", "returns");
    // The sender of its notices has no object either, and nobody knows it (C10).
    let waits_for = |host: &Host| host.flow_of("audit").senders_without_an_object;
    assert_eq!(waits_for(&host), [id("orders")]);
    host.begins("audit").await;
    host.reaction("email", "returns").await;

    host.push_at("returns", "r1", 1).await;
    quiet().await;
    assert_eq!(host.received("email"), ["r1"]);
    assert_eq!(host.flow_of("audit").doing, Doing::Starts);
    assert_eq!(waits_for(&host), [id("orders")]);
    assert_eq!(host.times_ready("audit").await, 0);
    let readers = host.runner.readers(&id("returns"), "out").expect("a port");
    let audit = readers.iter().find(|reader| reader.name == "audit");
    assert_eq!(audit.map(|it| it.activity), Some(Activity::Loading));

    // The place comes with the object, and before `orders` runs.
    host.build("orders", false);
    assert_eq!(host.flow_of("audit").doing, Doing::Processes);
    assert_eq!(waits_for(&host), []);
    host.start("orders").await;
    host.push_at("orders", "o1", 2).await;
    quiet().await;
    host.push_at("returns", "r2", 3).await;
    quiet().await;
    // B1: nothing from before its place, and everything after it.
    assert_eq!(host.received("audit"), ["o1", "r2"]);
    assert_eq!(host.script("audit").count(Hook::Run), 1);
    assert_eq!(host.times_ready("audit").await, 1);

    // G6: a later object that lost the data still restarts the readers.
    host.stop("orders").await;
    host.begins("orders").await;
    assert_eq!(host.times_ready("audit").await, 2);
    assert_eq!(waits_for(&host), []);
    let names = ["returns", "orders", "audit"];
    let kinds = replays(&mut host, &names);
    assert!(kinds.contains("Restart"), "{kinds:?}");
    host.no_event().await;
}

/// How the wait of a loaded reader ends before the object of its sender comes.
#[derive(Clone, Copy, Debug)]
enum Cut {
    Nothing,
    Stop,
    Failure,
    NewObject,
}

#[tokio::test(start_paused = true)]
async fn g10_b3_a_loaded_reader_waits_and_is_not_loaded_again() {
    for cut in [Cut::Nothing, Cut::Stop, Cut::Failure, Cut::NewObject] {
        let told = Arc::new(Seen::default());
        let mut host = Host::with(Options {
            graph_time: Some(BEGIN),
            watcher: Some(told.clone()),
            ..Options::default()
        });
        host.add::<ScriptedSource>("orders", 10);
        host.add::<ScriptedBootstrapProvider>("history", 1);
        host.script("history").provide(orders(["h1", "h2"]));
        host.begins("history").await;
        let history = Start::FromProvider(id("history"));
        host.starts::<ScriptedReaction>("email", "orders", history)
            .await;
        let one_load = ["load", "loaded 2 of in", "load Done"];
        let waits = |host: &Host, loads: usize| {
            assert_eq!(seen(host, "email"), vec![starting(&["h1", "h2"]); loads]);
            let email = host.flow_of("email");
            assert_eq!(email.doing, Doing::Loads, "{cut:?}");
            assert_eq!(email.senders_without_an_object, [id("orders")]);
            assert_eq!(host.script("history").count(Hook::Provide), loads);
        };
        waits(&host, 1);
        // The load is done, and the reader is not ready.
        assert_eq!(told.of("email"), one_load);
        assert_eq!(host.times_ready("email").await, 0);

        let loads = match cut {
            Cut::Nothing => 1,
            Cut::Stop | Cut::Failure | Cut::NewObject => {
                match cut {
                    Cut::Failure => host.fail("email").await,
                    _ => host.stop("email").await,
                }
                // It gave up the load that it had, so the object ends no wait.
                assert_eq!(host.flow_of("email").doing, Doing::Stopped);
                assert_eq!(told.of("email"), Vec::<String>::new());
                if matches!(cut, Cut::NewObject) {
                    host.build("email", false);
                }
                host.start("email").await;
                waits(&host, 2);
                assert_eq!(told.of("email"), one_load);
                2
            }
        };
        // The provider has done its part, and may go.
        host.stop("history").await;

        host.build("orders", false);
        assert_eq!(host.flow_of("email").doing, Doing::Processes);
        assert_eq!(host.flow_of("email").senders_without_an_object, []);
        host.start("orders").await;
        host.push("1").await.expect("a push");
        quiet().await;
        let mut expected = vec![starting(&["h1", "h2"]); loads];
        expected.push(live("1"));
        assert_eq!(seen(&host, "email"), expected, "{cut:?}");
        assert_eq!(host.script("history").count(Hook::Provide), loads);
        assert_eq!(host.times_ready("email").await, 1);
        let again = told.of("email");
        assert!(!again.iter().any(|it| it.contains("load")), "{again:?}");
        replays(&mut host, &["orders", "history", "email"]);
        host.no_event().await;
    }
}

// ---- B2: from the inputs

#[tokio::test(start_paused = true)]
async fn b2_a_reader_starts_with_the_present_state_of_its_sender() {
    let mut host = with_two_orders(10).await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["1", "2"]), live("3")]);
    let records = host.script("email").records();
    assert!(records.iter().all(|record| record.port() == "in"));
    // The time of these changes is not known.
    assert_eq!(records[0].source_time(), SourceTime::default());
    let asked = host.script("orders").calls();
    let asked: Vec<_> = asked
        .into_iter()
        .filter(|call| call.hook == Hook::PresentState)
        .map(|call| call.with)
        .collect();
    assert_eq!(asked, [With::Port("out".to_owned())]);
    host.no_event().await;
}

/// The state is the one of the moment in which the reader got its place, though
/// the sender answers later and has sent more by then.
#[tokio::test(start_paused = true)]
async fn b4_the_state_and_the_place_in_the_buffer_are_of_one_moment() {
    let mut host = with_two_orders(10).await;
    let gate = host.script("orders").hold(Hook::PresentState);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the state is asked for");
    host.pushes(["3", "2"]).await;
    gate.release();
    quiet().await;
    let expected = [starting(&["1", "2"]), live("3"), live("2")];
    assert_eq!(seen(&host, "email"), expected);
}

/// Real threads: each start gets every order once, in the state or after it. The
/// orders go on until five starts had both.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn b4_a_reader_that_starts_while_data_flows_misses_nothing_and_gets_nothing_twice() {
    let mut host = Host::new();
    host.script("orders").keep(Keep::Last);
    host.source("orders", 100_000).await;
    host.push("00000").await.expect("a push");
    let ends = Arc::new(AtomicBool::new(false));
    let (source, end) = (host.script("orders"), ends.clone());
    let pushes = tokio::spawn(async move {
        let mut pushed = 1_u64;
        while !end.load(SeqCst) {
            // The ids are in the order of the state too.
            for _ in 0..20 {
                let order = order(&format!("{pushed:05}"), 1);
                source.push("out", order).await.expect("a push");
                pushed += 1;
            }
            sleep(Duration::from_millis(1)).await;
        }
    });
    host.add_with::<ScriptedReaction>("email", 1, json!({}), |_| {});
    host.connect("email", "orders");
    for _ in 0..5 {
        let before = host.script("email").records().len();
        host.build("email", false);
        host.start_now("email").await;
        let is_live = |call: &Call| {
            let record = call.record().filter(|_| call.component == "email");
            record.is_some_and(|record| !record.is_starting_data())
        };
        let live = host.scripts.wait_for("a live record", |calls| {
            calls.iter().filter(|call| is_live(call)).count() > 0
                && calls
                    .iter()
                    .rev()
                    .find(|call| call.component == "email")
                    .is_some_and(is_live)
        });
        live.await.expect("a live record of this start");
        host.stop("email").await;
        let records = host.script("email").records().split_off(before);
        assert!(records[0].is_starting_data());
        assert!(records.iter().any(|record| !record.is_starting_data()));
        let ids = records.iter().flat_map(Record::changes).map(Change::id);
        let ids: Vec<usize> = ids.map(|id| id.parse().expect("a number")).collect();
        assert!(ids.iter().copied().eq(0..ids.len()), "{ids:?}");
    }
    ends.store(true, SeqCst);
    pushes.await.expect("every push");
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b2_b5_all_the_starting_data_is_loaded_before_the_first_live_record() {
    let mut host = with_two_orders(10).await;
    let gate = host.script("orders").hold(Hook::DataEnd);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the data is read");
    // The sender does not wait.
    host.pushes(["3", "4"]).await;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(seen(&host, "email"), [starting(&["1", "2"])]);
    assert_eq!(host.flow_of("email").doing, Doing::Loads);
    let port = host.script("orders").port("out").await.expect("a port");
    let reader = &port.readers()[0];
    assert_eq!((reader.behind, reader.activity), (2, Activity::Loading));
    gate.release();
    quiet().await;
    let expected = [starting(&["1", "2"]), live("3"), live("4")];
    assert_eq!(seen(&host, "email"), expected);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b2_a_reader_of_two_senders_loads_the_state_of_both() {
    let mut host = Host::new();
    for (sender, id) in [("left", "l1"), ("right", "r1")] {
        host.script(sender).keep(Keep::Last);
        host.source(sender, 10).await;
        host.push_at(sender, id, 5).await;
    }
    host.add_with::<ScriptedModel>("joined", 10, json!({"inputs": ["l", "r"]}), |_| {});
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    let gate = host.script("right").hold(Hook::PresentState);
    host.begins("joined").await;
    host.push_at("left", "l2", 6).await;
    quiet().await;
    assert!(!host.received("joined").contains(&"l2".to_owned()));
    gate.release();
    quiet().await;
    let expected = [starting(&["l1"]), starting(&["r1"]), live("l2")];
    assert_eq!(seen(&host, "joined"), expected);
    let records = host.script("joined").records();
    let ports: Vec<_> = records.iter().map(Record::port).collect();
    assert_eq!(ports, ["l", "r", "l"]);
    // Every record has an id of its own.
    let ids: std::collections::HashSet<_> = records.iter().map(Record::id).collect();
    assert_eq!(ids.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn b2_starting_data_has_the_time_of_its_change_or_zero_and_comes_in_parts() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let time = SourceTime::from_millis(5);
    let mut state = numbered(0..250);
    state.push(order("a", 1).at(time));
    state.push(order("b", 1).at(time));
    state.push(order("c", 1));
    host.script("orders").present_state(state);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let records = host.script("email").records();
    let sizes: Vec<_> = records.iter().map(|r| r.changes().len()).collect();
    let times = records.iter().map(|r| r.source_time().as_millis());
    assert_eq!(sizes, [100, 100, 50, 2, 1]);
    assert_eq!(times.collect::<Vec<_>>(), [0, 0, 0, 5, 0]);
    // Each change says its time, and none is without one.
    let changes = records.iter().flat_map(Record::changes);
    let times: Vec<_> = changes.map(|change| change.time()).collect();
    assert_eq!(
        times[249..],
        [0, 5, 5, 0].map(|n| Some(SourceTime::from_millis(n)))
    );
    // C5: nothing that is older than the starting data is late for it.
    host.push_at("orders", "d", 1).await;
    quiet().await;
    assert!(!host.script("email").records()[5].is_late());
}

#[tokio::test(start_paused = true)]
async fn b2_a_port_that_gives_no_state_is_not_asked_for_it() {
    let mut host = Host::new();
    let settings = json!({"withoutPresentState": ["out"]});
    host.script("orders").keep(Keep::Last);
    host.add_with::<ScriptedSource>("orders", 10, settings, |_| {});
    host.begins("orders").await;
    host.push("1").await.expect("a push");
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(seen(&host, "email"), [live("2")]);
    assert_eq!(host.script("orders").count(Hook::PresentState), 0);
}

/// `email` starts when `big-orders` has its own starting data, and gets the
/// result as the state of `big-orders`: the load itself sends nothing.
#[tokio::test(start_paused = true)]
async fn b2_a7_a_reader_waits_until_its_sender_has_its_starting_data() {
    let mut host = with_two_orders(10).await;
    host.script("big-orders").keep(Keep::Last);
    let gate = host.script("orders").hold(Hook::DataEnd);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("audit", "big-orders", Start::Empty)
        .await;
    assert_eq!(host.flow_of("email").doing, Doing::Starts);
    host.push("3").await.expect("a push");
    gate.release();
    quiet().await;
    let email = seen(&host, "email");
    let all: Vec<_> = email.iter().flat_map(|(_, ids)| ids.clone()).collect();
    assert_eq!(all, ["1", "2", "3"]);
    assert_eq!(email[0], starting(&["1", "2"]));
    // `audit` starts empty, so it has only what `big-orders` sent after its load.
    assert_eq!(seen(&host, "audit"), [live("3")]);
    host.no_event().await;
}

/// B1, B2: the controller hears when a component has its starting data, once for each time
/// that it begins. A load that is given up tells nothing.
#[tokio::test(start_paused = true)]
async fn b2_it_is_told_when_a_component_has_its_starting_data() {
    let mut host = with_two_orders(10).await;
    // `orders` has no input, so it has nothing to wait for.
    assert_eq!(host.times_ready("orders").await, 0);
    let first = host.script("orders").hold(Hook::DataEnd);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    first.entered().await.expect("the data is read");
    assert_eq!(host.times_ready("email").await, 0);
    // The load ends with the work of its sender, and begins again when that is back.
    host.stop("orders").await;
    assert_eq!(host.flow_of("email").doing, Doing::Starts);
    let second = host.script("orders").hold(Hook::DataEnd);
    host.start("orders").await;
    second.entered().await.expect("the data is read again");
    assert_eq!(host.times_ready("email").await, 0);
    second.release();
    assert_eq!(host.times_ready("email").await, 1);
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    // It goes on with its data (C6), so nothing is loaded.
    host.stop("email").await;
    host.start("email").await;
    assert_eq!(host.times_ready("email").await, 1);
    host.no_event().await;
}

/// The sender of the notices of a component is nobody that a controller knows.
#[tokio::test(start_paused = true)]
async fn b1_a_component_with_notices_is_told_once() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let notices = json!({"notices": ["due"]});
    host.add_with::<ScriptedModel>("late-orders", 10, notices, |plan| plan.start = Start::Empty);
    host.connect("late-orders", "orders");
    host.begins("late-orders").await;
    assert_eq!(host.times_ready("late-orders").await, 1);
}

/// A sender that waits for its own sender can give its state all the same.
#[tokio::test(start_paused = true)]
async fn b2_a7_a_sender_that_waits_gives_its_state() {
    let mut host = with_two_orders(10).await;
    host.script("big-orders").keep(Keep::Last);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.stop("orders").await;
    assert_eq!(host.flow_of("big-orders").doing, Doing::Waits);
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    assert_eq!(seen(&host, "email"), [starting(&["1", "2"])]);
    assert_eq!(host.flow_of("email").doing, Doing::Waits);
}

#[tokio::test(start_paused = true)]
async fn b2_a8_a_reader_gives_up_its_load_when_the_sender_stops_and_begins_it_again() {
    let mut host = with_two_orders(10).await;
    let email = host.script("email");
    let gate = host.script("orders").hold(Hook::DataEnd);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the data is read");
    host.stop("orders").await;
    gate.release();
    quiet().await;
    assert_eq!(host.flow_of("email").doing, Doing::Starts);
    host.start("orders").await;
    host.push("3").await.expect("a push");
    quiet().await;
    let expected = [starting(&["1", "2"]), starting(&["1", "2"]), live("3")];
    assert_eq!(seen(&host, "email"), expected);
    // `email` was Running all the time.
    assert_eq!(email.count(Hook::Run), 1);

    // The same when the sender had not answered yet.
    host.stop("email").await;
    host.build("email", false);
    let gate = host.script("orders").hold(Hook::PresentState);
    host.start("email").await;
    gate.entered().await.expect("the state is asked for");
    host.fail("orders").await;
    host.start("orders").await;
    quiet().await;
    assert_eq!(seen(&host, "email")[3..], [starting(&["1", "2", "3"])]);
    host.no_event().await;
}

/// The task of the reader has no turn between the two commands, so it never sees
/// that its load was given up. The new load has a later place in the buffer.
#[tokio::test(start_paused = true)]
async fn b2_a8_an_old_load_does_not_go_on_as_the_new_one() {
    let mut host = with_two_orders(10).await;
    let gate = host.script("orders").hold(Hook::DataEnd);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the data is read");
    host.push("3").await.expect("a push");
    host.command("orders", drasi_graph_runner::Command::Stop);
    host.command("orders", drasi_graph_runner::Command::Start);
    gate.release();
    quiet().await;
    let expected = [starting(&["1", "2"]), starting(&["1", "2", "3"])];
    assert_eq!(seen(&host, "email"), expected);
    host.no_event().await;
}

/// A stop of the reader does not wait for its load, and nothing of it is kept.
#[tokio::test(start_paused = true)]
async fn b2_a_load_that_is_cut_keeps_nothing() {
    let mut host = with_two_orders(10).await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    let gate = host.script("orders").hold(Hook::DataEnd);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the data is read");
    host.stop("big-orders").await;
    host.start("big-orders").await;
    quiet().await;
    // Two orders, counted once.
    let count = host.script("email").received()[0].number("count");
    assert_eq!(count, Some(2.0));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b2_a_load_that_fails_fails_the_reader_and_not_its_sender() {
    let mut host = with_two_orders(10).await;
    let source = host.script("orders");
    source.fail_next(Hook::PresentState, Error::retryable("no answer"));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let failure = host.failure("email").await;
    assert!(is_starting_data(&failure, "in", "orders", "no answer"));
    assert!(failure.is_retryable());

    // After a part of the data.
    source.fail_next(Hook::DataEnd, Error::permanent("a bad row"));
    host.fail("email").await;
    host.start("email").await;
    let failure = host.failure("email").await;
    assert!(is_starting_data(&failure, "in", "orders", "a bad row"));
    assert!(!failure.is_retryable());

    // A step with starting data fails as any step.
    host.fail("email").await;
    let email = host.script("email");
    email.fail_step(1, Error::retryable("no address"));
    host.start("email").await;
    assert!(matches!(host.failure("email").await, Failure::Step { .. }));

    host.push("3").await.expect("a push");
    host.fail("email").await;
    host.start("email").await;
    let last = seen(&host, "email").pop().expect("a record");
    assert_eq!(last, starting(&["1", "2", "3"]));
    host.no_event().await;
}

/// Gives a state whose stream panics.
#[derive(Settings)]
struct Broken {
    /// The panic comes when the stream is dropped, and not at its second item.
    #[setting(default = false)]
    drop_panics: bool,
}

#[component("example/broken")]
impl Source for Broken {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        std::future::pending().await
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        if self.drop_panics {
            let cursor = Cursor(true);
            let items = futures_util::stream::iter([order("1", 1)]);
            return Ok(Present::from(items.map(move |order| {
                let _ = &cursor;
                Ok(order)
            })));
        }
        let items = [Ok(order("1", 1)), Err(Error::permanent("never seen"))];
        let items = items
            .into_iter()
            .inspect(|item| assert!(item.is_ok(), "a bad cursor"));
        Ok(Present::from(futures_util::stream::iter(items)))
    }
}

#[tokio::test(start_paused = true)]
async fn b2_a_stream_that_panics_does_not_damage_the_reader() {
    let mut host = Host::new();
    host.add::<Broken>("orders", 10);
    host.begins("orders").await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let failure = host.failure("email").await;
    assert!(is_starting_data(&failure, "in", "orders", "a bad cursor"));
    host.no_event().await;
}

// ---- S3 during a load

/// As `mcg.qnt` has it: the push decides, before anybody knows if the reader
/// needs the record.
#[tokio::test(start_paused = true)]
async fn s3_b5_a_reader_that_loads_too_slowly_is_in_error_at_the_push() {
    let mut host = with_two_orders(2).await;
    let gate = host.script("orders").hold(Hook::PresentState);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the state is asked for");
    host.pushes(["3", "4"]).await;
    host.no_event().await;
    host.push("5").await.expect("a push");
    let (failure, loads) = host.failure_and_loads("email").await;
    assert!(lost(&failure) && loads, "{failure}, loads: {loads}");
    gate.release();
    quiet().await;
    assert!(seen(&host, "email").is_empty());
    // B6: the start request ends the error, and the load begins again.
    host.fail("email").await;
    host.start("email").await;
    assert_eq!(seen(&host, "email"), [starting(&["1", "2", "3", "4", "5"])]);
    host.no_event().await;
}

/// The price of that: the starting data has "1", so `big-orders` would not need
/// the record that the buffer dropped. The start ends in error all the same.
#[tokio::test(start_paused = true)]
async fn s3_b5_a_dropped_record_that_the_starting_data_has_ends_the_start_too() {
    let mut host = Host::new();
    host.source("orders", 2).await;
    host.reaction("audit", "orders").await;
    let source = host.script("orders");
    source.present_state_as_of(3, orders(["1", "2", "3"]));
    let gate = source.hold(Hook::PresentState);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the state is asked for");
    for position in 1..=3 {
        let order = orders([&*position.to_string()]);
        let pushed = source.push_as_of("out", position, order).await;
        pushed.expect("a push");
    }
    gate.release();
    assert!(lost(&host.failure("big-orders").await));
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    host.no_event().await;
}

// ---- B4: a state outside, which stands somewhere in the log of its source

/// `run` is behind the state: it sends later what the state has already.
#[tokio::test(start_paused = true)]
async fn b4_a_reader_passes_over_what_its_starting_data_has() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let source = host.script("orders");
    source.present_state_as_of(2, orders(["1", "2"]));
    let model = host.script("big-orders");
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::Empty)
        .await;
    for position in 1..=4 {
        let order = orders([&*position.to_string()]);
        let pushed = source.push_as_of("out", position, order).await;
        pushed.expect("a push");
    }
    quiet().await;
    let expected = [starting(&["1", "2"]), live("3"), live("4")];
    assert_eq!(seen(&host, "big-orders"), expected);
    // There was no step for "1" and "2", and nothing was sent for them.
    assert_eq!(model.count(Hook::Step), 3);
    assert_eq!(seen(&host, "email"), [live("3"), live("4")]);
    // They are finished, and take no room.
    let readers = host.runner.readers(&id("orders"), "out").expect("a port");
    assert_eq!(readers[0].behind, 0);
    host.no_event().await;
}

/// `run` is ahead of the state: what it sent meanwhile waits in the buffer,
/// though `audit` has passed it.
#[tokio::test(start_paused = true)]
async fn b4_a_reader_gets_what_was_sent_after_the_position_of_its_data() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.reaction("audit", "orders").await;
    let source = host.script("orders");
    let push = |position: u64| {
        let source = source.clone();
        async move {
            let order = orders([&*position.to_string()]);
            let pushed = source.push_as_of("out", position, order).await;
            pushed.expect("a push");
        }
    };
    push(1).await;
    source.present_state_as_of(2, orders(["1", "2"]));
    let gate = source.hold(Hook::PresentState);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the state is asked for");
    for position in 2..=4 {
        push(position).await;
    }
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3", "4"]);
    gate.release();
    quiet().await;
    let expected = [starting(&["1", "2"]), live("3"), live("4")];
    assert_eq!(seen(&host, "email"), expected);
    host.no_event().await;
}

/// An old copy of the table: "3" was sent before the reader had its place.
#[tokio::test(start_paused = true)]
async fn s3_b4_a_start_that_needs_a_record_from_before_its_place_ends_in_error() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let source = host.script("orders");
    for position in 1..=3 {
        let order = orders([&*position.to_string()]);
        let pushed = source.push_as_of("out", position, order).await;
        pushed.expect("a push");
    }
    source.present_state_as_of(2, orders(["1", "2"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let failure = host.failure("email").await;
    assert!(lost(&failure), "{failure}");
    assert!(!failure.is_retryable());
    assert!(seen(&host, "email").is_empty());

    // It is the error of a full buffer (G9): only a person ends it.
    source.present_state_as_of(3, orders(["1", "2", "3"]));
    host.fail("email").await;
    assert_eq!(host.flow_of("email").doing, Doing::Failed);
    host.runner.renamed(&id("orders"), "sales").expect("a name");
    let refused = host.try_start("email", StartedBy::Graph).await;
    let Err(RunnerError::InError { component, inputs }) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!((&*component, &*inputs[0].sender), ("email", "sales"));
    host.start("email").await;
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    assert_eq!(seen(&host, "email"), [starting(&["1", "2", "3"])]);
    host.no_event().await;
}

/// The push to `out` is refused, for the last position and its own.
fn is_wrong(refused: &PushError, before: Option<u64>, at: Option<u64>) -> bool {
    matches!(refused, PushError::WrongPosition { port, last, position }
        if port == "out" && (*last, *position) == (before, at))
}

/// Such a push would make a reader that starts get a change twice or not at all.
#[tokio::test(start_paused = true)]
async fn b4_a_push_with_a_position_before_the_last_one_is_refused() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.reaction("email", "orders").await;
    let source = host.script("orders");
    for position in [5, 5] {
        let pushed = source.push_as_of("out", position, orders(["1"])).await;
        pushed.expect("one commit can be several pushes");
    }
    let refused = source.push_as_of("out", 4, orders(["2"])).await;
    let refused = refused.expect_err("4 is before 5");
    assert!(is_wrong(&refused, Some(5), Some(4)), "{refused:?}");
    let refused = Error::from(refused);
    assert!(!refused.is_retryable());
    let text = refused.to_string();
    assert!(text.contains("`out`: the position 4 is before 5"), "{text}");
    source
        .push_as_of("out", 6, orders(["3"]))
        .await
        .expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1", "1", "3"]);
}

#[tokio::test(start_paused = true)]
async fn b4_a_source_with_positions_says_one_on_every_push() {
    let without = |refused: Result<(), PushError>, last: u64| {
        let refused = refused.expect_err("a push without a position");
        assert!(is_wrong(&refused, Some(last), None), "{refused:?}");
        let refused = Error::from(refused);
        assert!(!refused.is_retryable());
        assert!(refused.to_string().contains("needs its position"));
    };
    let mut host = Host::new();
    host.source("orders", 10).await;
    let source = host.script("orders");
    source.present_state_as_of(1, orders(["1"]));
    // The starting data alone binds the source.
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    without(host.push("2").await, 1);
    let pushed = source.push_as_of("out", 2, orders(["2"])).await;
    pushed.expect("a push");
    without(host.push("3").await, 2);
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["1"]), live("2")]);

    // The other way around: the pushes had none, so the start fails.
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.push("1").await.expect("a push");
    host.script("orders").present_state_as_of(1, orders(["1"]));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    let failure = host.failure("email").await;
    assert!(is_starting_data(
        &failure,
        "in",
        "orders",
        "its pushes have none"
    ));
    assert!(!failure.is_retryable());
}

/// The first push decides for a port, until its source begins again.
#[tokio::test(start_paused = true)]
async fn b4_a_source_without_positions_cannot_say_one_later() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    let source = host.script("orders");
    // As the review has it: "7" is in the state, and it was pushed without a
    // position when `email` had its place already.
    source.present_state_as_of(8, orders(["7", "8"]));
    let gate = source.hold(Hook::PresentState);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the state is asked for");
    host.push("7").await.expect("a push");
    let refused = source.push_as_of("out", 8, orders(["8"])).await;
    let refused = refused.expect_err("the pushes before it had none");
    assert!(is_wrong(&refused, None, Some(8)), "{refused:?}");
    let refused = Error::from(refused);
    assert!(!refused.is_retryable());
    assert!(refused.to_string().contains("had none"), "{refused}");
    gate.release();
    let failure = host.failure("email").await;
    let why = "its pushes have none";
    assert!(is_starting_data(&failure, "in", "orders", why), "{failure}");
    assert!(seen(&host, "email").is_empty());

    // A new object that throws the data away numbers its log anew.
    host.stop("orders").await;
    host.begins("orders").await;
    let pushed = source.push_as_of("out", 9, orders(["9"])).await;
    pushed.expect("the first push");
}

/// The position is kept for each connection: `left` is at 2 and `right` at 5.
#[tokio::test(start_paused = true)]
async fn b4_a_reader_of_two_senders_has_a_position_for_each() {
    let mut host = Host::new();
    for (sender, position) in [("left", 2), ("right", 5)] {
        host.source(sender, 10).await;
        let state = orders([&*format!("{sender}-state")]);
        host.script(sender).present_state_as_of(position, state);
    }
    host.add_with::<ScriptedModel>("joined", 10, json!({"inputs": ["l", "r"]}), |_| {});
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    for position in 1..=7 {
        for sender in ["left", "right"] {
            let order = orders([&*format!("{sender}-{position}")]);
            let source = host.script(sender);
            let pushed = source.push_as_of("out", position, order).await;
            pushed.expect("a push");
            quiet().await;
        }
    }
    let through = |port: &str| {
        let records = host.script("joined").records().into_iter();
        let records = records.filter(|r| r.port() == port && !r.is_starting_data());
        let ids = records.map(|r| r.changes()[0].id().to_owned());
        ids.collect::<Vec<_>>()
    };
    let left: Vec<_> = (3..=7).map(|n| format!("left-{n}")).collect();
    assert_eq!(through("l"), left);
    assert_eq!(through("r"), ["right-6", "right-7"]);
    host.no_event().await;
}

/// A reader knows what the OUT port carries that its IN port reads, for a live
/// record and for starting data, also from a provider.
#[tokio::test(start_paused = true)]
async fn c3_a_record_has_the_schema_of_the_port_that_it_came_through() {
    let schemas = json!({"schemas": {"out": {"rows": [{"label": "BigOrder"}]}}});
    let mut host = Host::new();
    let empty = |plan: &mut drasi_graph_runner::ComponentPlan| plan.start = Start::Empty;
    host.add_with::<ScriptedSource>("orders", 10, schemas, empty);
    host.begins("orders").await;
    let row = |id: &str| Change::insert(Row::new(id));
    host.script("orders").present_state([row("1")]);
    host.script("history").provide([row("1")]);
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    for (reader, start) in [
        ("email", Start::FromInputs),
        ("audit", Start::FromProvider(id("history"))),
    ] {
        host.starts::<ScriptedReaction>(reader, "orders", start)
            .await;
    }
    let pushed = host.script("orders").push("out", row("2")).await;
    pushed.expect("a push");
    quiet().await;
    for reader in ["email", "audit"] {
        let records = host.script(reader).records();
        assert_eq!(records.len(), 2);
        for record in &records {
            assert_eq!(record.row_label(), Some("BigOrder"), "{record:?}");
        }
        // One schema, shared by all records.
        let [data, live] = [0, 1].map(|n| records[n].schema().as_ptr());
        assert_eq!(data, live);
    }
}

// ---- B3: from a bootstrap provider

/// `history` gives starting data and `orders` runs.
async fn with_history(data: Changes) -> Host {
    let mut host = Host::new();
    host.script("history").provide(data);
    host.script("orders").keep(Keep::Last);
    host.source("orders", 10).await;
    host.push("1").await.expect("a push");
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host
}

#[tokio::test(start_paused = true)]
async fn b3_a_reader_starts_with_the_data_of_its_provider() {
    let mut host = with_history(orders(["h1", "h2"])).await;
    host.begins("history").await;
    let gate = host.script("history").hold(Hook::DataEnd);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
        .await;
    gate.entered().await.expect("the data is read");
    // A9: the reader has no place yet.
    host.push("2").await.expect("a push");
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["h1", "h2"])]);
    gate.release();
    quiet().await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["h1", "h2"]), live("3")]);
    assert_eq!(host.script("orders").count(Hook::PresentState), 0);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b3_a_provider_is_asked_once_for_each_in_port() {
    let mut host = Host::new();
    for sender in ["left", "right"] {
        host.source(sender, 10).await;
    }
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    host.script("history").provide_to("l", orders(["h1"]));
    host.script("history").provide_to("r", orders(["h2"]));
    host.add_with::<ScriptedModel>("joined", 10, json!({"inputs": ["l", "r"]}), |plan| {
        plan.start = Start::FromProvider(id("history"));
    });
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    let records = host.script("joined").records();
    let came: Vec<_> = records
        .iter()
        .map(|record| (record.port(), record.changes()[0].id()))
        .collect();
    assert_eq!(came, [("l", "h1"), ("r", "h2")]);
    assert_eq!(host.script("history").count(Hook::Provide), 2);
}

/// Reads every input of its definition, and wants only orders through `in`.
#[derive(Settings)]
struct OrdersOnly {}

#[component("example/orders-only")]
impl Reaction for OrdersOnly {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.inputs();
        ports.input("in").labels(["Order"]);
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn b3_a_provider_hears_the_labels_that_a_port_wants() {
    let mut host = with_history(Changes::new()).await;
    host.source("returns", 10).await;
    host.begins("history").await;
    host.add_with::<OrdersOnly>("email", 1, json!({}), |plan| {
        plan.start = Start::FromProvider(id("history"));
    });
    host.connect_to("email", "returns", "returns");
    // It cannot be built without the input that it names.
    let refused = host.try_build("email", false);
    assert!(matches!(refused, Err(RunnerError::Inputs { .. })));
    host.connect("email", "orders");
    host.begins("email").await;
    let calls = host.script("history").calls().into_iter();
    let mut asked: Vec<_> = calls
        .filter_map(|call| match call.with {
            With::Request(request) => Some((request.port, request.labels)),
            _ => None,
        })
        .collect();
    asked.sort();
    let in_port = ("in".to_owned(), vec!["Order".to_owned()]);
    assert_eq!(asked, [in_port, ("returns".to_owned(), Vec::new())]);
    host.no_event().await;
}

/// A10: the flow knows nothing of a provider. The reader waits for it.
#[tokio::test(start_paused = true)]
async fn b3_a10_a_reader_waits_for_its_provider_and_asks_again_after_a_stop() {
    let mut host = with_history(orders(["h1"])).await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
        .await;
    assert_eq!(host.flow_of("email").doing, Doing::Loads);
    let gate = host.script("history").hold(Hook::Provide);
    host.begins("history").await;
    gate.entered().await.expect("the data is asked for");
    host.fail("history").await;
    assert!(seen(&host, "email").is_empty());
    host.start("history").await;
    assert_eq!(seen(&host, "email"), [starting(&["h1"])]);
    assert_eq!(host.script("history").count(Hook::Provide), 2);
    host.no_event().await;

    // It stays in the graph while a component starts from it.
    host.stop("history").await;
    host.leaves("history").await;
    let refused = host.runner.remove(&id("history"));
    assert!(matches!(
        refused,
        Err(RunnerError::GivesStartingData { .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn b3_a_provider_that_fails_fails_the_start_of_the_reader() {
    let mut host = with_history(orders(["h1"])).await;
    host.begins("history").await;
    let history = host.script("history");
    history.fail_next(Hook::Provide, Error::retryable("no file"));
    host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
        .await;
    let failure = host.failure("email").await;
    assert!(is_starting_data(&failure, "in", "history", "no file"));
    host.fail("email").await;
    host.start("email").await;
    assert_eq!(seen(&host, "email"), [starting(&["h1"])]);
    host.no_event().await;
}

/// The drain of a provider finishes the stream that it has begun, and answers no reader
/// that asks later.
#[tokio::test(start_paused = true)]
async fn b3_g4_a_drain_of_a_provider_finishes_the_streams_that_it_has_begun() {
    let mut host = with_history(orders(["h1", "h2"])).await;
    host.begins("history").await;
    let gate = host.script("history").hold(Hook::DataEnd);
    let from = || Start::FromProvider(id("history"));
    host.starts::<ScriptedReaction>("email", "orders", from())
        .await;
    gate.entered().await.expect("the data is read");
    host.runner
        .stops(&id("history"), StopMode::Drain)
        .expect("a stop");
    host.starts::<ScriptedReaction>("audit", "orders", from())
        .await;
    host.no_event().await;
    gate.release();
    host.stops_now("history", StopMode::Drain).await;
    assert_eq!(host.ended_by("history"), EndedBy::Stop(StopMode::Drain));
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["h1", "h2"])]);
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    assert!(seen(&host, "audit").is_empty());
    assert_eq!(host.script("history").count(Hook::Provide), 1);
    host.start("history").await;
    assert_eq!(seen(&host, "audit"), [starting(&["h1", "h2"])]);
    host.no_event().await;
}

/// A drain is for records. A load is given up, and comes again at the next start.
#[tokio::test(start_paused = true)]
async fn g4_a8_a_drain_does_not_wait_for_the_load_of_its_component() {
    let mut host = with_history(orders(["h1"])).await;
    host.begins("history").await;
    let _gate = host.script("history").hold(Hook::DataEnd);
    host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
        .await;
    assert_eq!(host.flow_of("email").doing, Doing::Loads);
    host.stop("email").await;
    host.start("email").await;
    assert_eq!(seen(&host, "email").last(), Some(&starting(&["h1"])));
    assert_eq!(host.script("history").count(Hook::Provide), 2);
    host.no_event().await;
}

/// A drain waits for no reader that has gone, and an abort cuts the drain.
#[tokio::test(start_paused = true)]
async fn b3_g4_a_drain_of_a_provider_ends_with_its_readers_or_with_an_abort() {
    for aborts in [false, true] {
        let mut host = with_history(orders(["h1"])).await;
        host.begins("history").await;
        let _gate = host.script("history").hold(Hook::DataEnd);
        host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
            .await;
        let history = id("history");
        let stop = host.runner.stops(&history, StopMode::Drain);
        stop.expect("a stop");
        host.no_event().await;
        if aborts {
            let abort = host.runner.stops(&history, StopMode::Abort);
            abort.expect("a stop");
            let failure = host.failure("email").await;
            let why = "ended before";
            assert!(is_starting_data(&failure, "in", "history", why));
        }
        host.fail("email").await;
        host.stops_now("history", StopMode::Drain).await;
        host.no_event().await;
    }
}

/// Reads two rows from a client that its `stop` closes. The stream then ends, as
/// if there were no more rows.
struct Rows {
    settings: RowsSettings,
    is_open: watch::Sender<bool>,
}

#[derive(Settings, Clone)]
struct RowsSettings {
    /// The client waits between the two rows.
    #[setting(default = false, keeps_data)]
    waits: bool,
    #[setting(default = false, keeps_data)]
    drop_panics: bool,
}

/// Panics when it is dropped, if it is told to.
struct Cursor(bool);

impl Drop for Cursor {
    fn drop(&mut self) {
        assert!(!self.0, "a bad cursor");
    }
}

#[component("example/rows")]
impl BootstrapProvider for Rows {
    type Settings = RowsSettings;

    fn build(settings: RowsSettings, _: &Build) -> Result<Self> {
        let is_open = watch::Sender::new(true);
        Ok(Self { settings, is_open })
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.is_open.send_replace(false);
        Ok(())
    }

    async fn provide(&self, _: &StartRequest) -> Result<ChangeStream> {
        let cursor = Cursor(self.settings.drop_panics);
        let state = (1, cursor, self.is_open.subscribe(), self.settings.waits);
        let rows = unfold(state, |(row, cursor, mut is_open, waits)| async move {
            if row == 2 && waits {
                let _ = is_open.wait_for(|is_open| !is_open).await;
                return None;
            }
            let change = order(&format!("h{row}"), 1);
            (row <= 2).then(|| (Ok(change), (row + 1, cursor, is_open, waits)))
        });
        Ok(ChangeStream::from(rows))
    }
}

/// `email` has "h1" when `history` stops.
#[tokio::test(start_paused = true)]
async fn b3_a_load_is_cut_when_the_provider_ends_before_its_stream() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add_with::<Rows>("history", 1, json!({"waits": true}), |_| {});
    host.begins("history").await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
        .await;
    assert_eq!(seen(&host, "email"), [starting(&["h1"])]);
    host.fail("history").await;
    let failure = host.failure("email").await;
    let why = "ended before";
    assert!(
        is_starting_data(&failure, "in", "history", why),
        "{failure}"
    );
    assert!(failure.is_retryable());
    // The next load waits for the provider, and is whole.
    host.fail("email").await;
    host.start_as("email", StartedBy::Graph).await;
    host.settings("history", json!({}));
    host.begins("history").await;
    assert_eq!(seen(&host, "email")[1..], [starting(&["h1", "h2"])]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b3_s5_a_panic_in_the_drop_of_the_stream_is_the_providers() {
    let mut host = Host::new();
    host.source("orders", 10).await;
    host.add_with::<Rows>("history", 1, json!({"dropPanics": true}), |_| {});
    host.begins("history").await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromProvider(id("history")))
        .await;
    let failure = host.failure("history").await;
    assert!(matches!(&failure, Failure::Panicked(text) if text.contains("a bad cursor")));
    host.fail("history").await;
    assert!(host.damage("history").is_some());
    // Nobody knows if the data was whole, so the load is cut. `email` is healthy.
    let failure = host.failure("email").await;
    let why = "ended before";
    assert!(
        is_starting_data(&failure, "in", "history", why),
        "{failure}"
    );
    host.fail("email").await;
    assert_eq!(host.damage("email"), None);
    host.settings("history", json!({}));
    host.begins("history").await;
    host.start_as("email", StartedBy::Graph).await;
    let last = seen(&host, "email").pop().expect("the data");
    assert_eq!(last, starting(&["h1", "h2"]));
    host.no_event().await;
}

/// The stream of a sender is dropped by the work of the reader, which is not at
/// fault either.
#[tokio::test(start_paused = true)]
async fn b2_s5_a_panic_in_the_drop_of_a_state_stream_does_not_damage_the_reader() {
    let mut host = Host::new();
    host.add_with::<Broken>("orders", 10, json!({"dropPanics": true}), |_| {});
    host.begins("orders").await;
    host.starts::<ScriptedReaction>("email", "orders", Start::FromInputs)
        .await;
    assert_eq!(seen(&host, "email"), [starting(&["1"])]);
    assert_eq!(host.flow_of("email").doing, Doing::Processes);
    host.stop("email").await;
    assert_eq!(host.damage("email"), None);
    host.no_event().await;
}

// ---- B6, B7: a complete restart

#[tokio::test(start_paused = true)]
async fn b6_b7_a_component_that_lost_its_data_loads_again_and_so_does_its_reader() {
    let mut host = with_two_orders(10).await;
    host.script("big-orders").keep(Keep::Last);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["1", "2"]), live("3")]);

    host.stop("big-orders").await;
    quiet().await;
    // S1: `email` only waits as long as `big-orders` has its data.
    assert_eq!(host.flow_of("email").doing, Doing::Waits);
    host.build("big-orders", false);
    host.start("big-orders").await;
    quiet().await;
    host.push("4").await.expect("a push");
    quiet().await;
    let again = [starting(&["1", "2", "3"]), live("4")];
    assert_eq!(seen(&host, "big-orders")[2..], again);
    assert_eq!(seen(&host, "email")[2..], again);
    // No hook was called on `email`.
    let email = host.script("email");
    assert_eq!((email.count(Hook::Stop), email.count(Hook::Run)), (0, 1));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn b6_a_reader_that_was_too_slow_loads_everything_again() {
    let mut host = with_two_orders(2).await;
    host.script("big-orders").keep(Keep::Count);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    let gate = host.script("big-orders").hold_step();
    host.push("3").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.pushes(["4", "5"]).await;
    assert!(lost(&host.failure("big-orders").await));
    host.fail("big-orders").await;
    host.start("big-orders").await;
    quiet().await;
    // The count began again: five orders, none twice.
    let last = host.script("email").received().pop().expect("a count");
    assert_eq!(last.number("count"), Some(5.0));
    host.no_event().await;
}

// ---- S1, S2 on a line whose components have starting data

/// Down the line: each reader finishes what was logged before, then waits, and
/// goes on from where it was.
#[tokio::test(start_paused = true)]
async fn s1_s2_s6_a_failure_of_a_model_stops_its_reader_and_not_its_sender() {
    let mut host = with_two_orders(10).await;
    host.script("big-orders").keep(Keep::Last);
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    let gate = host.script("email").hold_step();
    host.push("3").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.script("big-orders")
        .fail_step(1, Error::retryable("no answer"));
    host.push("4").await.expect("a push");
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    gate.release();
    quiet().await;
    assert_eq!(seen(&host, "email"), [starting(&["1", "2"]), live("3")]);
    assert_eq!(host.flow_of("email").doing, Doing::Waits);
    // `orders` is before the failure, and goes on.
    host.push("5").await.expect("a push");
    host.start("big-orders").await;
    quiet().await;
    assert_eq!(seen(&host, "email")[2..], [live("4"), live("5")]);
    assert_eq!(host.script("orders").count(Hook::PresentState), 1);
    host.no_event().await;
}

/// S6: a sender whose switch is off has ceased too.
#[tokio::test(start_paused = true)]
async fn s1_s6_the_switch_of_a_sender_makes_its_readers_wait_down_the_line() {
    let mut host = Host::line().await;
    host.pushes(["1", "2"]).await;
    host.command("orders", drasi_graph_runner::Command::Stop);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    for reader in ["big-orders", "email"] {
        assert_eq!(host.flow_of(reader).doing, Doing::Waits, "{reader}");
    }
    host.command("orders", drasi_graph_runner::Command::Start);
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}
