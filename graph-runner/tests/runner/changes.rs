// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph that changes while data flows: new objects, new settings, and readers
//! and connections that come and go.

use std::time::Duration;

use drasi_contracts::contract::prelude::*;
use drasi_graph_runner::{
    Command, Doing, Event, Failure, Input, Observed, Returned, SettingsAnswer, Start,
};
use drasi_scripted_components::{Hook, Keep, ScriptedModel, ScriptedReaction, ScriptedSource};
use serde_json::{json, Value};
use tokio::time::sleep;

use crate::host::{id, order, quiet, Host};

/// The orders with their counts, as `email` got them.
fn counts(host: &Host, name: &str) -> Vec<(String, i64)> {
    let received = host.script(name).received();
    let count = |change: &Change| change.number("count").unwrap_or(-1.0) as i64;
    let counts = received.iter();
    counts
        .map(|change| (change.id().to_owned(), count(change)))
        .collect()
}

fn epochs(host: &Host, name: &str) -> Vec<u64> {
    let records = host.script(name).records();
    let epochs = records.iter().map(|record| record.id().position().epoch());
    epochs.collect()
}

fn input(reader: &str, in_port: &str, sender: &str) -> Input {
    Input {
        reader: id(reader),
        in_port: in_port.to_owned(),
        sender: id(sender),
        out_port: "out".to_owned(),
    }
}

/// The controller changes a component that runs: a pause, the new object, and a
/// start. The old object is disposed when the new one is there.
async fn exchange(host: &mut Host, name: &str, keeps_data: bool) {
    host.runner.pauses(&id(name)).expect("a pause");
    host.gets_back(name).await;
    let hooks = host.object(name).hooks();
    hooks.pause().await.expect("`pause`");
    host.build(name, keeps_data);
    host.start(name).await;
}

// ---- A new object

#[tokio::test(start_paused = true)]
async fn uf2_g6_a_new_object_that_keeps_the_data_goes_on_and_so_do_its_readers() {
    let mut host = Host::line().await;
    host.script("big-orders").keep(Keep::Count);
    let gate = host.script("big-orders").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    // The step is dropped, and its record comes again to the new object.
    exchange(&mut host, "big-orders", true).await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("big-orders"), ["1", "2", "3"]);
    assert_eq!(host.script("big-orders").count(Hook::Step), 4);
    let received = counts(&host, "email");
    let numbers: Vec<i64> = received.iter().map(|(_, count)| *count).collect();
    assert_eq!(numbers, [1, 2, 3]);
    let epochs = epochs(&host, "email");
    assert!(epochs.iter().all(|epoch| *epoch == epochs[0]), "{epochs:?}");
    assert_eq!(host.script("big-orders").objects().len(), 2);
    assert_eq!(host.script("email").count(Hook::Start), 1);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn uf2_g6_b7_a_new_object_that_loses_the_data_begins_again_with_its_readers_only() {
    let mut host = Host::line().await;
    host.reaction("audit", "orders").await;
    host.script("big-orders").keep(Keep::Count);
    host.pushes(["1", "2"]).await;
    quiet().await;
    exchange(&mut host, "big-orders", false).await;
    host.push("3").await.expect("a push");
    quiet().await;
    let received = counts(&host, "email");
    let numbers: Vec<i64> = received.iter().map(|(_, count)| *count).collect();
    assert_eq!(numbers, [1, 2, 1]);
    let email = epochs(&host, "email");
    assert!(email[2] > email[1]);
    // `audit` reads `orders`, which did not change.
    let audit = epochs(&host, "audit");
    assert_eq!(audit, [audit[0]; 3]);
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    // The readers went on by themselves: nobody stopped them.
    assert_eq!(host.script("email").count(Hook::Stop), 0);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn uf2_a_new_object_of_a_source_that_runs() {
    let mut host = Host::line().await;
    host.script("orders").keep(Keep::Last);
    host.push("1").await.expect("a push");
    quiet().await;
    exchange(&mut host, "orders", true).await;
    host.push("2").await.expect("a push");
    quiet().await;
    let before = epochs(&host, "big-orders");
    assert_eq!(before[0], before[1]);
    exchange(&mut host, "orders", false).await;
    host.push("3").await.expect("a push");
    quiet().await;
    let after = epochs(&host, "big-orders");
    assert!(after[2] > after[1]);
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}

/// The error is of the component and not of its object. It ends when the data goes, or
/// at the next start request.
#[tokio::test(start_paused = true)]
async fn uf5_a_new_object_that_keeps_the_data_keeps_the_error() {
    for keeps_data in [true, false] {
        let mut host = Host::two_readers(1).await;
        let gate = host.script("audit").hold_step();
        host.push("1").await.expect("a push");
        gate.entered().await.expect("the step has begun");
        host.push("2").await.expect("a push");
        let failure = host.failure("audit").await;
        assert!(matches!(failure, Failure::LostItsPlace(_)));
        host.fail("audit").await;
        host.build("audit", keeps_data);
        host.start("audit").await;
        if keeps_data {
            let failure = host.failure("audit").await;
            assert!(matches!(failure, Failure::LostItsPlace(_)));
            host.fail("audit").await;
            host.start("audit").await;
        }
        host.push("3").await.expect("a push");
        quiet().await;
        assert_eq!(host.received("audit"), ["3"], "{keeps_data}");
        host.no_event().await;
    }
}

// ---- New settings for the same object

async fn with_live_setting(host: &mut Host) {
    let empty = |plan: &mut drasi_graph_runner::ComponentPlan| plan.start = Start::Empty;
    let settings = json!({"liveSetting": "a"});
    host.add_with::<ScriptedModel>("big-orders", 100, settings, empty);
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
}

fn live(value: &str) -> Value {
    json!({ "liveSetting": value })
}

#[tokio::test(start_paused = true)]
async fn uf4_new_settings_come_between_two_steps_and_change_nothing_in_the_flow() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    with_live_setting(&mut host).await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    let gate = model.hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    while host.observed.try_recv().is_ok() {}
    let runner = &host.runner;
    for value in ["b", "c"] {
        let asked = runner.settings_changed(&id("big-orders"), live(value));
        asked.expect("new settings");
    }
    quiet().await;
    assert_eq!(model.count(Hook::SettingsChanged), 0, "a step goes on");
    // The first call takes a while, and no step begins beside it.
    let settings = model.hold(Hook::SettingsChanged);
    gate.release();
    settings.entered().await.expect("the settings");
    quiet().await;
    assert_eq!(model.count(Hook::Step), 1);
    settings.release();
    for _ in 0..2 {
        let answer = host.settings_answer("big-orders").await;
        assert!(matches!(answer, SettingsAnswer::Taken));
    }
    quiet().await;
    let hooks: Vec<Hook> = model.calls().iter().map(|call| call.hook).collect();
    let tail = [
        Hook::Step,
        Hook::SettingsChanged,
        Hook::SettingsChanged,
        Hook::Step,
    ];
    assert!(hooks.ends_with(&tail), "{hooks:?}");
    let received = counts(&host, "email");
    let numbers: Vec<i64> = received.iter().map(|(_, count)| *count).collect();
    assert_eq!(numbers, [1, 2]);
    while let Ok(action) = host.observed.try_recv() {
        assert!(
            matches!(action, Observed::Take { .. } | Observed::Process { .. }),
            "{action:?}"
        );
    }
    assert_eq!(model.objects().len(), 1);
    host.no_event().await;
}

/// The wait for the step before the call is not in its time.
#[tokio::test(start_paused = true)]
async fn uf4_new_settings_say_how_long_their_call_took() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    with_live_setting(&mut host).await;
    let model = host.script("big-orders");
    let (step, settings) = (model.hold_step(), model.hold(Hook::SettingsChanged));
    host.push("1").await.expect("a push");
    step.entered().await.expect("the step has begun");
    let asked = host.runner.settings_changed(&id("big-orders"), live("b"));
    asked.expect("new settings");
    sleep(Duration::from_millis(30)).await;
    step.release();
    settings.entered().await.expect("the settings");
    sleep(Duration::from_millis(40)).await;
    settings.release();
    match host.event("big-orders").await {
        Event::SettingsChanged { took, .. } => assert_eq!(took, Some(Duration::from_millis(40))),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn uf4_an_object_can_refuse_new_settings_and_works_on() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    with_live_setting(&mut host).await;
    let model = host.script("big-orders");
    model.fail_next(Hook::SettingsChanged, Error::permanent("not this one"));
    let asked = host.runner.settings_changed(&id("big-orders"), live("b"));
    asked.expect("new settings");
    let answer = host.settings_answer("big-orders").await;
    assert!(
        matches!(&answer, SettingsAnswer::Refused(error) if error.to_string() == "not this one"),
        "{answer:?}"
    );
    host.push("1").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1"]);
    // Also while the switch is off.
    host.command("big-orders", Command::Stop);
    let asked = host.runner.settings_changed(&id("big-orders"), live("c"));
    asked.expect("new settings");
    let answer = host.settings_answer("big-orders").await;
    assert!(matches!(answer, SettingsAnswer::Taken));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn uf4_a_source_gets_new_settings_beside_its_run() {
    let mut host = Host::new();
    let settings = json!({"liveSetting": "a"});
    host.add_with::<ScriptedSource>("orders", 10, settings, |_| {});
    host.begins("orders").await;
    let asked = host.runner.settings_changed(&id("orders"), live("b"));
    asked.expect("new settings");
    let answer = host.settings_answer("orders").await;
    assert!(matches!(answer, SettingsAnswer::Taken));
    assert_eq!(host.script("orders").count(Hook::Run), 1);
    host.push("1").await.expect("`run` goes on");
    host.no_event().await;
}

/// A call that the end of the work cuts has its time too. One that was not made has none.
#[tokio::test(start_paused = true)]
async fn uf4_new_settings_that_a_stop_cuts_say_how_long_their_call_took() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    with_live_setting(&mut host).await;
    let settings = host.script("big-orders").hold(Hook::SettingsChanged);
    for value in ["b", "c"] {
        let asked = host.runner.settings_changed(&id("big-orders"), live(value));
        asked.expect("new settings");
    }
    settings.entered().await.expect("the settings");
    sleep(Duration::from_millis(40)).await;
    let stop = host.runner.stops(&id("big-orders"), StopMode::Abort);
    stop.expect("a stop");
    for expected in [Some(Duration::from_millis(40)), None] {
        match host.event("big-orders").await {
            Event::SettingsChanged {
                answer: SettingsAnswer::WorkEnded,
                took,
                ..
            } => assert_eq!(took, expected),
            other => panic!("{other:?}"),
        }
    }
}

/// The failure says that it was no step that panicked.
#[tokio::test(start_paused = true)]
async fn uf4_a_panic_of_new_settings_is_their_answer_and_a_failure() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    with_live_setting(&mut host).await;
    host.script("big-orders").panic_next(Hook::SettingsChanged);
    let asked = host.runner.settings_changed(&id("big-orders"), live("b"));
    asked.expect("new settings");
    let answer = host.settings_answer("big-orders").await;
    assert!(matches!(answer, SettingsAnswer::Panicked), "{answer:?}");
    let failure = host.failure("big-orders").await;
    assert!(matches!(failure, Failure::SettingsPanicked(_)), "{failure}");
    match host.event("big-orders").await {
        Event::WorkEnded { object, .. } => assert!(matches!(object, Returned::Damaged { .. })),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn uf4_settings_that_the_end_of_the_work_overtakes_are_answered_before_it() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    with_live_setting(&mut host).await;
    let model = host.script("big-orders");
    let gate = model.hold_step();
    host.push("1").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    let asked = host.runner.settings_changed(&id("big-orders"), live("b"));
    asked.expect("new settings");
    let stop = host.runner.stops(&id("big-orders"), StopMode::Abort);
    stop.expect("a stop");
    let answer = host.settings_answer("big-orders").await;
    assert!(matches!(answer, SettingsAnswer::WorkEnded));
    host.gets_back("big-orders").await;
    assert_eq!(model.count(Hook::SettingsChanged), 0);
    // The controller has the object, so it makes the call.
    let refused = host.runner.settings_changed(&id("big-orders"), live("b"));
    assert!(refused.is_err());
    host.no_event().await;
}

// ---- Readers and connections

#[tokio::test(start_paused = true)]
async fn b2_b4_a_reader_is_added_to_a_sender_that_runs() {
    let mut host = Host::line().await;
    host.script("orders").keep(Keep::Last);
    host.pushes(["1", "2"]).await;
    host.starts::<ScriptedReaction>("audit", "orders", Start::FromInputs)
        .await;
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("audit"), ["1", "2", "3"]);
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    let all = epochs(&host, "email");
    assert_eq!(all, [all[0]; 3], "nothing changed for the others");
    let records = host.script("audit").records();
    assert!(records[0].is_starting_data() && !records[records.len() - 1].is_starting_data());
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g5_s3_what_is_kept_for_a_reader_leaves_with_it() {
    let mut host = Host::two_readers(2).await;
    let gate = host.script("audit").hold_step();
    host.pushes(["1", "2"]).await;
    gate.entered().await.expect("the step has begun");
    quiet().await;
    let port = host.script("orders").port("out").await.expect("a port");
    assert!(port.would_lose_a_reader());
    host.fail("audit").await;
    assert!(port.would_lose_a_reader(), "its place is kept over a stop");
    host.leaves("audit").await;
    assert!(!port.would_lose_a_reader());
    host.runner.remove(&id("audit")).expect("removed");
    assert_eq!(port.readers().len(), 1);
    host.pushes(["3"]).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}

/// `joined` reads `left` on `l`. Its connection to `right` comes and goes: each
/// time it gets a new object and begins again.
#[tokio::test(start_paused = true)]
async fn g5_g6_k2_a_reader_whose_connections_change_gets_a_new_object_and_begins_again() {
    let mut host = Host::new();
    for sender in ["left", "right"] {
        host.source(sender, 100).await;
        host.script(sender).keep(Keep::Last);
    }
    let settings = json!({"inputs": ["l", "r"]});
    host.add_with::<ScriptedModel>("joined", 100, settings, |_| {});
    host.connect_to("joined", "l", "left");
    host.connect_to("joined", "r", "right");
    host.begins("joined").await;
    host.reaction("email", "joined").await;
    host.push_at("left", "1", 1).await;
    host.push_at("right", "2", 2).await;
    quiet().await;
    assert_eq!(host.received("joined"), ["1", "2"]);

    // Refused while it has an object: the inputs of an object do not change.
    let from_right = input("joined", "r", "right");
    host.runner.pauses(&id("joined")).expect("a pause");
    host.gets_back("joined").await;
    assert!(host.runner.disconnect(&from_right).is_err());
    let mut old = host.take_object("joined");
    let disposed = old.hooks().dispose(Data::Erase).await;
    disposed.expect("`dispose`");
    host.object_gone("joined").expect("gone");
    host.runner.disconnect(&from_right).expect("disconnected");
    host.source("other", 100).await;
    host.script("other").present_state([order("3", 1)]);
    let from_other = input("joined", "r", "other");
    host.runner.connect(&from_other).expect("connected");
    host.begins("joined").await;
    // It has the present state of each sender that it has now.
    let mut loaded = host.received("joined").split_off(2);
    loaded.sort();
    assert_eq!(loaded, ["1", "3"]);
    host.push_at("right", "4", 4).await;
    host.push_at("other", "5", 5).await;
    host.push_at("left", "6", 6).await;
    quiet().await;
    let mut live = host.received("joined").split_off(4);
    live.sort();
    assert_eq!(live, ["5", "6"], "`right` is no sender of it any more");
    let readers = host.runner.readers(&id("right"), "out").expect("a port");
    assert!(readers.is_empty());
    let email = epochs(&host, "email");
    assert!(email.last() > email.first(), "{email:?}");
    host.no_event().await;
}

// ---- A staged object

/// The object of each step of `big-orders`.
fn objects_of_steps(host: &Host) -> Vec<u64> {
    let calls = host.script("big-orders").calls().into_iter();
    calls
        .filter(|call| call.hook == Hook::Step)
        .map(|call| call.object)
        .collect()
}

/// The controller has built an object and has not told the runner: it takes no part
/// in the flow.
#[tokio::test(start_paused = true)]
async fn uf2_uf3_a_staged_object_takes_no_part_and_a_switch_to_it_and_back_follow_the_answer() {
    for keeps_data in [true, false] {
        let mut host = Host::line().await;
        host.script("big-orders").keep(Keep::Count);
        host.push("1").await.expect("a push");
        quiet().await;
        while host.observed.try_recv().is_ok() {}
        let staged = host.staged("big-orders");
        host.push("2").await.expect("a push");
        quiet().await;
        // The old object did all of it.
        let of_steps = objects_of_steps(&host);
        assert_eq!(of_steps, [of_steps[0]; 2]);
        while let Ok(action) = host.observed.try_recv() {
            assert!(!matches!(action, Observed::Changed { .. }), "{action:?}");
        }

        // The switch to it.
        host.runner.pauses(&id("big-orders")).expect("a pause");
        host.gets_back("big-orders").await;
        let old = host.take_object("big-orders");
        host.switches_to("big-orders", staged, keeps_data);
        host.start("big-orders").await;
        host.push("3").await.expect("a push");
        quiet().await;
        // And back to the old one, which was paused.
        host.runner.pauses(&id("big-orders")).expect("a pause");
        host.gets_back("big-orders").await;
        drop(host.take_object("big-orders"));
        host.switches_to("big-orders", old.into_object(), keeps_data);
        host.start("big-orders").await;
        host.push("4").await.expect("a push");
        quiet().await;

        let received = counts(&host, "email");
        let numbers: Vec<i64> = received.iter().map(|(_, count)| *count).collect();
        let steps = objects_of_steps(&host);
        let (first, second) = (steps[0], steps[2]);
        assert_ne!(first, second);
        assert_eq!(steps, [first, first, second, first]);
        let expected = if keeps_data {
            [1, 2, 3, 4]
        } else {
            [1, 2, 1, 1]
        };
        assert_eq!(numbers, expected, "{keeps_data}");
        assert_eq!(host.flow_of("email").doing, Doing::Processes);
        host.no_event().await;
    }
}
