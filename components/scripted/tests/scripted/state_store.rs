// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A scripted state store is a store as any other, and fails, ends its process and
//! waits where the script says.

use std::{pin::pin, sync::Arc, task::Poll};

use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    graph::StateStore,
    interface::*,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    ComponentId,
};
use drasi_scripted_components::{Script, ScriptedStateStore, Scripts};
use futures_util::poll;
use shared_tests::graph_log;

type Log = Arc<dyn GraphLog>;

fn scripted() -> (Script, ScriptedStateStore) {
    let disk = Scripts::new().script("disk");
    let store = ScriptedStateStore::new(&disk);
    (disk, store)
}

/// A store that has lost writes in a crash, in a graph of its own.
async fn after_a_loss() -> (Script, ScriptedStateStore) {
    let (disk, store) = scripted();
    let log = open(&store).await;
    disk.hold_stored();
    write(&log, 1).await;
    disk.crash_at_write(1);
    assert!(log.write(step(2)).await.is_err());
    disk.restart();
    assert_eq!(open(&store).await.stored_through(), 0);
    // The answer that nobody waited for is still held.
    let log = open(&store).await;
    write(&log, 1).await;
    let waits = poll!(pin!(log.stored(1))).is_pending();
    assert!(waits);
    disk.restart();
    (disk, store)
}

/// The set of tests that every store passes, on a store without a line, and on one
/// that has lost writes in a crash.
macro_rules! every_store {
    ($($test:ident)*) => {
        $(mod $test {
            use super::*;

            #[tokio::test]
            async fn new() {
                graph_log::$test(&scripted().1).await;
            }

            #[tokio::test]
            async fn after_a_loss() {
                graph_log::$test(&super::after_a_loss().await.1).await;
            }
        })*
    };
}

every_store! {
    a_log_has_one_owner
    each_part_is_apart
    a_write_is_one_step
    writes_go_in_the_order_of_their_numbers
    the_store_tells_how_far_it_is
    a_step_reads_its_own_changes
    a_restart_finds_every_write
    an_erasure_takes_one_component
    a_write_that_is_cut_is_whole
}

#[tokio::test]
async fn the_promise_of_the_store_survives_the_process_of_the_script() {
    let survives = StorageDurability::LOCAL_PROCESS_RESTART;
    graph_log::the_log_says_what_its_promise_survives(&scripted().1, survives).await;
}

#[tokio::test]
async fn a_failed_write_ends_the_log() {
    let (disk, store) = scripted();
    graph_log::a_failed_write_ends_the_log(&store, || disk.fail_write(1)).await;
}

/// What a host gives DrasiLib is a [`StateStore`]. It has the logs of the store, and nothing
/// else.
#[tokio::test]
async fn the_state_store_gives_its_logs() {
    let (disk, store) = scripted();
    let store: Arc<dyn StateStore> = Arc::new(store);
    let id = ComponentId::predictable([("component", "big-orders")]);
    let indexes = store.create_indexes("shop", &id).await;
    assert_eq!(indexes.err(), Some(IndexError::NotSupported));
    let logs = store.graph_log_store().expect("it can keep a log");
    let log = logs.open_log("shop").await.expect("the log opens");
    write(&log, 1).await;
    assert_eq!(disk.writes(), 1);
}

/// The set of every store again, with a store that is behind until somebody waits.
#[tokio::test]
async fn a_store_that_is_behind_tells_how_far_it_is() {
    let (disk, store) = scripted();
    disk.hold_stored().release();
    graph_log::the_store_tells_how_far_it_is(&store).await;
}

async fn open(store: &ScriptedStateStore) -> Log {
    store.open_log("shop").await.expect("the log opens")
}

/// Sets the key `last` to the number of the write.
fn step(number: u64) -> GraphWrite {
    GraphWrite {
        number,
        session: None,
        changes: vec![LogChange::Put {
            part: LogPart::Flow,
            key: b"last".to_vec(),
            value: number.to_be_bytes().to_vec(),
        }],
    }
}

async fn write(log: &Log, number: u64) {
    log.write(step(number)).await.expect("a write");
}

/// The number of the last write whose change is there.
async fn last(log: &Log) -> u64 {
    let last = log.get(&LogPart::Flow, b"last").await.expect("a read");
    last.map_or(0, |last| {
        u64::from_be_bytes(last.try_into().expect("a number"))
    })
}

fn order() -> ElementReference {
    ElementReference::new("orders", "1")
}

async fn set_order(indexes: &IndexSet, time: u64) -> Result<(), IndexError> {
    let order = Element::Node {
        metadata: ElementMetadata {
            reference: order(),
            labels: Arc::from([Arc::from("Order")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::default(),
    };
    indexes.element_index.set_element(&order, &vec![0]).await
}

async fn time_of_order(indexes: &IndexSet) -> Option<u64> {
    let order = indexes.element_index.get_element(&order()).await;
    order.expect("a read").map(|order| order.effective_from())
}

fn has_ended<T>(result: Result<T, GraphLogError>) -> bool {
    matches!(result, Err(GraphLogError::Closed(why)) if why == "the process has ended")
}

#[tokio::test]
async fn a_failed_write_applies_nothing_and_its_log_takes_no_more() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    disk.fail_write(2);
    write(&log, 1).await;
    let failed = log.write(step(2)).await;
    assert!(
        matches!(failed, Err(GraphLogError::NotApplied(_))),
        "{failed:?}"
    );
    let next = log.write(step(2)).await;
    assert!(
        matches!(&next, Err(GraphLogError::Closed(why)) if why.contains("lets this write fail")),
        "{next:?}"
    );
    assert_eq!((last(&log).await, disk.writes()), (1, 1));
    assert!(!disk.crashed());

    drop(log);
    let log = open(&store).await;
    assert_eq!(log.stored_through(), 1);
    write(&log, 2).await;
    assert_eq!((last(&log).await, disk.writes()), (2, 2));
}

#[tokio::test]
async fn a_crash_leaves_the_writes_until_it_and_a_new_log_finds_them() {
    for n in 1..=4 {
        for has_the_write in [false, true] {
            let (disk, store) = scripted();
            let left = if has_the_write {
                disk.crash_after_write(n);
                n
            } else {
                disk.crash_at_write(n);
                n - 1
            };
            let log = open(&store).await;
            for number in 1..n {
                write(&log, number).await;
            }
            assert!(!disk.crashed());
            let cut = log.write(step(n)).await.expect_err("a crash");
            assert!(matches!(cut, GraphLogError::Unknown(_)), "{cut:?}");
            assert!(cut.to_string().contains("the process has ended"), "{cut}");
            assert!(disk.crashed());
            assert!(has_ended(store.open_log("shop").await));

            // The owner of the old log is still there, and does not count.
            disk.restart();
            assert!(!disk.crashed());
            let new = open(&store).await;
            assert_eq!(new.stored_through(), left);
            assert_eq!((last(&new).await, disk.writes()), (left, left));
            write(&new, left + 1).await;
            assert_eq!(disk.writes(), left + 1);
        }
    }
}

#[tokio::test]
async fn no_call_of_a_process_that_ended_does_anything() {
    let (disk, store) = scripted();
    let orders = ComponentId::generate();
    let old = open(&store).await;
    let old_indexes = old.indexes(&orders).await.expect("the indexes");
    let old_session = &old_indexes.session_control;
    old_session.begin().await.expect("a session");
    set_order(&old_indexes, 1).await.expect("in the session");
    write(&old, 1).await;
    disk.crash_after_write(1);
    assert!(old.write(step(2)).await.is_err());

    let is_dead = async || {
        assert!(has_ended(old.write(step(3)).await));
        assert!(has_ended(old.get(&LogPart::Flow, b"last").await));
        assert!(has_ended(old.scan(&LogPart::Flow, b"", None, 1).await));
        assert!(has_ended(old.indexes(&orders).await));
        assert!(has_ended(old.close().await));
        assert!(set_order(&old_indexes, 9).await.is_err());
        assert!(old_indexes.future_queue.peek_due_time().await.is_err());
        assert!(old_session.begin().await.is_err());
        assert!(old_session.commit().await.is_err());
        old_session.rollback().expect("nothing is left to undo");
        // Nobody heard the second write. What the store has said stays true.
        assert_eq!(old.stored_through(), 1);
        assert_eq!(old.stored(1).await.expect("it is stored"), 1);
        assert!(has_ended(old.stored(2).await));
    };
    is_dead().await;

    disk.restart();
    let new = open(&store).await;
    let indexes = new.indexes(&orders).await.expect("the indexes");
    assert_eq!(time_of_order(&indexes).await, None, "rolled back");
    let session = SessionGuard::begin(indexes.session_control.clone()).await;
    let session = session.expect("a session");
    set_order(&indexes, 3).await.expect("in the session");
    is_dead().await;
    let mut third = step(3);
    third.session = Some(orders);
    new.write(third).await.expect("the step");
    drop(session);
    assert_eq!(time_of_order(&indexes).await, Some(3));
}

#[tokio::test]
async fn a_held_write_is_applied_whole_when_its_gate_opens() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    let gate = disk.hold_write();
    let mut first = pin!(log.write(step(1)));
    let mut second = pin!(log.write(step(2)));
    assert!(poll!(first.as_mut()).is_pending());
    gate.entered().await.expect("the write is at the gate");
    assert!(poll!(second.as_mut()).is_pending(), "it does not pass");
    assert_eq!((last(&log).await, disk.writes()), (0, 0));

    gate.release();
    assert!(poll!(second.as_mut()).is_pending(), "not before the first");
    first.await.expect("the first");
    assert_eq!((last(&log).await, disk.writes()), (1, 1));
    second.await.expect("the second");
    assert_eq!((last(&log).await, disk.writes()), (2, 2));
}

#[tokio::test]
async fn the_store_is_behind_while_its_answer_is_held() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    write(&log, 1).await;
    let gate = disk.hold_stored();
    write(&log, 2).await;
    let mut stored = pin!(log.stored(2));
    assert!(poll!(stored.as_mut()).is_pending());
    gate.entered().await.expect("the answer is at the gate");
    write(&log, 3).await;
    assert_eq!((last(&log).await, disk.writes()), (3, 3));
    assert_eq!(log.stored(1).await.expect("said before"), 1);
    let not_written = log.stored(4).await;
    assert!(matches!(not_written, Err(GraphLogError::NotWritten(4))));
    assert_eq!(log.stored_through(), 1);

    gate.release();
    assert_eq!(stored.await.expect("the store has it"), 2);
    assert_eq!(log.stored_through(), 2, "the third came after the wait");
    assert_eq!(log.stored(3).await.expect("the store has it"), 3);
    // Without another line it is not behind any more.
    write(&log, 4).await;
    assert_eq!(log.stored_through(), 4);
}

#[tokio::test]
async fn two_holds_are_for_one_after_the_other() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    let (one, two) = (disk.hold_write(), disk.hold_write());
    one.release();
    write(&log, 1).await;
    let mut second = pin!(log.write(step(2)));
    assert!(poll!(second.as_mut()).is_pending());
    // A line that comes now is for the write after the one that waits.
    let three = disk.hold_write();
    two.release();
    second.await.expect("the second");
    let mut third = pin!(log.write(step(3)));
    assert!(poll!(third.as_mut()).is_pending());
    three.release();
    third.await.expect("the third");

    let (one, two) = (disk.hold_stored(), disk.hold_stored());
    write(&log, 4).await;
    one.release();
    assert_eq!(log.stored(4).await.expect("the store has it"), 4);
    write(&log, 5).await;
    let mut stored = pin!(log.stored(5));
    assert!(poll!(stored.as_mut()).is_pending());
    two.release();
    assert_eq!(stored.await.expect("the store has it"), 5);
}

#[tokio::test]
async fn a_held_write_can_be_the_one_that_fails_or_crashes() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    let gate = disk.hold_write();
    disk.fail_write(1);
    disk.crash_at_write(2);
    {
        let mut first = pin!(log.write(step(1)));
        assert!(poll!(first.as_mut()).is_pending());
        gate.release();
        let failed = first.await;
        assert!(matches!(failed, Err(GraphLogError::NotApplied(_))));
    }
    drop(log);

    let log = open(&store).await;
    let gate = disk.hold_write();
    let mut first = pin!(log.write(step(1)));
    let mut second = pin!(log.write(step(2)));
    assert!(poll!(first.as_mut()).is_pending());
    assert!(poll!(second.as_mut()).is_pending());
    assert!(!disk.crashed());
    gate.release();
    assert!(matches!(first.await, Err(GraphLogError::Unknown(_))));
    assert!(disk.crashed());
    assert!(has_ended(second.await));
    assert_eq!(disk.writes(), 0);
}

#[tokio::test]
async fn the_end_of_the_process_ends_what_waits_at_a_gate() {
    let (disk, store) = scripted();
    let old = open(&store).await;
    disk.hold_write();
    disk.hold_stored();
    disk.fail_write(2);
    let mut held = pin!(old.write(step(1)));
    assert!(poll!(held.as_mut()).is_pending());
    disk.restart();

    // The old write is not even told yet, and is over with its line.
    let new = open(&store).await;
    let failed = new.write(step(1)).await;
    assert!(matches!(failed, Err(GraphLogError::NotApplied(_))));
    // Nobody has opened its gate.
    assert!(poll!(held.as_mut()).map(has_ended) == Poll::Ready(true));
    drop(new);
    let new = open(&store).await;
    write(&new, 1).await;
    let mut stored = pin!(new.stored(1));
    assert!(poll!(stored.as_mut()).is_pending());
    disk.crash_at_write(1);
    assert!(new.write(step(2)).await.is_err());
    assert!(poll!(stored.as_mut()).map(has_ended) == Poll::Ready(true));
    assert_eq!((old.stored_through(), new.stored_through()), (0, 0));

    disk.restart();
    let new = open(&store).await;
    assert_eq!(
        new.stored_through(),
        0,
        "the store never said that it has it"
    );
    write(&new, 1).await;
    assert_eq!(new.stored_through(), 1, "the line of the answer is over");
}

#[tokio::test]
async fn only_a_write_that_is_decided_is_counted() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    disk.crash_at_write(2);
    let refused = log.write(step(7)).await;
    assert!(refused.is_err_and(|error| error.is_refusal()));
    let mut no_session = step(1);
    no_session.session = Some(ComponentId::generate());
    let refused = log.write(no_session).await;
    assert!(refused.is_err_and(|error| error.is_refusal()));

    let gate = disk.hold_write();
    {
        let mut cut = pin!(log.write(step(1)));
        assert!(poll!(cut.as_mut()).is_pending());
    }
    assert_eq!((last(&log).await, disk.writes()), (0, 0));
    // It is the next write again, so it has the same gate.
    let mut again = pin!(log.write(step(1)));
    assert!(poll!(again.as_mut()).is_pending());
    gate.release();
    again.await.expect("the first");
    assert!(!disk.crashed());
    assert!(log.write(step(2)).await.is_err());
    assert_eq!((disk.crashed(), disk.writes()), (true, 1));
}

#[tokio::test]
async fn a_store_that_is_made_again_from_its_script_has_the_same_logs() {
    let (disk, store) = scripted();
    write(&open(&store).await, 1).await;
    drop(store);
    let scripts = Scripts::new();
    let other = ScriptedStateStore::new(&scripts.script("disk"));
    assert_eq!(open(&other).await.stored_through(), 0);
    let again = ScriptedStateStore::new(&disk);
    assert_eq!(open(&again).await.stored_through(), 1);
    assert_eq!(disk.writes(), 1);
}

/// Writes a step of this component: the time is in its bytes and in its index.
async fn write_order(log: &Log, component: &ComponentId, number: u64) {
    let indexes = log.indexes(component).await.expect("the indexes");
    let session = SessionGuard::begin(indexes.session_control.clone()).await;
    let _session = session.expect("a session");
    let set = set_order(&indexes, number).await;
    set.expect("in the session");
    let mut write = step(number);
    write.session = Some(component.clone());
    log.write(write).await.expect("the step");
}

/// The last write in the flow and the last one in the index.
async fn seen(log: &Log, component: &ComponentId) -> (u64, Option<u64>) {
    let indexes = log.indexes(component).await.expect("the indexes");
    (last(log).await, time_of_order(&indexes).await)
}

#[tokio::test]
async fn a_crash_loses_what_the_store_has_not_called_stored() {
    let (disk, store) = scripted();
    let orders = ComponentId::generate();
    let log = open(&store).await;
    write_order(&log, &orders, 1).await;
    disk.hold_stored();
    for number in 2..=4 {
        write_order(&log, &orders, number).await;
    }
    assert_eq!((log.stored_through(), disk.writes()), (1, 4));
    assert_eq!(seen(&log, &orders).await, (4, Some(4)));
    disk.crash_at_write(1);
    assert!(log.write(step(5)).await.is_err());

    disk.restart();
    let log = open(&store).await;
    assert_eq!(log.stored_through(), 1);
    assert_eq!(seen(&log, &orders).await, (1, Some(1)));
    let lost = log.write(step(5)).await;
    assert!(matches!(
        lost,
        Err(GraphLogError::OutOfOrder { given: 5, next: 2 })
    ));
    write_order(&log, &orders, 2).await;
    assert_eq!(seen(&log, &orders).await, (2, Some(2)));
    assert_eq!(disk.writes(), 5, "a lost write was applied too");
}

#[tokio::test]
async fn a_crash_keeps_what_an_answer_has_called_stored() {
    let (disk, store) = scripted();
    let orders = ComponentId::generate();
    let log = open(&store).await;
    let (first, _second) = (disk.hold_stored(), disk.hold_stored());
    write_order(&log, &orders, 1).await;
    write_order(&log, &orders, 2).await;
    first.release();
    assert_eq!(log.stored(1).await.expect("the store has it"), 2);
    write_order(&log, &orders, 3).await;
    write_order(&log, &orders, 4).await;
    assert_eq!(log.stored_through(), 2);

    disk.restart();
    let log = open(&store).await;
    assert_eq!(log.stored_through(), 2);
    assert_eq!(seen(&log, &orders).await, (2, Some(2)));
}

#[tokio::test]
async fn a_crash_after_a_write_has_every_write_before_it() {
    let (disk, store) = scripted();
    let orders = ComponentId::generate();
    let log = open(&store).await;
    let other = store.open_log("office").await.expect("another log");
    disk.hold_stored();
    write(&other, 1).await;
    write_order(&log, &orders, 1).await;
    write_order(&log, &orders, 2).await;
    disk.crash_after_write(1);
    assert!(log.write(step(3)).await.is_err());
    assert_eq!(log.stored_through(), 0, "nobody heard it");

    disk.restart();
    let log = open(&store).await;
    assert_eq!(log.stored_through(), 3);
    assert_eq!(seen(&log, &orders).await, (3, Some(2)));
    let other = store.open_log("office").await.expect("another log");
    assert_eq!(other.stored_through(), 0, "each log has its own line");
}

#[tokio::test]
async fn an_opening_in_the_same_process_loses_nothing() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    disk.hold_stored();
    write(&log, 1).await;
    drop(log);
    assert_eq!(open(&store).await.stored_through(), 1);
    disk.restart();
    assert_eq!(open(&store).await.stored_through(), 1);
}

/// What every index has, read without a change.
async fn picture(indexes: &IndexSet) -> String {
    let results = &indexes.result_index;
    let key = ResultKey::InputHash(1);
    let value = results.get(&key, &ResultOwner::Function(1)).await;
    let mut set = Vec::new();
    let mut from = None;
    while let Some((value, count)) = results.get_next(7, from).await.expect("a read") {
        set.push((value, count));
        from = Some(value);
    }
    let old = indexes.archive_index.get_element_as_at(&order(), 1).await;
    let old = old.expect("a read").map(|order| order.effective_from());
    let sequence = results.sequence().await;
    let time = time_of_order(indexes).await;
    let due = indexes.future_queue.peek_due_time().await;
    format!("{value:?} {set:?} {old:?} {sequence:?} {time:?} {due:?}")
}

#[tokio::test]
async fn what_a_crash_leaves_has_every_kind_of_change_of_an_index() {
    let (disk, store) = scripted();
    let (orders, erased) = (ComponentId::generate(), ComponentId::generate());
    let log = open(&store).await;
    write_order(&log, &erased, 1).await;
    let indexes = log.indexes(&orders).await.expect("the indexes");
    let (results, queue) = (&indexes.result_index, &indexes.future_queue);
    let control = &indexes.session_control;

    // A step that is rolled back is in no write.
    control.begin().await.expect("a session");
    set_order(&indexes, 9).await.expect("in the session");
    queue
        .push(PushType::Always, 9, 9, &order(), 9, 1)
        .await
        .expect("in the session");
    control.rollback().expect("the end of the session");

    control.begin().await.expect("a session");
    set_order(&indexes, 1).await.expect("in the session");
    set_order(&indexes, 2).await.expect("in the session");
    let time = |timestamp| Some(ValueAccumulator::TimeMarker { timestamp });
    let set = results.set(ResultKey::InputHash(1), ResultOwner::Function(1), time(4));
    set.await.expect("in the session");
    for (value, count) in [(1.0, 1), (2.0, 3), (1.0, -1)] {
        let counted = results.increment_value_count(7, f64::into(value), count);
        counted.await.expect("in the session");
    }
    results
        .apply_sequence(5, "change")
        .await
        .expect("in the session");
    // Twelve that are due at one moment, each at its own place in the query, and two
    // that are removed again.
    for place in 0..14 {
        let element = ElementReference::new("orders", &place.to_string());
        let pushed = queue.push(PushType::Always, place, 1, &element, 0, 50);
        pushed.await.expect("in the session");
    }
    queue.remove(12, 1).await.expect("in the session");
    queue.remove(13, 1).await.expect("in the session");
    let mut write = step(2);
    write.session = Some(orders.clone());
    log.write(write).await.expect("the step");

    // What is rolled back changes the order in which the queue gives them.
    control.begin().await.expect("a session");
    for _ in 0..8 {
        queue.pop().await.expect("in the session");
    }
    control.rollback().expect("the end of the session");
    control.begin().await.expect("a session");
    let mut popped = Vec::new();
    for _ in 0..5 {
        popped.extend(queue.pop().await.expect("in the session"));
    }
    let mut write = step(3);
    write.session = Some(orders.clone());
    write.changes.push(LogChange::Erase(erased.clone()));
    log.write(write).await.expect("the step");
    let before = picture(&indexes).await;

    disk.hold_stored();
    control.begin().await.expect("a session");
    indexes
        .element_index
        .delete_element(&order())
        .await
        .expect("in the session");
    AccumulatorIndex::clear(&**results)
        .await
        .expect("in the session");
    FutureQueue::clear(&**queue).await.expect("in the session");
    let mut write = step(4);
    write.session = Some(orders.clone());
    log.write(write).await.expect("the step");
    assert_ne!(picture(&indexes).await, before);

    disk.restart();
    let log = open(&store).await;
    let indexes = log.indexes(&orders).await.expect("the indexes");
    assert_eq!(picture(&indexes).await, before);
    assert_eq!(seen(&log, &erased).await, (3, None));
    // The others are still there, at their places.
    let queue = &indexes.future_queue;
    indexes.session_control.begin().await.expect("a session");
    let left = (0..12).filter(|place| {
        let is_it = |entry: &FutureElementRef| *entry.element_ref.element_id == *place.to_string();
        !popped.iter().any(is_it)
    });
    let left: Vec<usize> = left.collect();
    assert_eq!(left.len(), 7);
    for place in left {
        assert_eq!(queue.peek_due_time().await.expect("a read"), Some(50));
        queue.remove(place, 1).await.expect("in the session");
    }
    assert_eq!(queue.peek_due_time().await.expect("a read"), None);
}

#[tokio::test]
async fn the_change_of_an_index_that_the_script_names_fails_alone() {
    let (disk, store) = scripted();
    let log = open(&store).await;
    let orders = ComponentId::predictable([("name", "orders")]);
    let indexes = log.indexes(&orders).await.expect("the indexes");
    // A setting is no change.
    disk.fail_index_change(2);
    indexes.element_index.set_joins(&[]).await.expect("joins");
    let session = &indexes.session_control;
    session.begin().await.expect("a session");
    set_order(&indexes, 1).await.expect("the first change");
    let failed = set_order(&indexes, 2).await.expect_err("the second change");
    assert!(failed
        .to_string()
        .contains("lets this change of an index fail"));
    let read = indexes.element_index.get_element(&order()).await;
    let read = read.expect("a read").expect("the order");
    assert_eq!(read.effective_from(), 1);
    set_order(&indexes, 3).await.expect("the third change");
    // A `pop` is a change too, and a read is none.
    disk.fail_index_change(1);
    let queue = &indexes.future_queue;
    queue.peek_due_time().await.expect("a read");
    assert!(queue.pop().await.is_err());
    assert!(queue.pop().await.is_ok());
    session.rollback().expect("a rollback");
    // The log goes on.
    write(&log, 1).await;
}
