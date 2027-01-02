// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Each check of `snapshots.rs`, and each that the snapshots changed, can fail. The same lines go
//! through two runs on `orders` -> `big-orders` -> `email`. A real rest finds nothing in the first,
//! and the second sees the graph through a lens that makes one thing wrong, which the rest finds.

mod all_or_nothing;
mod processes;
mod stops;

use drasi_lib::{
    graph::LifecycleState,
    status::{Fix, Flow, Problem},
};
use drasi_test_graph::{
    prelude::{Change, ComponentId, Data, Node},
    Call, Hook, With,
};

use crate::{
    graphs::{Graph, Models, GETTING_STARTED},
    run::{Checked, Lens, Return, Run, Seen, Snapshots},
    script::{Edit, Fails, Line, Write, ROWS},
};

const ORDERS: usize = 0;
const BIG_ORDERS: usize = 1;
const EMAIL: usize = 2;

const EXAMPLE: Graph = Graph {
    name: "the example",
    models: Models::Scripted,
    components: &crate::graphs::EXAMPLE,
    ..GETTING_STARTED
};

const WITH_A_QUERY: Graph = Graph {
    models: Models::Queries,
    ..EXAMPLE
};

const SETTINGS: &str = "unit 16, 17, 50";
const IDS: &str = "unit 10, 24, 25";
const ITS_OBJECT: &str = "P5, UF4, choice 37";
const DATA: &str = "P10, G6, unit 13";
const SLOW: &str = "S3, S5, G9";
const OWED: &str = "UF5, G9";
const CAUSE: &str = "P13, W2, W3";

/// What the test expects, or the finding.
fn holds<T>(checked: Checked<T>) -> T {
    checked.unwrap_or_else(|finding| panic!("{}: {}", finding.rule, finding.read))
}

#[track_caller]
fn finds(rule: &str, checked: Checked) {
    let found = checked.expect_err("the check finds it");
    assert_eq!(found.rule, rule, "{}", found.read);
}

/// The run after these lines. Nothing is found.
async fn after(lines: &[Line]) -> Run<'static> {
    after_in(&EXAMPLE, lines).await
}

async fn after_in(graph: &'static Graph, lines: &[Line]) -> Run<'static> {
    let mut run = holds(Run::begin(graph).await);
    for line in lines {
        holds(run.line(line).await);
    }
    run
}

fn calls(wrong: fn(&mut Vec<Call>)) -> Lens {
    Lens {
        calls: Some(wrong),
        seen: None,
    }
}

fn seen(wrong: fn(&mut Seen)) -> Lens {
    Lens {
        calls: None,
        seen: Some(wrong),
    }
}

/// A rest after these lines finds nothing, and through the lens it finds this.
async fn a_rest_finds(lines: &[Line], lens: Lens, rule: &str) {
    holds(after(lines).await.line(&Line::Rest).await);
    let mut run = after(lines).await;
    run.lens = lens;
    let found = run.line(&Line::Rest).await;
    let found = found.expect_err(&format!("{rule} after {lines:?}"));
    assert_eq!(found.rule, rule, "{}", found.read);
}

fn change(component: usize, edit: Edit) -> Line {
    Line::Change(vec![(component, edit)])
}

fn another(component: usize) -> Line {
    Line::Define(vec![(component, Edit::Another)])
}

fn push(rows: std::ops::Range<usize>) -> Line {
    Line::Push {
        source: ORDERS,
        writes: rows.map(Write::Put).collect(),
        apart: false,
    }
}

/// `big-orders` holds a step while `orders` sends more than the buffer has room for.
fn big_orders_is_too_slow(then: impl IntoIterator<Item = Line>) -> Vec<Line> {
    let mut lines = vec![
        Line::Hold(BIG_ORDERS),
        push(0..ROWS),
        Line::Release,
        Line::Rest,
    ];
    lines.extend(then);
    lines
}

// -----------------------------------------------------------------
// The settings, the IDs and the kinds.
// -----------------------------------------------------------------

#[tokio::test]
async fn u17_an_object_that_has_not_its_setting_is_found() {
    let lens = calls(|calls| {
        let took = calls
            .iter_mut()
            .filter(|it| it.hook == Hook::SettingsChanged);
        took.for_each(|it| it.succeeded = false);
    });
    a_rest_finds(&[change(BIG_ORDERS, Edit::Live)], lens, SETTINGS).await;
}

#[tokio::test]
async fn u25_another_configuration_after_a_snapshot_is_found() {
    let lines = [Line::Save(1), change(BIG_ORDERS, Edit::Setting), Line::Rest];
    let mut run = after(&lines).await;
    let now = holds(run.export().await);
    run.snapshots.saved.get_mut(&1).expect("the save").export = now;
    finds(IDS, run.line(&Line::Apply(1)).await);
}

#[tokio::test]
async fn u10_a_component_with_another_id_or_kind_is_found() {
    let id = seen(|seen| {
        let email = seen.infos[EMAIL].as_ref().map(|it| it.id.clone());
        let orders = seen.infos[ORDERS].as_mut();
        orders.expect("orders").id = email.expect("email");
    });
    let kind = seen(|seen| {
        let orders = seen.infos[ORDERS].as_mut();
        orders.expect("orders").kind = Some("test.source/scripted".into());
    });
    for lens in [id, kind] {
        a_rest_finds(&[another(ORDERS)], lens, IDS).await;
    }
}

/// The run compares the entry with what it has sent, and not only the graph with the entry.
#[tokio::test]
async fn u10_an_entry_with_another_id_or_kind_than_it_was_sent_is_found() {
    let live = change(EMAIL, Edit::Live);
    let mut run = after(&[]).await;
    run.settings[ORDERS].is_other = true;
    finds("unit 10", run.line(&live).await);

    let mut run = after(&[]).await;
    run.snapshots.ids[EMAIL] = run.snapshots.ids[ORDERS].clone();
    finds("unit 10", run.line(&live).await);

    // Another kind has an ID of its own.
    let run = after(&[another(ORDERS)]).await;
    let ids = run.snapshots.ids.clone();
    let edits = [(ORDERS, Edit::Another)];
    finds("unit 10", run.each_id_is_right(&ids, &edits, false));
}

// -----------------------------------------------------------------
// The object of a reader, and the data of each object.
// -----------------------------------------------------------------

/// Also when `orders` was away at a rest, when `big-orders` has not run since `orders` last came,
/// and when `orders` is away again.
#[tokio::test]
async fn p5_a_reader_with_a_new_object_is_found() {
    let lens = || {
        calls(|calls| {
            let built = calls.iter().find(|it| it.component == "big-orders");
            let mut another = built.expect("big-orders").clone();
            assert_eq!(another.hook, Hook::Build);
            another.object = 99;
            calls.push(another);
        })
    };
    let (remove, add) = (change(ORDERS, Edit::Remove), change(ORDERS, Edit::Add));
    let at_once = [remove.clone(), add.clone()];
    let later = [remove.clone(), Line::Rest, add.clone()];
    a_rest_finds(&at_once, lens(), ITS_OBJECT).await;
    a_rest_finds(&later, lens(), ITS_OBJECT).await;
    a_rest_finds(&[another(ORDERS)], lens(), ITS_OBJECT).await;
    let mut again = vec![Line::Stop(BIG_ORDERS)];
    again.extend(at_once.clone());
    again.push(Line::Rest);
    again.extend(at_once);
    a_rest_finds(&again, lens(), ITS_OBJECT).await;
    a_rest_finds(&[remove.clone(), add, remove], lens(), "P5").await;
}

fn tells(calls: &mut [Call], told: Data, wrong: Data) {
    let ends = calls.iter_mut().filter(|it| it.with == With::Dispose(told));
    ends.for_each(|it| it.with = With::Dispose(wrong));
}

/// A graph that never erases.
#[tokio::test]
async fn p10_a_removed_object_that_is_told_to_keep_is_found() {
    let lens = || calls(|calls| tells(calls, Data::Erase, Data::Keep));
    let remove = change(EMAIL, Edit::Remove);
    let comes_back = [Line::Save(1), remove.clone(), Line::Apply(1)];
    let after_another_object = [change(EMAIL, Edit::Kept), remove.clone()];
    a_rest_finds(&[remove], lens(), DATA).await;
    a_rest_finds(&[another(EMAIL)], lens(), DATA).await;
    a_rest_finds(&comes_back, lens(), DATA).await;
    a_rest_finds(&after_another_object, lens(), DATA).await;
}

#[tokio::test]
async fn p10_an_old_object_that_is_told_to_erase_is_found() {
    let lens = || calls(|calls| tells(calls, Data::Keep, Data::Erase));
    for edit in [Edit::Kept, Edit::Setting] {
        a_rest_finds(&[change(EMAIL, edit)], lens(), DATA).await;
    }
    let and_it_leaves = [change(EMAIL, Edit::Kept), change(EMAIL, Edit::Remove)];
    a_rest_finds(&and_it_leaves, lens(), DATA).await;
}

/// The `dispose` of the object for new settings fails, so it is there until a person retries that,
/// and the graph says so. One more that has no `dispose` is found all the same.
#[tokio::test]
async fn p10_an_object_beside_that_was_not_disposed_is_told() {
    let one_more = || {
        calls(|calls| {
            let built = calls.iter().position(|it| it.component == "big-orders");
            let built = built.expect("big-orders");
            let mut another = calls[built].clone();
            another.object = 99;
            calls.insert(built, another);
        })
    };
    let at_once = |edit| stops::at_once(change(BIG_ORDERS, edit));
    let fails = |hook, how| Line::Fail(BIG_ORDERS, hook, how);
    let is_damaged = [
        fails(Hook::Stop, Fails::Panics),
        at_once(Edit::Setting),
        Line::Save(1),
        fails(Hook::Dispose, Fails::CanPass),
        at_once(Edit::Remove),
        Line::Apply(1),
    ];
    a_rest_finds(&is_damaged, one_more(), DATA).await;
    for how in [Fails::ForGood, Fails::CanPass, Fails::Panics] {
        let cannot_be_built = [
            fails(Hook::Initialize, Fails::ForGood),
            fails(Hook::Dispose, how),
            change(BIG_ORDERS, Edit::Kept),
        ];
        a_rest_finds(&cannot_be_built, one_more(), DATA).await;
    }
}

#[tokio::test]
async fn p10_an_object_that_is_left_behind_is_found() {
    let lens = || calls(|calls| calls.retain(|it| it.hook != Hook::Dispose));
    let lines = [
        change(EMAIL, Edit::Remove),
        another(EMAIL),
        change(EMAIL, Edit::Kept),
    ];
    for line in lines {
        a_rest_finds(&[line], lens(), DATA).await;
    }
}

/// `big-orders` leaves with two objects. It is finding 32 only when the first one was told to erase,
/// and only for the end of these two.
#[tokio::test]
async fn p10_a_component_that_leaves_with_two_objects_and_never_erases_is_found() {
    let lines = [
        Line::Fail(BIG_ORDERS, Hook::Stop, Fails::ForGood),
        change(BIG_ORDERS, Edit::Kept),
        Line::Rest,
        change(BIG_ORDERS, Edit::Remove),
        Line::Retry(BIG_ORDERS),
    ];
    let mut run = after(&lines).await;
    finds("finding 32", run.line(&Line::Rest).await);
    let mut run = after(&lines).await;
    run.lens = calls(|calls| tells(calls, Data::Erase, Data::Keep));
    finds(DATA, run.line(&Line::Rest).await);

    // The two end as they should, and the next `big-orders` does not.
    let mut run = after(&lines).await;
    holds(run.settles().await);
    holds(run.line(&change(BIG_ORDERS, Edit::Add)).await);
    holds(run.line(&change(BIG_ORDERS, Edit::Remove)).await);
    run.lens = calls(|calls| {
        let ends = calls.iter_mut().filter(|it| it.hook == Hook::Dispose);
        let mut last = ends.rev();
        last.next().expect("the next one").with = With::Dispose(Data::Keep);
        last.next().expect("the last of the two").with = With::Dispose(Data::Erase);
    });
    finds(DATA, run.line(&Line::Rest).await);
}

// -----------------------------------------------------------------
// A component that is back.
// -----------------------------------------------------------------

/// `orders` sends, leaves, comes back with its ID by the snapshot, and sends again. With
/// `another`, another `orders` was there meanwhile.
fn orders_comes_back(another: bool) -> Vec<Line> {
    let mut lines = vec![push(1..2), Line::Rest, Line::Save(1)];
    lines.extend([change(ORDERS, Edit::Remove), Line::Rest]);
    if another {
        lines.extend([change(ORDERS, Edit::Add), Line::Rest]);
        lines.extend([push(2..3), Line::Rest]);
    }
    lines.extend([Line::Apply(1), Line::Rest, push(3..4)]);
    lines
}

#[tokio::test]
async fn c9_a_sender_that_sends_after_it_left_is_found() {
    let mut run = after(&orders_comes_back(true)).await;
    run.snapshots.returns.clear();
    finds("B7, A6", run.line(&Line::Rest).await);
}

/// The first `orders` still sends when the snapshot is sent that brings it back, because another one
/// comes first. Only a return from before that one is none.
#[test]
fn c9_a_return_counts_after_the_sender_that_came_between() {
    let (first, other) = (ComponentId::generate(), ComponentId::generate());
    let mut snapshots = Snapshots::default();
    snapshots.came_first.insert(other.clone(), 5);
    for (mark, is_back) in [(4, false), (5, true), (9, true), (10, false)] {
        let id = first.clone();
        snapshots.returns = vec![Return { id, mark }];
        assert_eq!(snapshots.is_back(&first, &other, 9), is_back, "{mark}");
    }
}

/// What `orders` sent before it left comes once more in place of what it sent after its return.
#[tokio::test]
async fn c9_a_sender_that_is_back_in_an_old_epoch_is_found() {
    for another in [true, false] {
        let lens = calls(|calls| {
            let sender = |call: &Call| {
                let record = call.record().filter(|it| !it.is_starting_data());
                record.map(|it| it.id().component().clone())
            };
            let first = calls.iter().position(|it| sender(it).is_some());
            let first = first.expect("a record before");
            let id = sender(&calls[first]);
            let last = calls.iter().rposition(|it| sender(it) == id);
            calls[last.expect("a record")] = calls[first].clone();
        });
        a_rest_finds(&orders_comes_back(another), lens, "C9, A6").await;
    }
}

/// The `stop` of `email` fails for the user, and for its removal too. So the snapshot brings it back
/// before it has left, and it stays as the user left it.
#[tokio::test]
async fn g3_p9_a_component_that_stayed_is_as_the_user_left_it() {
    let lines = [
        Line::Switch(EMAIL, Flow::Off),
        Line::Save(1),
        Line::Fail(EMAIL, Hook::Stop, Fails::ForGood),
        Line::Stop(EMAIL),
        Line::Fail(EMAIL, Hook::Stop, Fails::ForGood),
        change(EMAIL, Edit::Remove),
        Line::Apply(1),
    ];
    let runs = seen(|seen| {
        let email = seen.infos[EMAIL].as_mut();
        email.expect("email").state = LifecycleState::Running;
    });
    a_rest_finds(&lines, runs, CAUSE).await;
    let is_on = seen(|seen| seen.infos[EMAIL].as_mut().expect("email").flow = Flow::On);
    a_rest_finds(&lines, is_on, "G3").await;
}

/// One that has left is added again, so it is to run (`requestAdd`). Its switch is the user's: it
/// belongs to the ID, and only a command changes it.
#[tokio::test]
async fn g3_p9_a_component_that_has_left_is_to_run_with_its_switch() {
    let remove = change(BIG_ORDERS, Edit::Remove);
    let back = [
        Line::Switch(BIG_ORDERS, Flow::Off),
        Line::Stop(BIG_ORDERS),
        Line::Save(1),
        remove.clone(),
        Line::Rest,
        Line::Apply(1),
    ];
    let stands = seen(|seen| {
        let big_orders = seen.infos[BIG_ORDERS].as_mut();
        big_orders.expect("big-orders").state = LifecycleState::Stopped;
    });
    a_rest_finds(&back, stands, CAUSE).await;
    let at_once: Vec<_> = back
        .iter()
        .filter(|it| **it != Line::Rest)
        .cloned()
        .collect();
    a_rest_finds(&at_once, stands, CAUSE).await;
    let is_on = seen(|seen| {
        let big_orders = seen.infos[BIG_ORDERS].as_mut();
        big_orders.expect("big-orders").flow = Flow::On;
        let inputs = seen.metrics.iter_mut().flatten();
        let inputs = inputs.flat_map(|metrics| &mut metrics.inputs);
        inputs.for_each(|input| input.position = Some(0));
    });
    a_rest_finds(&back, is_on, "G3").await;

    let add = change(BIG_ORDERS, Edit::Add);
    let another_id = [Line::Switch(BIG_ORDERS, Flow::Off), remove, Line::Rest, add];
    let is_off = seen(|seen| seen.infos[BIG_ORDERS].as_mut().expect("big-orders").flow = Flow::Off);
    a_rest_finds(&another_id, is_off, "G3").await;
}

/// A query shows no call when it leaves. The removal of `email` is kept, and that holds nothing back,
/// so the query has left before the snapshot adds it again.
#[tokio::test]
async fn p9_a_query_that_has_left_is_to_run_while_a_removal_is_kept() {
    let lines = [
        Line::Fail(EMAIL, Hook::Stop, Fails::ForGood),
        change(EMAIL, Edit::Remove),
        Line::Rest,
        Line::Save(1),
        Line::Stop(BIG_ORDERS),
        change(BIG_ORDERS, Edit::Remove),
        Line::Apply(1),
    ];
    let mut run = after_in(&WITH_A_QUERY, &lines).await;
    holds(run.line(&Line::Rest).await);
    let mut run = after_in(&WITH_A_QUERY, &lines).await;
    run.lens = seen(|seen| {
        let big_orders = seen.infos[BIG_ORDERS].as_mut();
        big_orders.expect("big-orders").state = LifecycleState::Stopped;
    });
    finds(CAUSE, run.line(&Line::Rest).await);
}

/// Also when a rest came between, and with a drain.
#[tokio::test]
async fn g3_a_switch_that_does_not_stay_off_is_found() {
    let is_on = seen(|seen| {
        seen.infos[EMAIL].as_mut().expect("email").flow = Flow::On;
        let inputs = seen.metrics.iter_mut().flatten();
        let inputs = inputs.flat_map(|metrics| &mut metrics.inputs);
        inputs.for_each(|input| input.position = Some(0));
    });
    for off in [Flow::Off, Flow::Drain] {
        let lines = [
            Line::Save(1),
            Line::Switch(EMAIL, off),
            change(EMAIL, Edit::Remove),
            Line::Rest,
            Line::Apply(1),
        ];
        let at_once: Vec<_> = { lines.iter() }
            .filter(|it| **it != Line::Rest)
            .cloned()
            .collect();
        for lines in [&lines[..], &at_once] {
            a_rest_finds(lines, is_on, "G3").await;
        }
    }
}

/// A component that came back while the `stop` of its removal has failed waits for the retry.
#[tokio::test]
async fn p3_a_component_waits_for_its_own_removal() {
    let lines = [
        Line::Save(1),
        Line::Fail(ORDERS, Hook::Stop, Fails::ForGood),
        change(ORDERS, Edit::Remove),
    ];
    let mut run = after(&lines).await;
    holds(run.settles().await);
    holds(run.line(&Line::Apply(1)).await);
    holds(run.settles().await);
    assert!(holds(run.waits_for_its_name(ORDERS).await));
    assert!(!holds(run.waits_for_its_name(EMAIL).await));
    holds(run.line(&Line::Rest).await);
    assert!(!holds(run.waits_for_its_name(ORDERS).await));
}

// -----------------------------------------------------------------
// The error of a lost place.
// -----------------------------------------------------------------

/// UF5: an entry that is there already changes nothing, and neither does a sender that comes back
/// (P5). A live setting whose object cannot be built gives nothing new. So another failure takes
/// the place of the error for nothing.
#[tokio::test]
async fn uf5_an_error_that_is_gone_without_a_new_object_is_found() {
    let forgets = || {
        seen(|seen| {
            let causes = &mut seen.causes;
            let mut slow = causes
                .iter()
                .filter(|it| matches!(it.problem, Problem::TooSlow { .. }));
            let mut cause = slow.next().expect("it is too slow").clone();
            let other = Problem::CreationFailed { cause: "no".into() };
            (cause.problem, cause.fix) = (other, Fix::Retry);
            causes.retain(|it| !matches!(it.problem, Problem::TooSlow { .. }));
            causes.push(cause);
        })
    };
    let add = big_orders_is_too_slow([change(BIG_ORDERS, Edit::Add)]);
    a_rest_finds(&add, forgets(), SLOW).await;
    let back = [change(ORDERS, Edit::Remove), change(ORDERS, Edit::Add)];
    a_rest_finds(&big_orders_is_too_slow(back), forgets(), SLOW).await;
    let live = big_orders_is_too_slow([
        Line::Fail(BIG_ORDERS, Hook::Build, Fails::ForGood),
        change(BIG_ORDERS, Edit::Live),
    ]);
    a_rest_finds(&live, forgets(), SLOW).await;
}

/// The object for `setting: 1` could not be built, and the snapshot has the setting that its
/// object has. Nothing begins again, so the error stays. DrasiLib differs, and without its name in
/// `ends_with_a_snapshot` the check finds it.
#[tokio::test]
async fn uf5_an_error_that_is_gone_although_nothing_begins_again_is_found() {
    let mut lines = vec![Line::Save(1)];
    lines.extend(big_orders_is_too_slow([
        Line::Fail(BIG_ORDERS, Hook::Build, Fails::ForGood),
        change(BIG_ORDERS, Edit::Setting),
        Line::Rest,
        Line::Apply(1),
    ]));
    let mut run = after(&lines).await;
    let known = "finding u4_a_change_back_leaves_a_failed_component_as_it_is";
    finds(known, run.line(&Line::Rest).await);
    run.since.brought_back.clear();
    finds(SLOW, run.line(&Line::Rest).await);
}

/// The new object fails by itself, and the next start or retry must tell the lost place: what
/// `fix` asks for, and a start that does not follow the rest at once.
#[tokio::test]
async fn uf5_an_error_behind_another_failure_is_collected() {
    let owes = big_orders_is_too_slow([
        Line::Fail(BIG_ORDERS, Hook::Start, Fails::ForGood),
        change(BIG_ORDERS, Edit::Kept),
        Line::Rest,
    ]);
    let owes_nothing = [
        Line::Fail(BIG_ORDERS, Hook::Step, Fails::ForGood),
        push(1..2),
        Line::Rest,
    ];
    let requests = [
        vec![Line::Fix],
        vec![Line::Advance(1), Line::Start(BIG_ORDERS)],
        vec![Line::Advance(1), Line::Retry(BIG_ORDERS)],
    ];
    for request in requests {
        let mut run = after(&owes).await;
        assert!(run.owe_an_error.contains_key(&BIG_ORDERS));
        for line in &request {
            holds(run.line(line).await);
        }
        assert!(!run.owe_an_error.contains_key(&BIG_ORDERS));

        let mut run = after(&owes_nothing).await;
        run.owe_an_error.insert(BIG_ORDERS, run.calls().len());
        let (last, before) = request.split_last().expect("a request");
        for line in before {
            holds(run.line(line).await);
        }
        finds(OWED, run.line(last).await);
    }
}

/// Only a component above that begins again ends the error (B7). The new object of `orders` for
/// `keptSetting: 1` goes on with its data.
#[tokio::test]
async fn uf5_an_error_outlasts_a_new_object_that_keeps_the_data() {
    for (edit, ends_it) in [
        (Edit::Kept, false),
        (Edit::Setting, true),
        (Edit::Another, true),
    ] {
        let lines = big_orders_is_too_slow([
            Line::Fail(BIG_ORDERS, Hook::Start, Fails::ForGood),
            change(BIG_ORDERS, Edit::Kept),
            Line::Rest,
            Line::Define(vec![(ORDERS, edit)]),
            Line::Rest,
        ]);
        let mut run = after(&lines).await;
        let owes = holds(run.must_tell_its_error(BIG_ORDERS).await);
        assert_eq!(owes, !ends_it, "{edit:?}");
        holds(run.line(&Line::Start(BIG_ORDERS)).await);
        holds(run.line(&Line::Rest).await);
    }
}

// -----------------------------------------------------------------
// The states, and the end.
// -----------------------------------------------------------------

/// The creation of `orders` fails, and the clean-up of its half-built object too.
#[tokio::test]
async fn p13_creating_at_rest_without_its_cause_is_found() {
    let lines = [
        change(ORDERS, Edit::Remove),
        Line::Rest,
        Line::Fail(ORDERS, Hook::Initialize, Fails::ForGood),
        Line::Fail(ORDERS, Hook::Dispose, Fails::ForGood),
        change(ORDERS, Edit::Add),
    ];
    let without_a_cause = seen(|seen| {
        assert_eq!(seen.state(ORDERS), Some(LifecycleState::Creating));
        seen.causes.retain(|it| it.component != "orders");
    });
    a_rest_finds(&lines, without_a_cause, CAUSE).await;
    let with_another_fix = seen(|seen| {
        seen.causes.iter_mut().for_each(|it| it.fix = Fix::Start);
    });
    a_rest_finds(&lines, with_another_fix, CAUSE).await;
    let with_an_object_that_works = calls(|calls| {
        calls.retain(|it| it.hook != Hook::Dispose || it.succeeded);
        let last = calls.iter_mut().rfind(|it| it.hook == Hook::Initialize);
        last.expect("the creation").succeeded = true;
    });
    a_rest_finds(&lines, with_an_object_that_works, CAUSE).await;
}

/// P14, P8: `orders` has one `dispose` that succeeds, at the shutdown.
#[tokio::test]
async fn p14_an_object_without_its_one_end_is_found() {
    let lines = [
        Line::Fail(EMAIL, Hook::Dispose, Fails::ForGood),
        change(EMAIL, Edit::Remove),
        Line::Fix,
    ];
    holds(after(&lines).await.end().await);
    let without = calls(|calls| {
        calls.retain(|it| it.component != "orders" || it.with != With::Dispose(Data::Keep));
    });
    let twice = calls(|calls| {
        let end = |it: &&Call| it.component == "orders" && it.with == With::Dispose(Data::Keep);
        let again = calls.iter().find(end).cloned();
        calls.extend(again);
    });
    for lens in [without, twice] {
        let mut run = after(&lines).await;
        run.lens = lens;
        finds("P14", run.end().await);
    }
}

/// The first object gets this call after its `dispose`.
fn later(calls: &mut Vec<Call>, hook: Hook) {
    let mut ends = calls.iter().filter(|it| it.hook == Hook::Dispose);
    let mut again = ends.next().expect("the old one").clone();
    (again.hook, again.with) = (hook, With::Nothing);
    calls.push(again);
}

/// The end of its starting data after its `dispose` is finding 34, and any other call is not.
#[tokio::test]
async fn p3_an_object_that_is_used_after_its_end_is_found() {
    let lines = [change(ORDERS, Edit::Setting)];
    a_rest_finds(
        &lines,
        calls(|calls| later(calls, Hook::DataEnd)),
        "finding 34",
    )
    .await;
    let both = calls(|calls| {
        later(calls, Hook::DataEnd);
        later(calls, Hook::PresentState);
    });
    a_rest_finds(&lines, both, "P3").await;
}

/// Each component is in the configuration at the shutdown, so each keeps its data.
#[tokio::test]
async fn p10_an_object_that_erases_at_the_shutdown_is_found() {
    let mut run = after(&[]).await;
    run.lens = calls(|calls| tells(calls, Data::Keep, Data::Erase));
    finds("P10, P14", run.end().await);
}

/// Unit rule 50: the next object of `big-orders` cannot be built, and the old one goes on.
#[tokio::test]
async fn u50_an_old_object_that_reads_nothing_is_found() {
    let lines = [
        Line::Fail(BIG_ORDERS, Hook::Build, Fails::ForGood),
        change(BIG_ORDERS, Edit::Kept),
    ];
    let lens = seen(|seen| {
        let metrics = seen.metrics[BIG_ORDERS].as_mut();
        metrics.expect("big-orders").inputs[0].position = None;
    });
    a_rest_finds(&lines, lens, "G7, S1, G2").await;
}

#[tokio::test]
async fn s3_an_error_that_names_no_input_is_found() {
    let no_name = seen(|seen| {
        for cause in &mut seen.causes {
            if let Problem::TooSlow { inputs } = &mut cause.problem {
                inputs[0].port.clear();
            }
        }
    });
    a_rest_finds(&big_orders_is_too_slow([]), no_name, SLOW).await;
}

// -----------------------------------------------------------------
// The known ends, each as narrow as its finding.
// -----------------------------------------------------------------

/// The kit waits for the next `run` of a source that is gone. That is no answer of the graph.
#[tokio::test]
async fn s3_a_push_whose_source_is_gone_is_counted() {
    let mut run = after(&[change(ORDERS, Edit::Remove), Line::Rest]).await;
    tokio::time::pause();
    let order = Node::new("Item", "orders-1").set("id", "orders-1");
    let told = run.told(ORDERS, 1, Change::insert(order)).await;
    assert!(holds(told).is_err());
    let times = run.reached.0.get("a push whose source is gone");
    assert_eq!(times, Some(&1));
}

/// What a rest leaves out at a known finding, the checks of each line find there.
#[tokio::test]
async fn a6_a_known_finding_does_not_hide_a_record_that_came_twice() {
    let mut run = after(&[push(1..3), change(ORDERS, Edit::Setting)]).await;
    run.lens = calls(|calls| later(calls, Hook::DataEnd));
    let found = run.line(&Line::Rest).await.expect_err("finding 34");
    assert_eq!(run.counts(found).rule, "finding 34");
    run.lens = calls(|calls| {
        later(calls, Hook::DataEnd);
        let is_sent = |it: &&Call| it.record().is_some_and(|it| !it.is_starting_data());
        let again = calls.iter().find(is_sent).cloned();
        calls.extend(again);
    });
    let found = run.line(&Line::Rest).await.expect_err("finding 34");
    assert_eq!(run.counts(found).known(), None);
}

/// `orders` is switched off, so the new `big-orders` runs and has not loaded: it has no data that its
/// next object could go on with (G6).
#[tokio::test]
async fn g6_a_component_that_has_not_begun_has_nothing_to_keep() {
    let lines = [
        Line::Switch(ORDERS, Flow::Drain),
        Line::Define(vec![(ORDERS, Edit::Kept), (BIG_ORDERS, Edit::Another)]),
        Line::Rest,
        change(BIG_ORDERS, Edit::Kept),
        Line::Switch(ORDERS, Flow::On),
        Line::Rest,
    ];
    for _ in 0..8 {
        after(&lines).await;
    }
}

#[tokio::test]
async fn g6_a_kept_component_that_begins_again_is_found() {
    let lines = [push(0..1), Line::Rest, change(BIG_ORDERS, Edit::Kept)];
    let mut run = after(&lines).await;
    holds(run.settles().await);
    let mut seen = holds(run.look().await);
    holds(run.a_new_object_goes_on(&seen));
    let big_orders = seen.metrics[BIG_ORDERS].as_mut();
    big_orders.expect("its metrics").outputs[0].sent = 0;
    finds("G6, UF4", run.a_new_object_goes_on(&seen));
}

/// A change that names `email` with a live setting while it is not in the graph brings it in, with a
/// new object (UF4).
#[tokio::test]
async fn uf4_a_component_that_comes_with_a_live_setting_is_new() {
    let lines = [
        change(EMAIL, Edit::Remove),
        Line::Rest,
        Line::Change(vec![(BIG_ORDERS, Edit::Remove), (EMAIL, Edit::Live)]),
        Line::Rest,
    ];
    after(&lines).await;
}

/// `big-orders` was too slow. One change gives it a new object that could keep its data, and another
/// `orders`. So it begins again with that object, and its error is over (UF5, B7).
#[tokio::test]
async fn uf5_an_error_ends_with_a_new_object_and_another_sender() {
    let both = vec![(ORDERS, Edit::Another), (BIG_ORDERS, Edit::Kept)];
    let lines = big_orders_is_too_slow([Line::Define(both), Line::Rest]);
    after(&lines).await;
}

/// `big-orders` was too slow, and the `stop` of its object fails in a change, which is put back. It
/// asks a person for that now, and its failure still says that it was too slow (P8, P13). When the
/// graph forgets it, the check says so.
#[tokio::test]
async fn g9_a_lost_place_stays_behind_a_stop_that_failed() {
    let forgets = || {
        seen(|seen| {
            for cause in &mut seen.causes {
                if let Problem::Damaged { cause } | Problem::CleanUpFailed { cause } =
                    &mut cause.problem
                {
                    *cause = cause.replace("too slow", "");
                }
            }
        })
    };
    for how in [Fails::ForGood, Fails::Panics] {
        let put_back = all_or_nothing::whole(change(BIG_ORDERS, Edit::Kept));
        let lines = [Line::Fail(BIG_ORDERS, Hook::Stop, how), put_back];
        a_rest_finds(&big_orders_is_too_slow(lines), forgets(), SLOW).await;
    }
}

/// `big-orders` leaves with two objects, and the last one is told to keep (32). Two others had left
/// under its name before, and the second of them before it had an object. Those removals explain
/// nothing of this one, whether a rest has come since or not.
#[tokio::test]
async fn p10_an_earlier_removal_explains_no_later_object() {
    for with_a_rest in [true, false] {
        let mut run = after(&[Line::Save(1)]).await;
        let begins = run.script(BIG_ORDERS).hold(Hook::Initialize);
        holds(run.line(&another(BIG_ORDERS)).await);
        begins.entered().await.expect("the first one is built");
        holds(run.line(&another(BIG_ORDERS)).await);
        begins.release();
        match with_a_rest {
            true => holds(run.line(&Line::Rest).await),
            false => holds(run.settles().await),
        }
        let stops = run.script(BIG_ORDERS).hold(Hook::Stop);
        holds(run.line(&change(BIG_ORDERS, Edit::Kept)).await);
        stops.entered().await.expect("the exchange");
        holds(run.line(&Line::Apply(1)).await);
        stops.release();
        finds("finding 32", run.line(&Line::Rest).await);
    }
}

/// One more object of `big-orders` is built after the one that was told to erase, and is told to keep
/// (32). When another component has come under the name, no known finding explains that.
#[tokio::test]
async fn p10_an_object_after_the_one_that_erased_is_found() {
    let one_more = || {
        calls(|calls| {
            let mut mine = calls.iter().filter(|it| it.component == "big-orders");
            let build = mine.find(|it| it.hook == Hook::Build).cloned();
            let initialize = mine.find(|it| it.hook == Hook::Initialize).cloned();
            let mut dispose = mine.find(|it| it.hook == Hook::Dispose).cloned();
            if let Some(dispose) = &mut dispose {
                dispose.with = With::Dispose(Data::Keep);
            }
            let more = [build, initialize, dispose].into_iter().flatten();
            calls.extend(more.map(|call| Call { object: 99, ..call }));
        })
    };
    let removed = change(BIG_ORDERS, Edit::Remove);
    a_rest_finds(&[Line::Rest, removed.clone()], one_more(), "finding 32").await;
    let and_another = [removed.clone(), change(BIG_ORDERS, Edit::Add), removed];
    a_rest_finds(&and_another, one_more(), DATA).await;
}

/// `big-orders` leaves while its new object is half built. The old one is the last one that has
/// worked, so it erases, and no rule says what the other one is told (P10).
#[tokio::test]
async fn p10_a_half_built_object_is_not_the_end_of_a_component() {
    for cut in [false, true] {
        let mut run = after(&[push(0..1), Line::Rest]).await;
        let gate = run.script(BIG_ORDERS).hold(Hook::Initialize);
        holds(run.line(&change(BIG_ORDERS, Edit::Kept)).await);
        gate.entered().await.expect("it is built");
        holds(run.line(&change(BIG_ORDERS, Edit::Remove)).await);
        if cut {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        gate.release();
        let found = run.line(&Line::Rest).await;
        let rule = found.as_ref().err().map(|found| found.rule);
        assert!(matches!(rule, None | Some("finding 32")), "{rule:?}");
    }
}
