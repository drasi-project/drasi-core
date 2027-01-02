// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checks of `checks/processes.rs` and `run/process.rs`, on the same example as a logged graph.

use std::collections::BTreeSet;

use drasi_contracts::contract::graph_side::{position, record, record_id};
use drasi_test_graph::prelude::{Record, RecordId, SourceTime};

use super::*;
use crate::{
    graphs::{BUILDING_COMFORT, HIGH_RISK_CONTAINERS},
    run::Ended,
    script::How,
};

const LOGGED: Graph = Graph {
    is_logged: true,
    ..EXAMPLE
};

const COMFORT: Graph = Graph {
    is_logged: true,
    ..BUILDING_COMFORT
};

const AND_AN_EMPTY_READER: Graph = Graph {
    is_logged: true,
    ..HIGH_RISK_CONTAINERS
};

/// The configuration, the switch and the revision.
#[tokio::test]
async fn lg5_what_the_next_process_has_not_kept_is_found() {
    let mut run = after_in(&LOGGED, &[]).await;
    let (revision, before) = run.processes.configuration.clone().expect("one");
    holds(run.line(&change(BIG_ORDERS, Edit::Live)).await);
    let (_, now) = run.processes.configuration.clone().expect("one");
    run.processes.configuration = Some((revision + 1, before));
    finds("LG5, unit 5", run.line(&Line::NextProcess).await);
    run.processes.configuration = Some((revision, now));
    finds("LG5, unit 5", run.line(&Line::NextProcess).await);

    let off = Line::Switch(EMAIL, Flow::Off);
    let mut run = after_in(&LOGGED, &[off]).await;
    run.flow[EMAIL] = Flow::On;
    run.processes.unanswered.switch = Some((EMAIL, Flow::On));
    finds("LG5, G3", run.has_a_switch_of_the_user().await);
}

#[tokio::test]
async fn l3_an_accepted_push_that_is_gone_is_found() {
    let lines = [push(0..1), Line::Rest, push(1..2)];
    let mut run = after_in(&LOGGED, &lines).await;
    *run.since.pushed.entry(ORDERS).or_default() += 1;
    finds("L3, A16", run.line(&Line::NextProcess).await);
}

#[tokio::test]
async fn lg2_a_component_that_has_lost_its_place_is_found() {
    let mut run = after_in(&LOGGED, &[push(0..1), Line::Rest]).await;
    let before = run.before.as_mut().expect("a rest");
    let big_orders = before.metrics[BIG_ORDERS].as_mut();
    big_orders.expect("its metrics").inputs[0].position = Some(99);
    finds("L4, LG2, LG4", run.line(&Line::NextProcess).await);
}

#[tokio::test]
async fn lg4_a_failure_from_an_earlier_process_is_found() {
    let run = after_in(&LOGGED, &[Line::NextProcess]).await;
    let mut seen = holds(run.look().await);
    holds(run.no_failure_is_from_before(&seen));
    let email = seen.infos[EMAIL].as_mut();
    email.expect("email").state = LifecycleState::Failed;
    finds("LG4, LG6", run.no_failure_is_from_before(&seen));
}

/// A memory graph keeps nothing for it.
#[tokio::test]
async fn lg4_a_process_that_does_not_begin_is_found() {
    let mut run = after(&[]).await;
    finds("LG4, P13", run.line(&Line::NextProcess).await);
}

/// The push is the first write after the rest. Its answer is lost, and the graph has it or not.
#[tokio::test]
async fn a16_a_push_without_an_answer_is_in_the_graph_once() {
    for is_stored in [false, true] {
        let crash = Line::Crash {
            write: 1,
            is_stored,
        };
        let lines = [Line::Rest, crash, push(1..2), Line::Rest];
        let mut run = after_in(&LOGGED, &lines).await;
        let lost = run.reached.0.get("a push whose answer was lost");
        assert_eq!(lost.is_some(), is_stored);
        holds(run.end().await);
    }
}

/// The last record that `email` got, as a call of its present object.
fn last_of_email(calls: &[Call]) -> Call {
    let mut its = calls.iter().filter(|call| call.component == "email");
    let last = its.clone().rfind(|call| call.record().is_some());
    let object = its.rfind(|call| call.hook == Hook::Build);
    Call {
        object: object.expect("an object").object,
        ..last.expect("a record").clone()
    }
}

/// After an end in order no reader takes a record again. After a crash it may be the last one.
#[tokio::test]
async fn s5_a_record_that_comes_again_without_a_crash_or_as_another_one_is_found() {
    let lines = [push(0..1), Line::Rest, Line::NextProcess];
    let mut run = after_in(&LOGGED, &lines).await;
    run.lens = calls(|calls| {
        calls.push(last_of_email(calls));
    });
    finds("C2, C6, C9", run.after_each_line());
    run.processes.ended[0].is_crash = true;
    holds(run.after_each_line());
    run.lens = calls(|calls| {
        let mut again = last_of_email(calls);
        let was = again.record().expect("a record");
        let other = vec![Change::insert(Node::new("Item", "another"))];
        let at = SourceTime::from_millis(1);
        again.with = With::Record(record(was.id().clone(), was.port(), other, at));
        calls.push(again);
    });
    finds("A16, S5", run.after_each_line());
}

/// Its start in the next process is no new beginning, so the numbers have no gap there.
#[tokio::test]
async fn l3_a_record_that_an_empty_reader_lost_with_the_process_is_found() {
    let push = |row| Line::Push {
        source: 2,
        writes: vec![Write::Put(row)],
        apart: false,
    };
    let lines = [push(1), Line::Rest, Line::NextProcess, push(2), push(3)];
    holds(
        after_in(&AND_AN_EMPTY_READER, &lines)
            .await
            .line(&Line::Rest)
            .await,
    );
    let mut run = after_in(&AND_AN_EMPTY_READER, &lines).await;
    run.lens = calls(|calls| {
        let is_its = |call: &Call| call.component == "discord-alerts";
        let start = calls
            .iter()
            .rposition(|it| is_its(it) && it.hook == Hook::Start);
        let mut later = start.expect("a start")..calls.len();
        let first = later.find(|at| is_its(&calls[*at]) && calls[*at].record().is_some());
        if let Some(first) = first {
            calls.remove(first);
        }
    });
    finds("C2, C6, C9", run.line(&Line::Rest).await);
}

/// `building-comfort-level-calc` was too slow, and a person has started it. `console-log`, which
/// starts empty, takes one more record of `floor-alert` and begins again then (S1, B7), so the one
/// that it has not read is not for it. When it has begun again, each one is.
#[tokio::test]
async fn b7_an_empty_reader_that_begins_again_later_than_the_start_above_it_loses_nothing() {
    let mut run = after_in(&COMFORT, &[]).await;
    let [floor_alert, building_alert] = [(); 2].map(|()| ComponentId::generate());
    let call = |component: &str, hook, with| Call {
        component: component.into(),
        hook,
        object: 1,
        with,
        succeeded: true,
    };
    let starts = |component: &str| call(component, Hook::Start, With::Nothing);
    let gets = |of: &ComponentId, name: &str, epoch, number| {
        let id = record_id(of.clone(), "out", position(epoch, number), None);
        let rows = vec![Change::insert(Node::new("Item", "1"))];
        let record = record(id, name, rows, SourceTime::from_millis(1));
        call("console-log", Hook::Step, With::Record(record))
    };
    let floor = |number| gets(&floor_alert, "floor-alert", 1, number);
    let building = |epoch| gets(&building_alert, "building-alert", epoch, 1);
    let calc = "building-comfort-level-calc";
    let checks = |run: &Run, later: Vec<Call>| {
        let mut calls = vec![
            starts("console-log"),
            starts(calc),
            building(1),
            starts(calc),
        ];
        calls.extend(later);
        run.each_record_comes_once_and_in_order(&calls)
    };
    let missing = "C2, C6, C9";
    holds(checks(&run, vec![floor(5), floor(7), floor(8)]));
    holds(checks(&run, vec![floor(5), building(2), floor(7)]));
    finds(missing, checks(&run, vec![floor(5), floor(7), floor(9)]));
    finds(missing, checks(&run, vec![building(2), floor(5), floor(7)]));
    // A rest came between the start and the number 5.
    run.rests = vec![4];
    finds(missing, checks(&run, vec![floor(5), floor(7)]));
    holds(checks(&run, vec![floor(5), floor(6)]));
}

/// `big-orders` sends the record `number` for the record `cause` of `orders`.
#[tokio::test]
async fn l4_a_record_that_a_model_takes_twice_or_for_nothing_is_found() {
    let run = after(&[]).await;
    let (orders, big_orders) = (ComponentId::generate(), ComponentId::generate());
    let sent = |number: u64, cause: u64| -> Call {
        let cause = record_id(orders.clone(), "out", position(1, cause), None);
        let id: RecordId = record_id(big_orders.clone(), "out", position(1, number), Some(cause));
        let rows = vec![Change::insert(Node::new("Item", "1"))];
        let record: Record = record(id, "big-orders", rows, SourceTime::from_millis(1));
        Call {
            component: "email".into(),
            hook: Hook::Step,
            object: 1,
            with: With::Record(record),
            succeeded: true,
        }
    };
    let checks = |calls: [(u64, u64); 3]| {
        let calls = calls.map(|(number, cause)| sent(number, cause));
        run.each_record_of_a_model_has_its_own_cause(&calls)
    };
    holds(checks([(1, 1), (2, 2), (3, 3)]));
    // Nobody saw the record 2, so nothing is known of it. It comes again with the same cause.
    holds(checks([(1, 1), (3, 3), (3, 3)]));
    finds("C6, C9, L1, L4", checks([(1, 1), (2, 1), (3, 2)]));
    finds("C6, C9, L1, L4", checks([(1, 1), (2, 3), (3, 4)]));
    finds("C6, C9, L4", checks([(1, 1), (2, 2), (2, 3)]));
}

/// What a removed component has left is erased by the next process, under its name and its ID. When
/// that fails, the component that comes again waits for the retry, and its object is not forgotten.
#[tokio::test]
async fn p10_what_a_new_process_could_not_erase_is_found_by_its_other_name() {
    let lines = [
        Line::Save(1),
        Line::Rest,
        Line::Fail(ORDERS, Hook::Initialize, Fails::ForGood),
        Line::NextProcess,
        Line::Rest,
        Line::Fail(ORDERS, Hook::Dispose, Fails::Panics),
        Line::Crash {
            write: 1,
            is_stored: false,
        },
        change(ORDERS, Edit::Remove),
        Line::Rest,
    ];
    let mut run = after_in(&LOGGED, &lines).await;
    assert!(holds(run.look().await).is_kept("orders"));
    assert!(holds(run.info(ORDERS).await).is_none());
    assert!(!holds(run.waits_for_its_name(ORDERS).await));
    holds(run.line(&Line::Apply(1)).await);
    holds(run.settles().await);
    assert!(holds(run.waits_for_its_name(ORDERS).await));
    holds(run.line(&Line::Rest).await);
    assert!(!holds(run.waits_for_its_name(ORDERS).await));
}

/// `big-orders` could not be built in this process, so it has no object when it is removed. The graph
/// builds one that only erases what it left (P10).
#[tokio::test]
async fn p10_an_object_that_is_built_to_erase_is_told_so() {
    let lines = [
        push(0..1),
        Line::Rest,
        Line::Fail(BIG_ORDERS, Hook::Initialize, Fails::ForGood),
        Line::NextProcess,
        Line::Rest,
        Line::Define(vec![(BIG_ORDERS, Edit::Another)]),
    ];
    let mut run = after_in(&LOGGED, &lines).await;
    holds(run.line(&Line::Rest).await);
}

/// The process ends while a change that is all or nothing is open, which adds another `email`. The next
/// one puts the change back, and builds an object that only erases what that `email` has left. It can do
/// so also when a snapshot has brought the first `email` back. So that one is told to keep, and the
/// object beside it to erase (P10).
#[tokio::test]
async fn p10_what_a_put_back_took_out_is_erased_by_an_object_of_its_own() {
    let whole = How {
        all_or_nothing: Some(5_000),
        ..How::default()
    };
    let edits = vec![(EMAIL, Edit::Add), (BIG_ORDERS, Edit::Kept)];
    let lines = [
        Line::Save(1),
        change(EMAIL, Edit::Remove),
        Line::Rest,
        // The change waits for this step.
        Line::Hold(BIG_ORDERS),
        push(0..1),
        Line::With(whole, Box::new(Line::Change(edits))),
        Line::NextProcess,
        Line::Apply(1),
        Line::Rest,
    ];
    let run = after_in(&LOGGED, &lines).await;
    let calls = run.calls();
    let erases = (0..calls.len()).filter(|at| {
        let call = &calls[*at];
        call.component == "email" && call.with == With::Dispose(Data::Erase)
    });
    let is_its_own = erases.map(|at| run.is_built_to_erase(&calls, EMAIL, at));
    // The first one has left by itself.
    assert_eq!(is_its_own.collect::<Vec<_>>(), [false, true]);
}

/// `orders` leaves, another one comes, and a snapshot brings the first one back before it has left. So
/// it stays with its data, and sends on in its epoch. What is erased is the other one.
#[tokio::test]
async fn c9_a_sender_that_never_left_goes_on_in_its_epoch() {
    for fails in [Fails::ForGood, Fails::Panics] {
        let lines = [
            push(0..1),
            Line::Rest,
            Line::Save(1),
            Line::Fail(ORDERS, Hook::Stop, fails),
            change(ORDERS, Edit::Remove),
            change(ORDERS, Edit::Add),
            Line::Apply(1),
            Line::NextProcess,
            Line::Rest,
            push(1..2),
            Line::Rest,
        ];
        after_in(&LOGGED, &lines).await;
    }
}

/// A change that is all or nothing is applied, and the process ends before the run has looked at it. In
/// the next one `big-orders` cannot be built, so it has no object. That is no fault of the change, which
/// had ended, and the next rest asks each object for its settings (unit 20).
#[tokio::test]
async fn u20_what_fails_in_the_next_process_is_no_part_of_an_applied_change() {
    let mut run = after_in(&LOGGED, &[]).await;
    let gate = run.script(BIG_ORDERS).hold_step();
    let lines = [
        push(0..1),
        Line::Fail(BIG_ORDERS, Hook::Initialize, Fails::ForGood),
        // The object that runs takes the setting, after its step.
        all_or_nothing::whole(change(BIG_ORDERS, Edit::Live)),
    ];
    for line in &lines {
        holds(run.line(line).await);
    }
    gate.release();
    run.test.settled().await.expect("the change is applied");
    let at = run.calls().len();
    let answer = run.test.restart().await;
    answer.expect_err("`big-orders` cannot be built");
    run.processes.ended.push(Ended {
        line: 0,
        writes: 0,
        is_crash: false,
        at,
        until: run.calls().len(),
        named: BTreeSet::new(),
        left: BTreeSet::new(),
    });
    holds(run.looks_at_the_open_change().await);
    let times = run
        .reached
        .0
        .get("an all-or-nothing change that is applied");
    assert_eq!(times, Some(&1));
}
