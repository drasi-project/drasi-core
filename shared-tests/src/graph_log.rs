// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What every store of a logged graph must do ([`GraphLogStore`], [`GraphLog`]).
//!
//! Each function takes a store that works and keeps an archive. It uses graphs of
//! its own, so one store can serve all of them. A function opens a log again after
//! it dropped it, as a process does that comes back after a crash.

use std::{future::Future, pin::pin, sync::Arc, task::Poll};

use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, FutureQueue, GraphLog, GraphLogError,
        GraphLogStore, GraphWrite, IndexSet, LogChange, LogPart, PushType, ResultKey, ResultOwner,
        SessionGuard, StorageDurability,
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    ComponentId,
};
use futures::StreamExt;

#[cfg(test)]
mod in_memory;

type Log = Arc<dyn GraphLog>;
type Entry = (Vec<u8>, Vec<u8>);

fn new_graph() -> String {
    format!("graph-{}", uuid::Uuid::new_v4())
}

async fn open(store: &dyn GraphLogStore, graph: &str) -> Log {
    store.open_log(graph).await.expect("the log opens")
}

async fn indexes(log: &Log, component: &ComponentId) -> IndexSet {
    log.indexes(component).await.expect("the indexes")
}

async fn begin(indexes: &IndexSet) -> SessionGuard {
    let begun = SessionGuard::begin(indexes.session_control.clone()).await;
    begun.expect("a session begins")
}

fn part(component: &ComponentId) -> LogPart {
    LogPart::Component(component.clone())
}

fn put(part: LogPart, key: &[u8], value: &[u8]) -> LogChange {
    LogChange::Put {
        part,
        key: key.to_vec(),
        value: value.to_vec(),
    }
}

/// A write without a session.
fn plain(number: u64, changes: Vec<LogChange>) -> GraphWrite {
    GraphWrite {
        number,
        session: None,
        changes,
    }
}

async fn get(log: &Log, part: &LogPart, key: &[u8]) -> Option<Vec<u8>> {
    log.get(part, key).await.expect("a value is read")
}

/// Everything under a prefix, read in pages of two.
async fn scan(log: &Log, part: &LogPart, prefix: &[u8]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    loop {
        let after = entries.last().map(|(key, _)| key.as_slice());
        let page = log.scan(part, prefix, after, 2).await.expect("a page");
        assert!(page.len() <= 2, "a page is not longer than its limit");
        if page.is_empty() {
            return entries;
        }
        entries.extend(page);
    }
}

fn entries(entries: &[(&[u8], &[u8])]) -> Vec<Entry> {
    let entries = entries.iter();
    entries
        .map(|(key, value)| (key.to_vec(), value.to_vec()))
        .collect()
}

/// What the indexes of a component hold. Each step of these tests writes one
/// number everywhere, so a half of a step has two numbers.
#[derive(Debug, Default, PartialEq, Eq)]
struct Held {
    element: Option<u64>,
    version: Option<u64>,
    accumulator: Option<u64>,
    sorted_set: Option<u64>,
    due: Option<u64>,
    sequence: Option<u64>,
}

impl Held {
    fn all(number: u64) -> Self {
        let number = Some(number);
        Self {
            element: number,
            version: number,
            accumulator: number,
            sorted_set: number,
            due: number,
            sequence: number,
        }
    }
}

fn order() -> ElementReference {
    ElementReference::new("orders", "order")
}

const SET: u64 = 7;

fn total() -> (ResultKey, ResultOwner) {
    (ResultKey::InputHash(1), ResultOwner::Function(1))
}

/// Writes the number to every index, in the open session.
async fn step(indexes: &IndexSet, number: u64) {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: order(),
            labels: Arc::from([Arc::from("Order")]),
            effective_from: number,
        },
        properties: ElementPropertyMap::default(),
    };
    let elements = &indexes.element_index;
    let set = elements.set_element(&element, &vec![0]).await;
    set.expect("an element is set");

    let results = &indexes.result_index;
    let (key, owner) = total();
    let value = ValueAccumulator::TimeMarker { timestamp: number };
    let set = results.set(key, owner, Some(value)).await;
    set.expect("an accumulator is set");
    if let Some((old, _)) = results.get_next(SET, None).await.expect("a read") {
        let removed = results.increment_value_count(SET, old, -1).await;
        removed.expect("the old value leaves the set");
    }
    let value = (number as f64).into();
    let added = results.increment_value_count(SET, value, 1).await;
    added.expect("the new value is in the set");
    let applied = results.apply_sequence(number, "change").await;
    applied.expect("the sequence is set");

    let queue = &indexes.future_queue;
    let order = order();
    let push = queue.push(PushType::Overwrite, 1, 1, &order, 0, number);
    push.await.expect("due work is added");
}

async fn held(indexes: &IndexSet) -> Held {
    let results = &indexes.result_index;
    let (key, owner) = total();
    let element = indexes.element_index.get_element(&order()).await;
    let archive = &indexes.archive_index;
    let version = archive.get_element_as_at(&order(), 1 << 40).await;
    let slot = indexes.element_index.get_slot_elements(0).await;
    let element = element.expect("a read").map(|e| e.effective_from());
    let in_slot = slot.expect("a read").count().await;
    assert_eq!(in_slot, usize::from(element.is_some()));
    let sequence = results.sequence().await.expect("a read").sequence;
    Held {
        element,
        version: version.expect("a read").map(|e| e.effective_from()),
        accumulator: match results.get(&key, &owner).await.expect("a read") {
            Some(ValueAccumulator::TimeMarker { timestamp }) => Some(timestamp),
            None => None,
            other => panic!("another accumulator: {other:?}"),
        },
        sorted_set: {
            let first = results.get_next(SET, None).await.expect("a read");
            first.map(|(value, _)| value.0 as u64)
        },
        due: indexes.future_queue.peek_due_time().await.expect("a read"),
        sequence: Some(sequence).filter(|sequence| *sequence > 0),
    }
}

/// A step of one component: its number is in the flow, in its bytes and in its
/// indexes.
fn write_of(component: &ComponentId, number: u64, value: u64) -> GraphWrite {
    let value = value.to_be_bytes();
    GraphWrite {
        number,
        session: Some(component.clone()),
        changes: vec![
            put(LogPart::Flow, component.as_uuid().as_bytes(), &value),
            put(part(component), b"state", &value),
        ],
    }
}

/// Reads a component and checks that no part of a step is missing.
async fn whole(log: &Log, component: &ComponentId) -> u64 {
    let flow = get(log, &LogPart::Flow, component.as_uuid().as_bytes()).await;
    let bytes = get(log, &part(component), b"state").await;
    assert_eq!(flow, bytes, "the flow and the bytes are of one step");
    let held = held(&indexes(log, component).await).await;
    let Some(flow) = flow else {
        assert_eq!(held, Held::default());
        return 0;
    };
    let number = u64::from_be_bytes(flow.try_into().expect("a number"));
    assert_eq!(held, Held::all(number), "the indexes are of the same step");
    number
}

/// A whole step: session, indexes and write.
async fn takes_a_step(log: &Log, component: &ComponentId, number: u64) {
    let indexes = indexes(log, component).await;
    let session = begin(&indexes).await;
    step(&indexes, number).await;
    let written = log.write(write_of(component, number, number)).await;
    written.expect("the step is written");
    drop(session);
}

/// Point 1: a graph has one log, and the log has one owner at a time. A log that is
/// dropped, also in the middle of a step and without `close`, can be opened again.
pub async fn a_log_has_one_owner(store: &dyn GraphLogStore) {
    let graph = new_graph();
    let component = ComponentId::generate();
    let log = open(store, &graph).await;
    let refused = store.open_log(&graph).await.err();
    assert!(
        matches!(&refused, Some(GraphLogError::AlreadyOpen(id)) if *id == graph),
        "{refused:?}"
    );
    // The refusal does no harm, and another graph has another log.
    takes_a_step(&log, &component, 1).await;
    let other = open(store, &new_graph()).await;
    assert_eq!(other.stored_through(), 0);
    assert_eq!(whole(&other, &component).await, 0);

    // A crash in the middle of a step. No guard rolls the session back.
    let cut = indexes(&log, &component).await;
    let begun = cut.session_control.begin().await;
    begun.expect("a session begins");
    step(&cut, 2).await;
    drop((cut, log));
    let log = open(store, &graph).await;
    assert_eq!(log.stored_through(), 1);
    assert_eq!(whole(&log, &component).await, 1);

    // The orderly end does the same, and nothing goes on after it.
    let open_step = indexes(&log, &component).await;
    let session = begin(&open_step).await;
    step(&open_step, 2).await;
    log.close().await.expect("the log closes");
    log.close().await.expect("the log is closed already");
    let late = log.write(write_of(&component, 2, 2)).await;
    assert!(matches!(late, Err(GraphLogError::Closed(_))), "{late:?}");
    let late = log.get(&LogPart::Flow, b"key").await;
    assert!(matches!(late, Err(GraphLogError::Closed(_))), "{late:?}");
    drop(session);
    assert!(open_step.session_control.begin().await.is_err());
    drop((open_step, log));
    let log = open(store, &graph).await;
    assert_eq!(whole(&log, &component).await, 1);
}

/// Point 2: the flow and the components do not see each other's data.
pub async fn each_part_is_apart(store: &dyn GraphLogStore) {
    let log = open(store, &new_graph()).await;
    let (a, b) = (ComponentId::generate(), ComponentId::generate());
    let parts = [LogPart::Flow, part(&a), part(&b)];
    let changes = parts.iter().zip([b"f", b"a", b"b"]);
    let changes = changes.map(|(part, value)| put(part.clone(), b"key", value));
    let written = log.write(plain(1, changes.collect())).await;
    written.expect("a write");
    for (part, value) in parts.iter().zip([b"f", b"a", b"b"]) {
        assert_eq!(get(&log, part, b"key").await.as_deref(), Some(&value[..]));
        assert_eq!(scan(&log, part, b"").await, entries(&[(b"key", value)]));
    }
    let delete = LogChange::DeletePrefix {
        part: parts[1].clone(),
        prefix: Vec::new(),
    };
    log.write(plain(2, vec![delete])).await.expect("a write");
    assert_eq!(scan(&log, &parts[1], b"").await, []);
    assert_eq!(scan(&log, &parts[0], b"").await.len(), 1);
    assert_eq!(scan(&log, &parts[2], b"").await.len(), 1);

    takes_a_step(&log, &a, 3).await;
    takes_a_step(&log, &b, 4).await;
    assert_eq!(whole(&log, &a).await, 3);
    assert_eq!(whole(&log, &b).await, 4);
}

/// Point 3: every kind of change in one write with the session, in the order in
/// which the write has them.
pub async fn a_write_is_one_step(store: &dyn GraphLogStore) {
    let graph = new_graph();
    let log = open(store, &graph).await;
    let component = ComponentId::generate();
    let flow = || LogPart::Flow;
    let first = vec![
        put(flow(), b"a", b"1"),
        put(flow(), b"b/1", b"1"),
        put(flow(), b"b/2", b"1"),
        put(flow(), b"b0", b"1"),
        put(flow(), b"\xff", b"1"),
        put(flow(), b"\xff\xff", b"1"),
        put(flow(), b"\xff\xff\x01", b""),
    ];
    log.write(plain(1, first)).await.expect("a write");

    let indexes = indexes(&log, &component).await;
    let session = begin(&indexes).await;
    step(&indexes, 2).await;
    let mut write = write_of(&component, 2, 2);
    write.changes = [
        write.changes,
        vec![
            LogChange::Delete {
                part: flow(),
                key: b"a".to_vec(),
            },
            LogChange::Delete {
                part: flow(),
                key: b"nothing".to_vec(),
            },
            put(flow(), b"b/3", b"2"),
            LogChange::DeletePrefix {
                part: flow(),
                prefix: b"b/".to_vec(),
            },
            put(flow(), b"b/2", b"2"),
            LogChange::DeletePrefix {
                part: flow(),
                prefix: b"\xff\xff".to_vec(),
            },
        ],
    ]
    .concat();
    log.write(write).await.expect("a write");
    drop((session, indexes));

    let check = async |log: &Log| {
        assert_eq!(whole(log, &component).await, 2);
        assert_eq!(get(log, &LogPart::Flow, b"a").await, None);
        let left = scan(log, &LogPart::Flow, b"b").await;
        // The id of the component is random, so it can begin with the same byte.
        let left: Vec<_> = left.into_iter().filter(|(key, _)| key.len() < 16).collect();
        assert_eq!(left, entries(&[(b"b/2", b"2"), (b"b0", b"1")]));
        assert_eq!(get(log, &LogPart::Flow, b"\xff").await, Some(b"1".to_vec()));
        assert_eq!(scan(log, &LogPart::Flow, b"\xff\xff").await, []);
    };
    check(&log).await;
    drop(log);
    check(&open(store, &graph).await).await;
}

/// Point 4: two components work at the same time, and their steps go in the order
/// of the numbers. A refusal changes nothing.
pub async fn writes_go_in_the_order_of_their_numbers(store: &dyn GraphLogStore) {
    let log = open(store, &new_graph()).await;
    let (a, b) = (ComponentId::generate(), ComponentId::generate());
    let (of_a, of_b) = (indexes(&log, &a).await, indexes(&log, &b).await);
    let session_of_a = begin(&of_a).await;
    let session_of_b = begin(&of_b).await;
    step(&of_b, 2).await;
    step(&of_a, 1).await;

    let is_refused = |written: Result<(), GraphLogError>, number: u64, turn: u64| {
        let error = written.expect_err("a refusal");
        assert!(error.is_refusal());
        assert!(
            matches!(error, GraphLogError::OutOfOrder { given, next }
                if given == number && next == turn),
            "{error:?}"
        );
    };
    is_refused(log.write(write_of(&b, 2, 2)).await, 2, 1);
    is_refused(log.write(plain(0, vec![])).await, 0, 1);
    assert_eq!(get(&log, &part(&b), b"state").await, None);
    assert_eq!(log.stored_through(), 0);

    log.write(write_of(&a, 1, 1)).await.expect("the first");
    assert_eq!(whole(&log, &a).await, 1);
    is_refused(log.write(write_of(&a, 1, 1)).await, 1, 2);
    // The session of `b` has waited for its turn.
    log.write(write_of(&b, 2, 2)).await.expect("the second");
    assert_eq!(whole(&log, &b).await, 2);
    is_refused(log.write(write_of(&b, 2, 2)).await, 2, 3);
    drop((session_of_a, session_of_b));

    // A write that names a session that is over is no step without one.
    let written = log.write(write_of(&a, 3, 3)).await;
    let error = written.expect_err("a refusal");
    assert!(error.is_refusal());
    assert!(
        matches!(&error, GraphLogError::NoSession(id) if *id == a),
        "{error:?}"
    );
    assert_eq!(whole(&log, &a).await, 1);
    takes_a_step(&log, &a, 3).await;
    assert_eq!(whole(&log, &a).await, 3);
}

/// Point 5: the store tells how far it is, for several writes at once, and never
/// more than was written.
pub async fn the_store_tells_how_far_it_is(store: &dyn GraphLogStore) {
    let graph = new_graph();
    let log = open(store, &graph).await;
    assert_eq!(log.stored_through(), 0);
    assert_eq!(log.stored(0).await.expect("nothing to wait for"), 0);
    let mut last = 0;
    for number in 1..=5 {
        let change = put(LogPart::Flow, b"key", &[number as u8]);
        log.write(plain(number, vec![change])).await.expect("one");
        let through = log.stored_through();
        assert!((last..=number).contains(&through), "{last}, {through}");
        last = through;
        // Stored or not, the write is there to read.
        let read = get(&log, &LogPart::Flow, b"key").await;
        assert_eq!(read, Some(vec![number as u8]));
    }
    let not_yet = log.stored(6).await;
    assert!(
        matches!(not_yet, Err(GraphLogError::NotWritten(6))),
        "{not_yet:?}"
    );
    // One answer for all that is written, and it holds for each write before it.
    let through = log.stored(3).await.expect("the third write");
    assert!((3..=5).contains(&through), "{through}");
    assert!(log.stored_through() >= through);
    let (four, five) = tokio::join!(log.stored(4), log.stored(5));
    assert!((4..=5).contains(&four.expect("the fourth write")));
    assert_eq!(five.expect("the fifth write"), 5);
    assert_eq!(log.stored(1).await.expect("the first write"), 5);
    assert_eq!(log.stored_through(), 5);
    drop(log);
    assert_eq!(open(store, &graph).await.stored_through(), 5);
}

/// Point 6: the open log gives the word of the store on what its promise survives.
pub async fn the_log_says_what_its_promise_survives(
    store: &dyn GraphLogStore,
    survives: StorageDurability,
) {
    let log = open(store, &new_graph()).await;
    assert_eq!(log.durability(), survives);
}

/// Point 7: a step reads its own changes in every index, before its write and after
/// it. Only a write commits them, and nothing changes outside a step.
pub async fn a_step_reads_its_own_changes(store: &dyn GraphLogStore) {
    let log = open(store, &new_graph()).await;
    let component = ComponentId::generate();
    let subject = indexes(&log, &component).await;
    takes_a_step(&log, &component, 1).await;

    let session = begin(&subject).await;
    assert_eq!(held(&subject).await, Held::all(1));
    step(&subject, 2).await;
    assert_eq!(held(&subject).await, Held::all(2));
    let control = &subject.session_control;
    control.begin().await.expect("a nested session");
    step(&subject, 3).await;
    control.commit().await.expect("the nested session ends");
    assert_eq!(held(&subject).await, Held::all(3));
    assert!(control.commit().await.is_err(), "only a write commits");
    assert_eq!(held(&subject).await, Held::all(3));
    drop(session);
    assert_eq!(whole(&log, &component).await, 1, "the step is undone");

    let session = begin(&subject).await;
    step(&subject, 2).await;
    let written = log.write(write_of(&component, 2, 2)).await;
    written.expect("the step is written");
    // Each call gives the same indexes. The next step sees this one, stored or not.
    assert_eq!(whole(&log, &component).await, 2);
    drop(session);
    assert_eq!(held(&subject).await, Held::all(2));

    let (key, owner) = total();
    let elements = &subject.element_index;
    let results = &subject.result_index;
    let queue = &subject.future_queue;
    let outside = [
        ("delete", elements.delete_element(&order()).await),
        ("elements", ElementIndex::clear(&**elements).await),
        (
            "archive",
            ElementArchiveIndex::clear(&*subject.archive_index).await,
        ),
        ("set", results.set(key, owner, None).await),
        ("results", AccumulatorIndex::clear(&**results).await),
        (
            "count",
            results.increment_value_count(SET, 9.0.into(), 1).await,
        ),
        ("sequence", results.apply_sequence(9, "change").await),
        ("remove", queue.remove(1, 1).await),
        ("queue", FutureQueue::clear(&**queue).await),
        ("pop", queue.pop().await.map(drop)),
    ];
    for (change, done) in outside {
        assert!(done.is_err(), "outside a step: {change}");
    }
    let pushed = queue.push(PushType::Always, 1, 1, &order(), 0, 1).await;
    assert!(pushed.is_err(), "outside a step: push");
    assert_eq!(whole(&log, &component).await, 2);
}

/// Points 4 and 7: a restart finds the first writes, each whole, and goes on from
/// them. It reads the part of the flow in the order of the keys.
pub async fn a_restart_finds_every_write(store: &dyn GraphLogStore) {
    let graph = new_graph();
    let components = [ComponentId::generate(), ComponentId::generate()];
    let log = open(store, &graph).await;
    for number in 1..=4 {
        takes_a_step(&log, &components[number as usize % 2], number).await;
    }
    let buffer = |record: u8| {
        put(
            LogPart::Flow,
            &[b"buffer/"[..].as_ref(), &[record]].concat(),
            &[record],
        )
    };
    let records = [200, 3, 0, 255, 10].map(buffer);
    log.write(plain(5, records.to_vec()))
        .await
        .expect("a write");
    assert_eq!(log.stored(5).await.expect("the store has all"), 5);
    drop(log);

    let log = open(store, &graph).await;
    assert_eq!(log.stored_through(), 5);
    let read = scan(&log, &LogPart::Flow, b"buffer/").await;
    let read: Vec<_> = read.into_iter().map(|(_, value)| value[0]).collect();
    assert_eq!(read, [0, 3, 10, 200, 255]);
    assert_eq!(scan(&log, &LogPart::Flow, b"").await.len(), 7);
    assert_eq!(whole(&log, &components[0]).await, 4);
    assert_eq!(whole(&log, &components[1]).await, 3);
    let again = log.write(plain(5, vec![])).await;
    assert!(
        matches!(again, Err(GraphLogError::OutOfOrder { given: 5, next: 6 })),
        "{again:?}"
    );
    takes_a_step(&log, &components[0], 6).await;
    assert_eq!(whole(&log, &components[0]).await, 6);
}

/// Point 8: an erasure takes all of one component, in one write, and nothing else.
pub async fn an_erasure_takes_one_component(store: &dyn GraphLogStore) {
    let graph = new_graph();
    let (a, b) = (ComponentId::generate(), ComponentId::generate());
    let log = open(store, &graph).await;
    takes_a_step(&log, &a, 1).await;
    takes_a_step(&log, &b, 2).await;

    // A step of the component is open that is not of this write.
    let of_a = indexes(&log, &a).await;
    let session = begin(&of_a).await;
    let erase = |number| plain(number, vec![LogChange::Erase(a.clone())]);
    let error = log.write(erase(3)).await.expect_err("a refusal");
    assert!(error.is_refusal());
    assert!(
        matches!(&error, GraphLogError::SessionIsOpen(id) if *id == a),
        "{error:?}"
    );
    drop(session);
    assert_eq!(whole(&log, &a).await, 1);

    // The write that erases it also takes what the flow has of it.
    let mut write = erase(3);
    write.changes.push(LogChange::Delete {
        part: LogPart::Flow,
        key: a.as_uuid().as_bytes().to_vec(),
    });
    log.write(write).await.expect("the erasure");
    assert_eq!(whole(&log, &a).await, 0);
    assert_eq!(
        held(&of_a).await,
        Held::default(),
        "the indexes stay in use"
    );
    assert_eq!(whole(&log, &b).await, 2);

    // It begins again. Then one write throws its step away and begins it anew.
    takes_a_step(&log, &a, 4).await;
    let session = begin(&of_a).await;
    step(&of_a, 5).await;
    let mut write = write_of(&a, 5, 5);
    write.changes.insert(1, LogChange::Erase(a.clone()));
    log.write(write).await.expect("the erasure in a step");
    drop(session);
    assert_eq!(held(&of_a).await, Held::default());
    let state = get(&log, &part(&a), b"state").await;
    assert_eq!(state, Some(5_u64.to_be_bytes().to_vec()), "it came after");

    drop((of_a, log));
    let log = open(store, &graph).await;
    assert_eq!(held(&indexes(&log, &a).await).await, Held::default());
    assert_eq!(whole(&log, &b).await, 2);
}

/// Point 9: `fail` makes the store fail in the next write, and only in that one. The
/// log takes no more writes and says why, and the next opening finds no half.
pub async fn a_failed_write_ends_the_log(store: &dyn GraphLogStore, fail: impl FnOnce()) {
    let graph = new_graph();
    let component = ComponentId::generate();
    let log = open(store, &graph).await;
    takes_a_step(&log, &component, 1).await;
    assert_eq!(log.stored(1).await.expect("the first write"), 1);

    let subject = indexes(&log, &component).await;
    let session = begin(&subject).await;
    step(&subject, 2).await;
    fail();
    let written = log.write(write_of(&component, 2, 2)).await;
    let error = written.expect_err("the store failed");
    let can_have_it = match &error {
        GraphLogError::NotApplied(_) => false,
        GraphLogError::Unknown(_) => true,
        other => panic!("no failure of a store: {other:?}"),
    };
    assert!(!error.is_refusal());
    drop(session);
    for number in [2, 3] {
        let next = log.write(plain(number, vec![])).await;
        assert!(
            matches!(&next, Err(GraphLogError::Closed(why)) if !why.is_empty()),
            "{next:?}"
        );
    }
    assert!(subject.session_control.begin().await.is_err());
    // What the store has it still has.
    assert!(log.stored(1).await.expect("the first write") >= 1);
    log.close().await.expect("the log closes");
    drop((subject, log));

    let log = open(store, &graph).await;
    let has = log.stored_through();
    assert_eq!(whole(&log, &component).await, has);
    assert!(has == 1 || (has == 2 && can_have_it), "{has}, {error:?}");
    takes_a_step(&log, &component, has + 1).await;
}

/// Polls until the future has given up its turn this many times, and drops it then.
async fn cut_after<F: Future>(turns: usize, future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    let mut left = turns;
    std::future::poll_fn(|context| {
        if left == 0 {
            return Poll::Ready(None);
        }
        let polled = future.as_mut().poll(context).map(Some);
        if polled.is_pending() {
            left -= 1;
            if left == 0 {
                return Poll::Ready(None);
            }
        }
        polled
    })
    .await
}

/// Point 9: the future of a write is dropped at each of its awaits. The step is there
/// whole or not at all, and the log goes on. Half of the time the caller gives the
/// write again, and else it rolls the step back.
pub async fn a_write_that_is_cut_is_whole(store: &dyn GraphLogStore) {
    let graph = new_graph();
    let (a, erased) = (ComponentId::generate(), ComponentId::generate());
    let mut log = open(store, &graph).await;
    let mut number = 0;
    for gives_again in [true, false] {
        // Each await that a write has is an end of one round.
        for turns in 0.. {
            assert!(turns < 1_000, "a write that never ends");
            number += 1;
            takes_a_step(&log, &erased, number).await;
            number += 1;
            let subject = indexes(&log, &a).await;
            let session = begin(&subject).await;
            step(&subject, number).await;
            let mut write = write_of(&a, number, number);
            write.changes.push(LogChange::Erase(erased.clone()));
            write.changes.push(LogChange::Delete {
                part: LogPart::Flow,
                key: erased.as_uuid().as_bytes().to_vec(),
            });
            let ended = cut_after(turns, log.write(write.clone())).await;
            let was_cut = ended.is_none();
            if let Some(written) = ended {
                written.expect("the step is written");
            } else if gives_again {
                match log.write(write).await {
                    Ok(()) => {}
                    Err(GraphLogError::OutOfOrder { given, next }) => {
                        assert_eq!((given, next), (number, number + 1));
                    }
                    Err(error) => panic!("the write is given again: {error:?}"),
                }
            }
            drop(session);
            if was_cut && !gives_again {
                // The next step does not begin before the cut one is decided, and what
                // is left of that one takes no part of this session with it.
                let session = begin(&subject).await;
                let has = held(&subject).await;
                step(&subject, 1_000_000).await;
                drop(session);
                assert_eq!(held(&subject).await, has);
            }
            drop(subject);
            // A restart sees the same as the open log.
            let seen = (whole(&log, &a).await, whole(&log, &erased).await);
            drop(log);
            log = open(store, &graph).await;
            assert_eq!(seen, (whole(&log, &a).await, whole(&log, &erased).await));
            let has = log.stored_through();
            if has == number {
                assert_eq!(seen, (number, 0));
            } else {
                assert!(was_cut && !gives_again, "write {number} is not there");
                assert_eq!((has, seen.1), (number - 1, number - 1));
                assert!(seen.0 < has);
                number = has;
            }
            if !was_cut {
                break;
            }
        }
    }
}
