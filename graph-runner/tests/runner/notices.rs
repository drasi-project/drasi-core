// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The notices of a component (C10). `big-orders` has the port `due` for them.

use drasi_contracts::contract::prelude::*;
use drasi_graph_flow::{ComponentId as Place, Lifecycle};
use drasi_graph_runner::{
    Command, ComponentPlan, Doing, Failure, Input, Observed, RunnerError, Start,
};
use drasi_scripted_components::{Hook, Keep, ScriptedBootstrapProvider, ScriptedModel};
use serde_json::json;

use crate::{
    host::{id, order, quiet, Host, BEGIN},
    observed::replays,
};

const MINUTE: Duration = Duration::from_secs(60);

/// Asks for a notice at the time that an order names, and takes it back when the
/// order is deleted. It sends the notices on.
#[derive(Settings)]
struct Reminder {
    /// Each step fails after it has asked.
    #[setting(default = false, keeps_data)]
    fails: bool,
}

#[component("example/reminder")]
impl ContinuousModel for Reminder {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.port() == "due" {
            step.push("out", record.changes().to_vec())?;
            return Ok(());
        }
        if self.fails {
            let soon = step.graph_time() + MINUTE;
            step.notify_at("due", "asked by a failed step", soon)
                .await?;
            return Err(Error::retryable("no answer"));
        }
        for change in record.changes() {
            match change.number("total") {
                Some(at) => {
                    let at = GraphTime::from_millis(at as u64);
                    step.notify_at("due", change.id(), at).await?;
                }
                None => step.withdraw_notice("due", change.id()).await?,
            }
        }
        Ok(())
    }
}

/// `orders`, `big-orders` as a [`Reminder`], and `email`.
async fn reminders() -> Host {
    let mut host = Host::new();
    host.source("orders", 100).await;
    host.add::<Reminder>("big-orders", 100);
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    host
}

/// `orders` sends an order that asks for its notice `after` the beginning.
async fn asks(host: &Host, order_id: &str, after: Duration) {
    let at = (BEGIN + after).as_millis();
    let pushed = host
        .script("orders")
        .push("out", order(order_id, at as i64))
        .await;
    pushed.expect("a push");
}

#[tokio::test(start_paused = true)]
async fn c10_a_notice_comes_as_a_record_when_its_time_comes() {
    let mut host = reminders().await;
    asks(&host, "7", 30 * MINUTE).await;
    sleep(29 * MINUTE).await;
    assert!(host.received("email").is_empty());
    sleep(MINUTE).await;
    assert_eq!(host.received("email"), ["7"]);
    // What the step sends has the Source Time of the notice: its due time.
    let record = &host.script("email").records()[0];
    let due = (BEGIN + 30 * MINUTE).as_millis();
    assert_eq!(record.source_time().as_millis(), due);
    assert_eq!(record.changes()[0].time(), Some(record.source_time()));
    let cause = record.id().cause().expect("a notice");
    assert_eq!(cause.component(), &id("big-orders"));
    assert_eq!(cause.port(), "due");
    sleep(100 * MINUTE).await;
    assert_eq!(host.received("email"), ["7"], "it comes once");
    host.no_event().await;
}

/// The mark of the record says it, and not the name of the port.
#[tokio::test(start_paused = true)]
async fn c10_only_a_notice_is_marked_as_one() {
    let host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("1").await.expect("a push");
    sleep(2 * MINUTE).await;
    let records = model.records();
    let marks = records.iter().map(|r| (r.port(), r.is_notice()));
    assert_eq!(marks.collect::<Vec<_>>(), [("in", false), ("due", true)]);
}

#[tokio::test(start_paused = true)]
async fn c10_a_a_notice_for_a_time_that_has_passed_comes_at_once() {
    let host = reminders().await;
    let at = BEGIN.as_millis() as i64 - 500_000;
    let before = host.runner.graph_time();
    let pushed = host.script("orders").push("out", order("7", at)).await;
    pushed.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["7"]);
    let passed = host.runner.graph_time().as_millis() - before.as_millis();
    assert!(passed <= 1, "{passed} ms");
}

#[tokio::test(start_paused = true)]
async fn c10_b_a_notice_that_a_load_asks_for_comes_after_the_load() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.begins("history").await;
    let many = (0..250).map(|n| order(&n.to_string(), 1));
    host.script("history").provide(many);
    let model = host.script("big-orders");
    model.notify("due", "look", Duration::ZERO);
    host.add_with::<ScriptedModel>("big-orders", 100, json!({"notices": ["due"]}), |plan| {
        plan.start = Start::FromProvider(id("history"));
    });
    host.connect("big-orders", "orders");
    // The load takes a while, and the notice is due already.
    let end = host.script("history").hold(Hook::DataEnd);
    host.begins("big-orders").await;
    end.entered().await.expect("the end of the data");
    sleep(MINUTE).await;
    assert_eq!(host.flow_of("big-orders").doing, Doing::Loads);
    let steps = model.records();
    assert!(steps.len() >= 2);
    assert!(steps.iter().all(|record| record.port() == "in"));
    end.release();
    quiet().await;
    let records = model.records();
    assert_eq!(records.len(), steps.len() + 1);
    let last = records.last().expect("a record");
    assert_eq!((last.port(), last.changes()[0].id()), ("due", "look"));
    assert!(!last.is_starting_data());
}

/// The join waits for the sender of the notices as for any sender that lags. The
/// owner has not said that it shall not.
#[tokio::test(start_paused = true)]
async fn c5_c10_a_join_with_a_window_waits_for_a_notice_too() {
    for (window, waits) in [(0, false), (50, true)] {
        let host = Host::with_notices(Duration::from_millis(window)).await;
        host.push("1").await.expect("a push");
        sleep(Duration::from_millis(40)).await;
        assert_eq!(host.received("email").is_empty(), waits, "{window}");
        sleep(Duration::from_millis(20)).await;
        assert_eq!(host.received("email"), ["1"], "{window}");
        assert_eq!(host.script("big-orders").count(Hook::Step), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn c10_d_the_notices_survive_a_stop_a_failure_and_an_object_that_keeps_the_data() {
    let mut host = reminders().await;
    asks(&host, "7", MINUTE).await;
    quiet().await;
    host.stop("big-orders").await;
    // It falls due while the component is stopped.
    sleep(2 * MINUTE).await;
    assert!(host.received("email").is_empty());
    host.start("big-orders").await;
    assert_eq!(host.received("email"), ["7"]);

    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    model.fail_step(1, Error::retryable("no answer"));
    host.push("2").await.expect("a push");
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    host.build("big-orders", true);
    host.start("big-orders").await;
    assert_eq!(host.received("email"), ["1", "2"]);
    sleep(MINUTE).await;
    assert_eq!(host.received("email"), ["1", "2", "look"]);
}

#[tokio::test(start_paused = true)]
async fn c10_d_the_notices_go_when_the_component_begins_again() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    host.stop("big-orders").await;
    host.build("big-orders", false);
    host.start("big-orders").await;
    sleep(2 * MINUTE).await;
    assert_eq!(host.received("email"), ["1"]);

    // B7: also when it begins again because its sender did.
    model.notify("due", "look", MINUTE);
    host.push("2").await.expect("a push");
    quiet().await;
    host.stop("orders").await;
    host.build("orders", false);
    host.start("orders").await;
    sleep(2 * MINUTE).await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.push("3").await.expect("a push");
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c10_d_a_failed_step_asks_for_nothing() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    let empty = |plan: &mut ComponentPlan| plan.start = Start::Empty;
    host.add_with::<Reminder>("big-orders", 100, json!({"fails": true}), empty);
    host.connect("big-orders", "orders");
    host.begins("big-orders").await;
    host.reaction("email", "big-orders").await;
    asks(&host, "7", 3 * MINUTE).await;
    host.failure("big-orders").await;
    host.fail("big-orders").await;
    host.settings("big-orders", json!({"fails": false}));
    host.build("big-orders", true);
    host.start("big-orders").await;
    sleep(5 * MINUTE).await;
    assert_eq!(host.received("email"), ["7"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c10_e_a_notice_that_a_step_withdrew_may_still_come_once() {
    let host = reminders().await;
    asks(&host, "7", MINUTE).await;
    asks(&host, "8", MINUTE).await;
    quiet().await;
    // In time: it never comes.
    let withdrawn = host.script("orders").push("out", Change::delete("8")).await;
    withdrawn.expect("a push");
    quiet().await;
    // Too late: the notice is due when the component works again, and the order goes
    // first, for it has the earlier Source Time.
    host.command("big-orders", Command::Stop);
    sleep(2 * MINUTE).await;
    let deleted = Change::delete("7").at(SourceTime::from_millis(1));
    let pushed = host.script("orders").push("out", deleted).await;
    pushed.expect("a push");
    host.command("big-orders", Command::Start);
    sleep(MINUTE).await;
    assert_eq!(host.received("email"), ["7"]);
}

#[tokio::test(start_paused = true)]
async fn c10_c6_two_notices_that_are_due_at_once_are_two_steps() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "a", MINUTE);
    model.notify("due", "b", MINUTE);
    model.notify("due", "c", MINUTE / 2);
    host.push("1").await.expect("a push");
    quiet().await;
    // None is sent before there is room, however long a step takes.
    let gate = model.hold_step();
    sleep(MINUTE / 2).await;
    gate.entered().await.expect("the step for `c`");
    sleep(MINUTE).await;
    assert_eq!(model.count(Hook::Step), 2);
    gate.release();
    quiet().await;
    assert_eq!(host.received("email"), ["1", "c", "a", "b"]);
    assert_eq!(model.count(Hook::Step), 4);
    host.no_event().await;
}

/// Two notices are due, and the orders that go before them have earlier Source
/// Times: the second notice waits in the list until there is room.
#[tokio::test(start_paused = true)]
async fn c10_s3_a_component_never_loses_its_place_at_its_own_notices() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "a", MINUTE);
    model.notify("due", "b", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    host.command("big-orders", Command::Stop);
    sleep(2 * MINUTE).await;
    for (id, time) in [("2", 1), ("3", 2), ("4", 3)] {
        host.push_at("orders", id, time).await;
    }
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "3", "4", "a", "b"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c10_s5_a_notice_whose_step_failed_comes_again() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    model.fail_step(1, Error::retryable("no answer"));
    sleep(MINUTE).await;
    let failure = host.failure("big-orders").await;
    assert!(matches!(&failure, Failure::Step { record, .. } if record.port() == "due"));
    host.fail("big-orders").await;
    host.start("big-orders").await;
    let calls = model.calls().into_iter();
    let steps: Vec<Record> = calls.filter_map(|call| call.record().cloned()).collect();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[1], steps[2]);
    assert_eq!(host.received("email"), ["1", "look"]);
}

#[tokio::test(start_paused = true)]
async fn c10_s1_a_notice_that_is_due_while_the_component_waits_or_is_off_comes_later() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "a", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    host.stop("orders").await;
    sleep(2 * MINUTE).await;
    assert_eq!(host.flow_of("big-orders").doing, Doing::Waits);
    assert_eq!(host.received("email"), ["1"]);
    host.start("orders").await;
    assert_eq!(host.received("email"), ["1", "a"]);

    model.notify("due", "b", MINUTE);
    host.push("2").await.expect("a push");
    quiet().await;
    host.command("big-orders", Command::Stop);
    sleep(2 * MINUTE).await;
    assert_eq!(host.received("email"), ["1", "a", "2"]);
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "a", "2", "b"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c10_f2_a_notice_that_is_due_in_a_drain_comes_after_it() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    let gate = model.hold_step();
    host.push("2").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.command("big-orders", Command::Drain);
    sleep(2 * MINUTE).await;
    gate.release();
    quiet().await;
    assert_eq!(host.flow_of("big-orders").doing, Doing::Stopped);
    assert_eq!(host.received("email"), ["1", "2"]);
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "look"]);
    host.no_event().await;
}

/// The sender of the notices has nothing to finish, so a drain switches it off at once.
#[tokio::test(start_paused = true)]
async fn c10_f2_a_stop_ends_the_drain_of_a_component_with_notices() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    let model = host.script("big-orders");
    model.notify("due", "look", MINUTE);
    host.push("1").await.expect("a push");
    quiet().await;
    let gate = model.hold_step();
    host.push("2").await.expect("a push");
    gate.entered().await.expect("the step has begun");
    host.command("big-orders", Command::Drain);
    host.command("big-orders", Command::Stop);
    assert_eq!(host.flow_of("big-orders").doing, Doing::Stopped);
    sleep(2 * MINUTE).await;
    assert_eq!(host.received("email"), ["1"]);
    host.command("big-orders", Command::Start);
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "look"]);
    host.no_event().await;
}

/// What begins, begins with the sender of the notices; what ends, ends with the
/// reader. So nothing of the runner's own sender can be seen in the flow.
#[tokio::test(start_paused = true)]
async fn c10_g1_the_component_never_waits_for_the_sender_of_its_notices() {
    let mut host = Host::with_notices(Duration::ZERO).await;
    // `orders` is 0, `big-orders` is 1, and the sender of its notices is 2.
    let (reader, sender) = (Place(1), Place(2));
    let mut seen = Vec::new();
    while host.observed.try_recv().is_ok() {}
    for round in 0..3 {
        host.push("1").await.expect("a push");
        host.command("big-orders", [Command::Stop, Command::Drain][round % 2]);
        quiet().await;
        host.command("big-orders", Command::Start);
        quiet().await;
        host.stop("big-orders").await;
        host.build("big-orders", round == 1);
        host.start("big-orders").await;
        host.runner.pauses(&id("big-orders")).expect("a pause");
        host.gets_back("big-orders").await;
        host.start("big-orders").await;
        while let Ok(action) = host.observed.try_recv() {
            seen.push(action);
        }
    }
    let held = |action: &Observed| *action == Observed::Hold(reader);
    assert!(!seen.iter().any(held), "{seen:?}");
    let mut pairs = 0;
    for pair in seen.windows(2) {
        match pair {
            [Observed::Command(first, Command::Start), Observed::Command(second, _)] => {
                assert_eq!((*first, *second), (sender, reader));
                pairs += 1;
            }
            [Observed::Command(first, _), Observed::Command(second, Command::Stop | Command::Drain)] =>
            {
                assert_eq!((*first, *second), (reader, sender));
                pairs += 1;
            }
            _ => {}
        }
    }
    assert_eq!(pairs, 6);
    let running = seen.iter().filter_map(|action| match action {
        Observed::Changed {
            component, report, ..
        } if report.lifecycle == Lifecycle::Running => Some(*component),
        _ => None,
    });
    let running: Vec<Place> = running.collect();
    assert_eq!(running, [[sender, reader]; 6].concat());
    let stopping = seen.iter().filter_map(|action| match action {
        Observed::Changed {
            component, report, ..
        } if matches!(report.lifecycle, Lifecycle::Stopping { .. }) => Some(*component),
        _ => None,
    });
    let stopping: Vec<Place> = stopping.collect();
    assert_eq!(stopping, [[reader, sender]; 3].concat());
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn c9_c10_the_actions_for_notices_replay_and_go_with_their_component() {
    let mut host = Host::with_notices(Duration::from_millis(20)).await;
    let model = host.script("big-orders");
    model.keep(Keep::Count);
    model.notify("due", "a", MINUTE);
    host.push("1").await.expect("a push");
    sleep(2 * MINUTE).await;
    assert_eq!(model.count(Hook::Step), 2);
    // `email` has the fourth place: the sender of the notices is the third.
    let kinds = replays(&mut host, &["orders", "big-orders"]);
    assert!(kinds.contains("Create"));

    host.stop("email").await;
    host.leaves("email").await;
    host.runner.remove(&id("email")).expect("removed");
    host.stop("big-orders").await;
    host.leaves("big-orders").await;
    host.runner.remove(&id("big-orders")).expect("removed");
    let mut removed = Vec::new();
    while let Ok(action) = host.observed.try_recv() {
        if let Observed::Removed(place) = action {
            removed.push(place);
        }
    }
    assert_eq!(removed, [Place(3), Place(1), Place(2)]);
    // `orders` has no reader left, and the places can be used again.
    host.reaction("email", "orders").await;
    host.pushes(["2"]).await;
    quiet().await;
    assert_eq!(host.received("email").last().map(String::as_str), Some("2"));
}

/// C1: a user names an input `due`, as the component names its port of notices. The
/// two come through one name, and a record says which it is.
#[tokio::test(start_paused = true)]
async fn c1_c10_an_input_can_have_the_name_of_a_port_of_notices() {
    let mut host = Host::new();
    host.source("orders", 100).await;
    host.source("late-orders", 100).await;
    let settings = json!({"inputs": ["in", "due"], "notices": ["due"]});
    host.add_with::<ScriptedModel>("big-orders", 100, settings, |plan| {
        plan.start = Start::Empty;
    });
    host.connect("big-orders", "orders");
    host.connect_to("big-orders", "due", "late-orders");
    let due_reads = |sender: &str| Input {
        in_port: "due".to_owned(),
        ..host.input("big-orders", sender)
    };
    let (late, all) = (due_reads("late-orders"), due_reads("orders"));
    let refused = host.runner.connect(&all);
    assert!(matches!(refused, Err(RunnerError::HasASender { .. })));
    host.runner.disconnect(&late).expect("that of the input");
    host.runner.connect(&late).expect("it is free again");
    host.begins("big-orders").await;
    host.script("big-orders").notify("due", "look", MINUTE);
    host.push("7").await.expect("a push");
    quiet().await;
    host.push_at("late-orders", "8", BEGIN.as_millis()).await;
    sleep(2 * MINUTE).await;
    let records = host.script("big-orders").records();
    let what = records
        .iter()
        .map(|r| (r.port(), r.is_notice(), r.changes()[0].id()));
    let expected = [
        ("in", false, "7"),
        ("due", false, "8"),
        ("due", true, "look"),
    ];
    assert_eq!(what.collect::<Vec<_>>(), expected);
    host.no_event().await;
}
