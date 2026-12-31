// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The indexes of the components in the database of the graph.

use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{PushType, ResultKey, ResultOwner, SessionGuard},
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, TimestampBound,
        TimestampRange,
    },
};
use futures::{FutureExt, StreamExt};

use super::*;
use crate::RocksDbMemoryBudget;

const SET: u64 = 7;

fn archived(root: &Path) -> RocksDbGraphLog {
    let budget = RocksDbMemoryBudget::from_total_budget_bytes(crate::testing::BUDGET_BYTES);
    let options = RocksIndexOptions::new(true, false, budget.expect("a budget"));
    RocksDbGraphLog::open(root, GRAPH.to_owned(), options).expect("the log opens")
}

async fn indexes(log: &dyn GraphLog, component: &ComponentId) -> IndexSet {
    log.indexes(component).await.expect("the indexes")
}

async fn begin(indexes: &IndexSet) -> SessionGuard {
    let begun = SessionGuard::begin(indexes.session_control.clone()).await;
    begun.expect("a session begins")
}

fn reference(id: &str) -> ElementReference {
    ElementReference::new("orders", id)
}

fn total() -> (ResultKey, ResultOwner) {
    (ResultKey::InputHash(1), ResultOwner::Function(1))
}

/// Writes a number to every column family of the indexes: a relation from `a` to `b`,
/// an accumulator, a number of a set, the sequence and due work.
async fn set_all(indexes: &IndexSet, number: u64) {
    let relation = Element::Relation {
        metadata: ElementMetadata {
            reference: reference("a-b"),
            labels: Arc::from([Arc::from("LEADS_TO")]),
            effective_from: number,
        },
        in_node: reference("a"),
        out_node: reference("b"),
        properties: ElementPropertyMap::default(),
    };
    let set = indexes.element_index.set_element(&relation, &vec![0]).await;
    set.expect("a relation");
    let results = &indexes.result_index;
    let (key, owner) = total();
    let value = ValueAccumulator::TimeMarker { timestamp: number };
    let set = results.set(key, owner, Some(value));
    set.await.expect("an accumulator");
    if let Some((old, _)) = results.get_next(SET, None).await.expect("a read") {
        let removed = results.increment_value_count(SET, old, -1);
        removed.await.expect("the old number");
    }
    let added = results.increment_value_count(SET, (number as f64).into(), 1);
    added.await.expect("a number of a set");
    let applied = results.apply_sequence(number, "change");
    applied.await.expect("the sequence");
    let order = reference("a");
    let push = &indexes.future_queue;
    let pushed = push.push(PushType::Overwrite, 1, 1, &order, 0, number);
    pushed.await.expect("due work");
}

/// The number, checked to be the same in every column family. 0: nothing is there.
async fn number_of(indexes: &IndexSet) -> u64 {
    let elements = &indexes.element_index;
    let time = |element: Option<Arc<Element>>| element.map_or(0, |it| it.effective_from());
    let element = elements.get_element(&reference("a-b")).await;
    let number = time(element.expect("a read"));

    let (a, b) = (reference("a"), reference("b"));
    for found in [
        elements.get_slot_elements(0).await,
        elements.get_slot_elements_by_inbound(0, &a).await,
        elements.get_slot_elements_by_outbound(0, &b).await,
    ] {
        let found: Vec<_> = found.expect("a read").collect().await;
        let mut found = found.into_iter().map(|it| time(Some(it.expect("one"))));
        assert_eq!(found.next().unwrap_or(0), number);
        assert_eq!(found.next(), None);
    }
    let archive = &indexes.archive_index;
    let last = archive.get_element_as_at(&reference("a-b"), 1 << 40).await;
    assert_eq!(time(last.expect("a read")), number);

    let results = &indexes.result_index;
    let (key, owner) = total();
    let accumulator = match results.get(&key, &owner).await.expect("a read") {
        Some(ValueAccumulator::TimeMarker { timestamp }) => timestamp,
        None => 0,
        other => panic!("another accumulator: {other:?}"),
    };
    let in_set = results.get_next(SET, None).await.expect("a read");
    let in_set = in_set.map_or(0, |(value, _)| value.0 as u64);
    let sequence = results.sequence().await.expect("a read").sequence;
    let due = indexes.future_queue.peek_due_time().await.expect("a read");
    assert_eq!(
        [accumulator, in_set, sequence, due.unwrap_or(0)],
        [number; 4]
    );
    number
}

/// The write of a step.
fn of(component: &ComponentId, number: u64) -> GraphWrite {
    GraphWrite {
        session: Some(component.clone()),
        ..numbered(number)
    }
}

/// A whole step that writes `value` to every index.
async fn takes_a_step(log: &dyn GraphLog, component: &ComponentId, number: u64, value: u64) {
    let indexes = indexes(log, component).await;
    let _session = begin(&indexes).await;
    set_all(&indexes, value).await;
    log.write(of(component, number)).await.expect("a step");
}

/// Every key of the indexes of one component.
fn rows_of(log: &RocksDbGraphLog, component: &ComponentId) -> usize {
    let db = &log.database.db;
    let columns = log.database.index_columns.iter();
    let rows = columns.map(|column| {
        let column = crate::column_family(db, column).expect("a column family");
        let rows = db.iterator_cf(&column, IteratorMode::Start);
        let keys = rows.map(|row| row.expect("a row").0);
        keys.filter(|key| key.starts_with(&component_rows(component)))
            .count()
    });
    rows.sum()
}

/// The ids follow each other, and nothing comes after the last one. All have the same
/// rows with other numbers.
#[tokio::test]
async fn components_with_the_same_rows_are_apart_and_an_erasure_takes_one() {
    let root = TempDir::new().expect("a folder");
    let log = archived(root.path());
    let ids = [0xfe, 0xff, 0x100, u128::MAX - 1, u128::MAX].map(component);
    for (number, id) in (1..).zip(&ids) {
        takes_a_step(&log, id, number, number * 100).await;
    }
    for (number, id) in (1..).zip(&ids) {
        let subject = indexes(&log, id).await;
        assert_eq!(number_of(&subject).await, number * 100);
        // The rows of the component before this one are no versions of its elements.
        let archive = &subject.archive_index;
        let early = archive.get_element_as_at(&reference("a-b"), 50).await;
        assert_eq!(early.expect("a read"), None);
        let range = TimestampRange {
            from: TimestampBound::StartFromPrevious(50),
            to: 1 << 40,
        };
        let versions = archive.get_element_versions(&reference("a-b"), range).await;
        assert_eq!(versions.expect("a read").count().await, 1);
        let next = subject.result_index.get_next(SET, Some(1e6.into())).await;
        assert_eq!(next.expect("a read"), None);

        // One entry is due, and a clearing leaves the others. Then all is undone.
        let _session = begin(&subject).await;
        assert!(subject.future_queue.pop().await.expect("a pop").is_some());
        assert!(subject.future_queue.pop().await.expect("a pop").is_none());
        let clears = [
            subject.element_index.clear().await,
            subject.archive_index.clear().await,
            subject.result_index.clear().await,
            subject.future_queue.clear().await,
        ];
        clears.into_iter().for_each(|it| it.expect("a clearing"));
        let left = subject.element_index.get_slot_elements(0).await;
        assert_eq!(left.expect("a read").count().await, 0);
        let last = subject.result_index.get_next(SET, None).await;
        assert_eq!(last.expect("a read"), None);
    }

    let erases = [1, 4].map(|index: usize| LogChange::Erase(ids[index].clone()));
    let written = log.write(plain(6, erases.to_vec())).await;
    written.expect("the erasure");
    let check = async |log: &RocksDbGraphLog| {
        for (index, id) in ids.iter().enumerate() {
            let is_erased = [1, 4].contains(&index);
            assert_eq!(rows_of(log, id) == 0, is_erased, "{index}");
            let number = if is_erased { 0 } else { index as u64 + 1 };
            assert_eq!(number_of(&indexes(log, id).await).await, number * 100);
        }
    };
    check(&log).await;
    drop(log);
    check(&archived(root.path())).await;
}

/// A step that sets more elements than one round of a deletion takes.
#[tokio::test]
async fn an_erasure_takes_every_element() {
    let root = TempDir::new().expect("a folder");
    let log = archived(root.path());
    let ids = [component(1), component(2)];
    for (number, id) in (1..).zip(&ids) {
        let subject = indexes(&log, id).await;
        let _session = begin(&subject).await;
        for element in 0..600 {
            let node = node(&format!("order-{element}"), 1);
            let set = subject.element_index.set_element(&node, &vec![0]).await;
            set.expect("an element");
        }
        log.write(of(id, number)).await.expect("a step");
    }
    let erase = LogChange::Erase(component(1));
    log.write(plain(3, vec![erase])).await.expect("the erasure");
    assert_eq!(rows_of(&log, &ids[0]), 0);
    // An element, its slots and its version.
    assert_eq!(rows_of(&log, &ids[1]), 1800);
}

fn node(id: &str, time: u64) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: reference(id),
            labels: Arc::from([Arc::from("Order")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::default(),
    }
}

/// A restart finds the indexes as the last write left them, and nothing of a step
/// that was open.
#[tokio::test]
async fn a_restart_finds_the_indexes_of_the_last_write() {
    let root = TempDir::new().expect("a folder");
    let id = component(1);
    let mut number = 0;
    for closes in [true, false, true, false] {
        let log = archived(root.path());
        let subject = indexes(&log, &id).await;
        assert_eq!(number_of(&subject).await, number);
        for _ in 0..3 {
            number += 1;
            takes_a_step(&log, &id, number, number).await;
        }
        let begun = subject.session_control.begin().await;
        begun.expect("a session begins");
        set_all(&subject, 1000).await;
        assert_eq!(number_of(&subject).await, 1000);
        if closes {
            log.close().await.expect("the log closes");
            let late = subject.element_index.get_element(&reference("a-b")).await;
            assert!(late.is_err(), "{late:?}");
            assert!(subject.session_control.begin().await.is_err());
        }
    }
    let log = archived(root.path());
    assert_eq!(number_of(&indexes(&log, &id).await).await, number);
}

/// The process ends while a session has changes. Nothing was closed or dropped.
#[tokio::test]
async fn a_process_that_ends_in_a_step_leaves_nothing_of_it() {
    let id = component(1);
    if std::env::var(CHILD).is_ok() {
        let root = std::env::var("DRASI_GRAPH_LOG_ROOT").expect("the folder");
        let log = archived(Path::new(&root));
        for number in 1..=5 {
            takes_a_step(&log, &id, number, number).await;
        }
        let subject = indexes(&log, &id).await;
        let _session = begin(&subject).await;
        set_all(&subject, 6).await;
        assert_eq!(number_of(&subject).await, 6);
        std::process::abort();
    }
    let root = TempDir::new().expect("a folder");
    let test = "indexes::a_process_that_ends_in_a_step_leaves_nothing_of_it";
    let ended = child(root.path(), test, "ends-in-a-step");
    assert!(!ended.status.success(), "{ended:?}");
    let log = archived(root.path());
    assert_eq!((log.stored_through(), number_in(&log).await), (5, 5));
    assert_eq!(number_of(&indexes(&log, &id).await).await, 5);
}

/// Three sessions are open at once and change the same rows of their components. None
/// waits for another one, none sees another one, and the writes come in the order of
/// their numbers and not in the order of the sessions.
#[tokio::test]
async fn sessions_that_are_open_at_once_do_not_meet() {
    let root = TempDir::new().expect("a folder");
    let log = archived(root.path());
    let ids = [1, 2, 3, 4].map(component);
    takes_a_step(&log, &ids[3], 1, 1).await;
    let mut open = Vec::new();
    for (id, value) in ids[..3].iter().zip([10, 20, 30]) {
        let subject = indexes(&log, id).await;
        let session = begin(&subject).await;
        set_all(&subject, value).await;
        open.push((subject, session, value));
    }
    for (subject, _, value) in &open {
        assert_eq!(number_of(subject).await, *value);
    }
    // The last one that began is the first one that is written.
    log.write(of(&ids[2], 2)).await.expect("a step");
    // A write without a session, and one that erases a component without one.
    let erase = LogChange::Erase(ids[3].clone());
    log.write(plain(3, vec![erase])).await.expect("the erasure");
    assert_eq!(number_of(&indexes(&log, &ids[3]).await).await, 0);
    log.write(of(&ids[0], 4)).await.expect("a step");
    set_all(&open[1].0, 21).await;
    // The second one is undone. The others are there.
    drop(open.remove(1).1);
    let check = async |log: &RocksDbGraphLog| {
        for (id, value) in ids.iter().zip([10, 0, 30, 0]) {
            assert_eq!(number_of(&indexes(log, id).await).await, value);
        }
    };
    check(&log).await;
    drop((open, log));
    check(&archived(root.path())).await;
}

/// The caller of a change is gone after one poll. The change is a part of its own step
/// or of none.
#[tokio::test]
async fn a_change_that_is_cut_gets_into_no_later_step() {
    let root = TempDir::new().expect("a folder");
    let id = component(1);
    let (early, late) = (node("early", 1), node("late", 1));
    let mut number = 0;
    for is_written in [false, true].repeat(10) {
        let log = archived(root.path());
        let subject = indexes(&log, &id).await;
        let elements = &subject.element_index;
        let has = async |element: &Element| {
            let found = elements.get_element(element.reference()).await;
            found.expect("a read").is_some()
        };
        let session = begin(&subject).await;
        let clear = elements.clear().await;
        clear.expect("a clearing");
        let cut = elements.set_element(&early, &vec![0]).now_or_never();
        assert!(cut.is_none(), "it was cut");
        if is_written {
            // The write waits for the change.
            number += 1;
            log.write(of(&id, number)).await.expect("a step");
            assert!(has(&early).await);
        }
        drop(session);
        let session = begin(&subject).await;
        assert_eq!(has(&early).await, is_written);
        let set = elements.set_element(&late, &vec![0]).await;
        set.expect("an element");
        let clear = elements.delete_element(early.reference()).await;
        clear.expect("a deletion");
        number += 1;
        log.write(of(&id, number)).await.expect("a step");
        assert!(has(&late).await && !has(&early).await);
        drop(session);

        // After `close` nothing holds the database but the handles.
        let session = begin(&subject).await;
        let cut = elements.set_element(&early, &vec![0]).now_or_never();
        assert!(cut.is_none(), "it was cut");
        log.close().await.expect("the log closes");
        drop((session, subject, log));
    }
}

/// A call has the session while it is rolled back. The rollback does not wait for the
/// call, and the call puts nothing back.
#[tokio::test]
async fn a_rollback_does_not_wait_for_a_call() {
    let root = TempDir::new().expect("a folder");
    let log = archived(root.path());
    let id = component(1);
    let subject = indexes(&log, &id).await;
    let session = begin(&subject).await;
    set_all(&subject, 1).await;
    let of_component = log.components.lock_recover()[&id].session.clone();
    let call = of_component.take();
    drop(session);
    assert!(!of_component.is_open());
    drop(call);
    assert!(!of_component.is_open());
    assert_eq!(number_of(&subject).await, 0);
    takes_a_step(&log, &id, 1, 2).await;
    assert_eq!(number_of(&subject).await, 2);
}

/// A change can fail after it did a half. No write takes the half, also when the
/// caller says nothing of the failure.
#[tokio::test]
async fn a_step_with_half_a_change_is_not_written() {
    let root = TempDir::new().expect("a folder");
    let log = open_database(root.path());
    let id = component(1);
    log.write(numbered(1)).await.expect("a write");
    assert_eq!(log.stored(1).await.expect("the store has it"), 1);

    let subject = indexes(&log, &id).await;
    let session = begin(&subject).await;
    let of_component = log.components.lock_recover()[&id].session.clone();
    let half = of_component.change(|_| Err::<(), _>(IndexError::IoError));
    assert!(half.is_err());
    // A later change that is whole does not mend it.
    let sequence = subject.result_index.apply_sequence(2, "change").await;
    sequence.expect("a change");
    let error = log.write(of(&id, 2)).await.expect_err("a failure");
    assert!(matches!(error, GraphLogError::NotApplied(_)), "{error:?}");
    drop((session, subject, of_component));
    goes_on_from_one(root.path(), log).await;
}

/// A store without an archive has the other indexes, and an erasure takes them.
#[tokio::test]
async fn a_log_without_an_archive_says_so() {
    let root = TempDir::new().expect("a folder");
    let log = open_database(root.path());
    let id = component(1);
    let subject = indexes(&log, &id).await;
    let session = begin(&subject).await;
    set_all(&subject, 1).await;
    subject.archive_index.clear().await.expect("nothing to do");
    let archive = &subject.archive_index;
    let past = archive.get_element_as_at(&reference("a-b"), 1).await;
    assert!(matches!(past, Err(IndexError::ArchiveNotEnabled)));
    log.write(of(&id, 1)).await.expect("a step");
    drop(session);
    assert!(rows_of(&log, &id) > 0);
    let erase = LogChange::Erase(id.clone());
    log.write(plain(2, vec![erase])).await.expect("the erasure");
    assert_eq!(rows_of(&log, &id), 0);
}

/// Prints how long 10,000 steps take, each with one change of an index and one of the
/// part of the flow. It judges nothing.
#[tokio::test]
#[ignore = "prints times for a person"]
#[allow(clippy::print_stdout, reason = "the times are its result")]
async fn speed_of_ten_thousand_steps() {
    const STEPS: u64 = 10_000;
    for sync_writes in [false, true] {
        let root = TempDir::new().expect("a folder");
        let log = store(root.path(), sync_writes).open_log(GRAPH).await;
        let log = log.expect("the log opens");
        let id = component(1);
        let subject = indexes(&*log, &id).await;
        let begun = Instant::now();
        for number in 1..=STEPS {
            let session = begin(&subject).await;
            let order = node(&format!("order-{}", number % 100), number);
            let set = subject.element_index.set_element(&order, &vec![0]).await;
            set.expect("an element");
            let key = (number % 100).to_be_bytes();
            let mut write = plain(number, vec![put(&LogPart::Flow, &key, &[7; 100])]);
            write.session = Some(id.clone());
            log.write(write).await.expect("a step");
            drop(session);
        }
        let written = begun.elapsed();
        log.stored(STEPS).await.expect("the last step");
        let stored = begun.elapsed();
        println!("syncWrites {sync_writes}: applied {written:?}, stored {stored:?}");
    }
}
