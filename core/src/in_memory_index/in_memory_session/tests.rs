// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt::Debug, sync::Arc};

use futures::StreamExt;
use ordered_float::OrderedFloat;
use rand::{rngs::SmallRng, Rng, SeedableRng};
use serde_json::json;

use super::*;
use crate::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, ElementArchiveIndex, ElementIndex, FutureQueue, IndexJoin,
        LazySortedSetStore, PushType, ResultKey, ResultOwner, ResultSequenceCounter, SessionGuard,
    },
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, QueryJoin, QueryJoinKey,
        TimestampBound, TimestampRange,
    },
};

/// The members in an order that does not depend on a hash.
pub(in crate::in_memory_index) fn sorted<T: Debug>(
    members: impl IntoIterator<Item = T>,
) -> Vec<String> {
    let mut members: Vec<_> = members.into_iter().map(|m| format!("{m:?}")).collect();
    members.sort();
    members
}

const IDS: [&str; 5] = ["a", "b", "c", "r", "s"];
const SLOTS: usize = 3;
const KEYS: u64 = 3;
const SET_VALUES: [f64; 4] = [-0.0, 0.0, 1.5, -2.0];

/// One call of each writing method of the index traits.
#[derive(Debug, Clone)]
enum Write {
    SetElement(Element, Vec<usize>),
    DeleteElement(ElementReference),
    SetJoins(Vec<IndexJoin>),
    ClearElements,
    ClearArchive,
    SetValue(u64, Option<i64>),
    IncrementCount(u64, f64, isize),
    ApplySequence(u64),
    ClearResults,
    Push(PushType, usize, u64, ElementReference, u64),
    Remove(usize, u64),
    Pop,
    ClearFutures,
}

struct Indexes {
    elements: Arc<InMemoryElementIndex>,
    results: Arc<InMemoryResultIndex>,
    futures: Arc<InMemoryFutureQueue>,
    session: Arc<InMemorySessionControl>,
}

fn reference(id: &str) -> ElementReference {
    ElementReference::new("orders", id)
}

fn node(id: &str, time: u64, customer: Option<i64>) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: reference(id),
            labels: Arc::from([Arc::from(if id == "a" { "Customer" } else { "Order" })]),
            effective_from: time,
        },
        properties: match customer {
            Some(customer) => ElementPropertyMap::from(json!({ "customer": customer })),
            None => ElementPropertyMap::new(),
        },
    }
}

fn relation(id: &str, time: u64, from: &str, to: &str) -> Element {
    Element::Relation {
        metadata: ElementMetadata {
            reference: reference(id),
            labels: Arc::from([Arc::from("CONTAINS")]),
            effective_from: time,
        },
        in_node: reference(from),
        out_node: reference(to),
        properties: ElementPropertyMap::new(),
    }
}

fn joins(slots: Vec<usize>) -> Vec<IndexJoin> {
    let key = |label: &str| QueryJoinKey {
        label: label.into(),
        property: "customer".into(),
    };
    vec![IndexJoin {
        join: Arc::new(QueryJoin {
            id: "PLACED".into(),
            keys: vec![key("Customer"), key("Order")],
        }),
        slots,
    }]
}

fn key(key: u64) -> (ResultKey, ResultOwner) {
    (ResultKey::InputHash(key), ResultOwner::Function(1))
}

impl Indexes {
    fn new() -> Self {
        let mut elements = InMemoryElementIndex::new();
        elements.enable_archive();
        let elements = Arc::new(elements);
        let results = Arc::new(InMemoryResultIndex::new());
        let futures = Arc::new(InMemoryFutureQueue::new());
        let session = Arc::new(InMemorySessionControl::new(
            elements.clone(),
            results.clone(),
            futures.clone(),
        ));
        Self {
            elements,
            results,
            futures,
            session,
        }
    }

    async fn write(&self, write: &Write) {
        match write.clone() {
            Write::SetElement(element, slots) => {
                self.elements.set_element(&element, &slots).await.unwrap()
            }
            Write::DeleteElement(reference) => {
                self.elements.delete_element(&reference).await.unwrap()
            }
            Write::SetJoins(joins) => self.elements.set_joins(&joins).await.unwrap(),
            Write::ClearElements => ElementIndex::clear(&*self.elements).await.unwrap(),
            Write::ClearArchive => ElementArchiveIndex::clear(&*self.elements).await.unwrap(),
            Write::SetValue(id, value) => {
                let (key, owner) = key(id);
                let value = value.map(|value| ValueAccumulator::Count { value });
                self.results.set(key, owner, value).await.unwrap()
            }
            Write::IncrementCount(set, value, delta) => {
                // A count below zero is an error that leaves a write behind.
                let _ = self
                    .results
                    .increment_value_count(set, OrderedFloat(value), delta)
                    .await;
            }
            Write::ApplySequence(sequence) => self
                .results
                .apply_sequence(sequence, &format!("change {sequence}"))
                .await
                .unwrap(),
            Write::ClearResults => self.results.clear().await.unwrap(),
            Write::Push(push_type, position, group, reference, due) => {
                self.futures
                    .push(push_type, position, group, &reference, 1, due)
                    .await
                    .unwrap();
            }
            Write::Remove(position, group) => self.futures.remove(position, group).await.unwrap(),
            Write::Pop => {
                self.futures.pop().await.unwrap();
            }
            Write::ClearFutures => self.futures.clear().await.unwrap(),
        }
    }

    async fn write_all(&self, writes: &[Write]) {
        for write in writes {
            self.write(write).await;
        }
    }

    /// The answer of every reading method for every argument that the writes
    /// of these tests can touch, then the maps themselves.
    async fn dump(&self) -> String {
        let mut answers = Vec::new();
        for id in IDS {
            let id = reference(id);
            answers.push(format!("{:?}", self.elements.get_element(&id).await));
            for slot in 0..SLOTS {
                let element = self.elements.get_slot_element_by_ref(slot, &id).await;
                answers.push(format!("{element:?}"));
                for stream in [
                    self.elements.get_slot_elements_by_inbound(slot, &id).await,
                    self.elements.get_slot_elements_by_outbound(slot, &id).await,
                ] {
                    answers.extend(sorted(stream.unwrap().collect::<Vec<_>>().await));
                }
            }
            for time in 0..5 {
                let version = self.elements.get_element_as_at(&id, time).await;
                answers.push(format!("{version:?}"));
                for from in [
                    TimestampBound::Included(time),
                    TimestampBound::StartFromPrevious(time),
                ] {
                    let range = TimestampRange { from, to: 4 };
                    let versions = self.elements.get_element_versions(&id, range).await;
                    let versions: Vec<_> = versions.unwrap().collect().await;
                    answers.push(format!("{versions:?}"));
                }
            }
        }
        for slot in 0..SLOTS {
            let elements = self.elements.get_slot_elements(slot).await.unwrap();
            answers.extend(sorted(elements.collect::<Vec<_>>().await));
        }
        for id in 0..KEYS {
            let (key, owner) = key(id);
            answers.push(format!("{:?}", self.results.get(&key, &owner).await));
            answers.push(format!("{:?}", self.results.get_next(id, None).await));
            for value in SET_VALUES.map(OrderedFloat) {
                let next = self.results.get_next(id, Some(value)).await;
                let count = self.results.get_value_count(id, value).await;
                answers.push(format!("{next:?} {count:?}"));
            }
        }
        answers.push(format!("{:?}", self.results.sequence().await));
        answers.push(format!("{:?}", self.futures.peek_due_time().await));
        format!(
            "{answers:#?}\n{}\n{}\n{}",
            self.elements.dump().await,
            self.results.dump().await,
            self.futures.dump().await
        )
    }
}

fn random_write(rng: &mut SmallRng) -> Write {
    let slots = |rng: &mut SmallRng| (0..SLOTS).filter(|_| rng.gen_bool(0.5)).collect();
    let time = rng.gen_range(1..5);
    match rng.gen_range(0..40) {
        0..=8 => {
            let customer = rng.gen_bool(0.8).then(|| rng.gen_range(0..2));
            Write::SetElement(node(IDS[rng.gen_range(0..3)], time, customer), slots(rng))
        }
        9..=13 => {
            let end = |rng: &mut SmallRng| IDS[rng.gen_range(0..3)];
            let (from, to) = (end(rng), end(rng));
            Write::SetElement(
                relation(IDS[rng.gen_range(3..5)], time, from, to),
                slots(rng),
            )
        }
        14..=17 => Write::DeleteElement(reference(IDS[rng.gen_range(0..5)])),
        18 => Write::SetJoins(joins(vec![rng.gen_range(0..SLOTS)])),
        19 => Write::ClearElements,
        20 => Write::ClearArchive,
        21..=23 => Write::SetValue(
            rng.gen_range(0..KEYS),
            rng.gen_bool(0.7).then(|| rng.gen_range(0..9)),
        ),
        24..=28 => Write::IncrementCount(
            rng.gen_range(0..KEYS),
            SET_VALUES[rng.gen_range(0..4)],
            [1, 1, 2, -1][rng.gen_range(0..4)],
        ),
        29 => Write::ApplySequence(rng.gen_range(0..9)),
        30 => Write::ClearResults,
        31..=35 => {
            let (position, group, id) = (
                rng.gen_range(0..2),
                rng.gen_range(0..2),
                rng.gen_range(0..3),
            );
            let push_type =
                [PushType::Always, PushType::IfNotExists, PushType::Overwrite][rng.gen_range(0..3)];
            // No two entries are due at the same time: their order in a pop is
            // not defined, and a rollback may change it.
            let entry = position as u64 * 6 + group * 3 + id as u64;
            let due = 10 + entry + 12 * rng.gen_range(0..2);
            Write::Push(push_type, position, group, reference(IDS[id]), due)
        }
        36 => Write::Remove(rng.gen_range(0..2), rng.gen_range(0..2)),
        37..=38 => Write::Pop,
        _ => Write::ClearFutures,
    }
}

fn random_writes(rng: &mut SmallRng, count: usize) -> Vec<Write> {
    (0..count).map(|_| random_write(rng)).collect()
}

/// Something in every map, both join partners included.
fn starting_data() -> Vec<Write> {
    let push = |id, group, due| Write::Push(PushType::Always, 0, group, reference(id), due);
    vec![
        Write::SetJoins(joins(vec![2])),
        Write::SetElement(node("a", 1, Some(1)), vec![0]),
        Write::SetElement(node("b", 1, Some(1)), vec![0, 1]),
        Write::SetElement(node("b", 2, Some(1)), vec![1]),
        Write::SetElement(node("c", 1, Some(0)), vec![1]),
        Write::SetElement(relation("r", 1, "a", "b"), vec![0, 1]),
        Write::SetValue(0, Some(4)),
        Write::IncrementCount(0, -0.0, 1),
        Write::IncrementCount(0, 1.5, 2),
        Write::ApplySequence(3),
        push("a", 0, 6),
        push("b", 0, 5),
        push("c", 1, 7),
    ]
}

/// Each writing method alone, for each kind of effect that it can have.
fn single_writes() -> Vec<Write> {
    let push = |push_type, group, due| Write::Push(push_type, 0, group, reference("a"), due);
    vec![
        Write::SetElement(node("d", 1, None), vec![]),
        Write::SetElement(node("b", 2, Some(0)), vec![2]),
        Write::SetElement(node("b", 3, None), vec![]),
        Write::SetElement(relation("r", 2, "b", "c"), vec![1, 2]),
        Write::SetElement(relation("s", 1, "a", "b"), vec![0]),
        Write::DeleteElement(reference("a")),
        Write::DeleteElement(reference("r")),
        Write::DeleteElement(reference("none")),
        Write::SetJoins(vec![]),
        Write::ClearElements,
        Write::ClearArchive,
        Write::SetValue(0, None),
        Write::SetValue(0, Some(5)),
        Write::SetValue(1, Some(5)),
        Write::IncrementCount(0, 0.0, -1),
        Write::IncrementCount(0, 0.0, 1),
        Write::IncrementCount(1, 1.5, 1),
        Write::IncrementCount(1, 1.5, -1),
        Write::ApplySequence(4),
        Write::ClearResults,
        push(PushType::Always, 0, 6),
        push(PushType::Always, 0, 4),
        push(PushType::IfNotExists, 0, 4),
        push(PushType::IfNotExists, 2, 4),
        push(PushType::Overwrite, 0, 9),
        Write::Remove(0, 0),
        Write::Pop,
        Write::ClearFutures,
    ]
}

#[tokio::test]
async fn a_rollback_undoes_each_writing_method() {
    for write in single_writes() {
        let indexes = Indexes::new();
        indexes.write_all(&starting_data()).await;
        let before = indexes.dump().await;
        indexes.session.begin().await.unwrap();
        indexes.write(&write).await;
        indexes.session.rollback().unwrap();
        assert_eq!(indexes.dump().await, before, "{write:?}");
    }
}

/// Also that the indexes go on as if the undone step had never been: a second
/// set of indexes gets every write but the undone ones.
#[tokio::test]
async fn a_rollback_undoes_any_mix_of_writes_and_a_commit_keeps_it() {
    for seed in 0..400 {
        let mut rng = SmallRng::seed_from_u64(seed);
        let (subject, twin) = (Indexes::new(), Indexes::new());
        subject.write_all(&starting_data()).await;
        twin.write_all(&starting_data()).await;
        for step in 0..6 {
            let writes = random_writes(&mut rng, 12);
            subject.session.begin().await.unwrap();
            subject.write_all(&writes).await;
            if rng.gen_bool(0.5) {
                subject.session.commit().await.unwrap();
                twin.write_all(&writes).await;
            } else {
                subject.session.rollback().unwrap();
            }
            assert_eq!(
                subject.dump().await,
                twin.dump().await,
                "seed {seed}, step {step}: {writes:#?}"
            );
        }
    }
}

#[tokio::test]
async fn a_rollback_leaves_the_step_before_it() {
    let indexes = Indexes::new();
    let guard = SessionGuard::begin(indexes.session.clone()).await.unwrap();
    indexes.write_all(&starting_data()).await;
    guard.commit().await.unwrap();
    let first = indexes.dump().await;

    let guard = SessionGuard::begin(indexes.session.clone()).await.unwrap();
    indexes.write_all(&single_writes()).await;
    assert_ne!(indexes.dump().await, first);
    drop(guard);
    assert_eq!(indexes.dump().await, first);
}

#[tokio::test]
async fn a_write_outside_a_session_stays() {
    let indexes = Indexes::new();
    indexes.write_all(&starting_data()).await;
    let before = indexes.dump().await;
    indexes.session.rollback().unwrap();
    assert_eq!(indexes.dump().await, before);
}

#[tokio::test]
async fn a_nested_session_ends_with_the_outermost_one() {
    let indexes = Indexes::new();
    let session = &indexes.session;
    let empty = indexes.dump().await;

    session.begin().await.unwrap();
    session.begin().await.unwrap();
    indexes.write_all(&starting_data()).await;
    session.commit().await.unwrap();
    session.rollback().unwrap();
    assert_eq!(indexes.dump().await, empty);

    session.begin().await.unwrap();
    indexes.write_all(&starting_data()).await;
    session.begin().await.unwrap();
    session.rollback().unwrap();
    assert_eq!(indexes.dump().await, empty);
    // The outer commit must not report writes as kept that are undone.
    session.commit().await.unwrap_err();
}

impl Indexes {
    /// Writes in a session and undoes it while a reader of another task holds
    /// a lock of each index, so that the undo stays pending.
    async fn leave_an_undo_pending(&self) {
        self.session.begin().await.unwrap();
        self.write_all(&single_writes()).await;
        // The last write must not leave the sorted sets as they were.
        self.write(&Write::IncrementCount(0, 1.5, 7)).await;
        let readers = (
            self.elements.hold().await,
            self.results.hold().await,
            self.futures.hold().await,
        );
        self.session.rollback().unwrap();
        drop(readers);
    }

    /// The answer of one reading method, or `None` past the last.
    async fn read(&self, method: usize) -> Option<String> {
        let (elements, b) = (&self.elements, reference("b"));
        let (key, owner) = key(0);
        let range = TimestampRange {
            from: TimestampBound::Included(0),
            to: 4,
        };
        let value = OrderedFloat(1.5);
        let stream = match method {
            0 => elements.get_slot_elements(1).await,
            1 => {
                elements
                    .get_slot_elements_by_inbound(1, &reference("a"))
                    .await
            }
            2 => elements.get_slot_elements_by_outbound(1, &b).await,
            3 => elements.get_element_versions(&b, range).await,
            _ => {
                return Some(match method {
                    4 => format!("{:?}", elements.get_element(&b).await),
                    5 => format!("{:?}", elements.get_slot_element_by_ref(1, &b).await),
                    6 => format!("{:?}", elements.get_element_as_at(&b, 4).await),
                    7 => format!("{:?}", self.results.get(&key, &owner).await),
                    8 => format!("{:?}", self.results.get_next(0, None).await),
                    9 => format!("{:?}", self.results.get_value_count(0, value).await),
                    10 => format!("{:?}", self.results.sequence().await),
                    11 => format!("{:?}", self.futures.peek_due_time().await),
                    _ => return None,
                })
            }
        };
        let answers = stream.unwrap().collect::<Vec<_>>().await;
        assert!(!answers.is_empty());
        Some(format!("{:?}", sorted(answers)))
    }
}

/// Whichever method another task or the next step calls first.
#[tokio::test]
async fn a_rollback_during_a_read_is_complete_for_the_next_call() {
    for method in 0.. {
        let indexes = Indexes::new();
        indexes.write_all(&starting_data()).await;
        let Some(before) = indexes.read(method).await else {
            break;
        };
        indexes.leave_an_undo_pending().await;
        assert_eq!(
            indexes.read(method).await.as_ref(),
            Some(&before),
            "{method}"
        );
    }
    for write in single_writes() {
        let (subject, twin) = (Indexes::new(), Indexes::new());
        for indexes in [&subject, &twin] {
            indexes.write_all(&starting_data()).await;
        }
        subject.leave_an_undo_pending().await;
        for indexes in [&subject, &twin] {
            indexes.write(&write).await;
        }
        assert_eq!(subject.dump().await, twin.dump().await, "{write:?}");
    }
    let indexes = Indexes::new();
    indexes.write_all(&starting_data()).await;
    let before = indexes.dump().await;
    for _ in 0..2 {
        // The next session starts from the undone state too.
        indexes.leave_an_undo_pending().await;
    }
    assert_eq!(indexes.dump().await, before);
}

#[tokio::test]
async fn an_index_set_comes_with_its_session() {
    for archive_enabled in [false, true] {
        let set = in_memory_index_set(archive_enabled);
        set.session_control.begin().await.unwrap();
        let element = node("b", 1, None);
        set.element_index
            .set_element(&element, &vec![0])
            .await
            .unwrap();
        let version = set
            .archive_index
            .get_element_as_at(&reference("b"), 1)
            .await;
        assert_eq!(version.is_ok_and(|v| v.is_some()), archive_enabled);
        set.session_control.rollback().unwrap();
        let stored = set.element_index.get_element(&reference("b")).await;
        assert!(stored.unwrap().is_none());
    }
}
