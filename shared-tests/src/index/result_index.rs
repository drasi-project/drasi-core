// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use drasi_core::{
    evaluation::{functions::aggregation::ValueAccumulator, variable_value::VariableValue},
    hashing::SpookyHasher,
    interface::{AccumulatorIndex, ResultIndex, ResultKey, ResultOwner, SessionControl},
    models::ElementReference,
};
use serde_json::json;

const OWNER: ResultOwner = ResultOwner::Function(1);
/// A set of numbers.
const SET: u64 = 7;

async fn set(subject: &impl ResultIndex, key: u64, value: i64) {
    let value = Some(ValueAccumulator::Count { value });
    let key = ResultKey::InputHash(key);
    subject.set(key, OWNER, value).await.expect("set failed");
}

async fn add(subject: &impl ResultIndex, number: f64) {
    let added = subject.increment_value_count(SET, number.into(), 1).await;
    added.expect("increment failed");
}

/// The counts of the keys 1 and 2, and the numbers of the set with how often each is in
/// it.
async fn seen(subject: &impl ResultIndex) -> ([Option<i64>; 2], Vec<(f64, isize)>) {
    let mut counts = [None; 2];
    for (key, count) in [1, 2].into_iter().zip(&mut counts) {
        let value = subject.get(&ResultKey::InputHash(key), &OWNER).await;
        *count = value.expect("get failed").map(|value| match value {
            ValueAccumulator::Count { value } => value,
            other => panic!("not a count: {other:?}"),
        });
    }
    let mut numbers = Vec::new();
    let mut last = None;
    while let Some((number, count)) = subject.get_next(SET, last).await.expect("next failed") {
        let again = subject.get_value_count(SET, number).await;
        assert_eq!(again.expect("count failed"), count);
        numbers.push((number.0, count));
        last = Some(number);
    }
    (counts, numbers)
}

/// A `clear` during a step is a part of the step: the step sees no accumulator and no
/// number any longer, neither a committed one nor one of its own, can store new ones,
/// and an undone step leaves all of them as they were. Without an open session it is
/// done at once. The result sequence stays.
pub async fn a_step_clears_the_results(
    subject: &impl ResultIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    let nothing = ([None, None], vec![]);
    session_control.begin().await.expect("begin failed");
    set(subject, 1, 10).await;
    add(subject, 1.5).await;
    add(subject, 2.5).await;
    subject.apply_sequence(77, "change").await.expect("apply");
    session_control.commit().await.expect("commit failed");
    let before = ([Some(10), None], vec![(1.5, 1), (2.5, 1)]);

    for is_undone in [true, false] {
        session_control.begin().await.expect("begin failed");
        assert_eq!(seen(subject).await, before);
        set(subject, 2, 20).await;
        add(subject, 1.5).await;
        add(subject, 3.5).await;
        let more = ([Some(10), Some(20)], vec![(1.5, 2), (2.5, 1), (3.5, 1)]);
        assert_eq!(seen(subject).await, more);
        AccumulatorIndex::clear(subject).await.expect("clear");
        assert_eq!(seen(subject).await, nothing);
        assert_eq!(subject.sequence().await.expect("sequence").sequence, 77);

        set(subject, 2, 30).await;
        add(subject, 1.5).await;
        let new = ([None, Some(30)], vec![(1.5, 1)]);
        assert_eq!(seen(subject).await, new);
        if is_undone {
            session_control.rollback().expect("rollback failed");
        } else {
            session_control.commit().await.expect("commit failed");
            session_control.begin().await.expect("begin failed");
            assert_eq!(seen(subject).await, new);
            session_control.commit().await.expect("commit failed");
        }
    }

    AccumulatorIndex::clear(subject).await.expect("clear");
    session_control.begin().await.expect("begin failed");
    assert_eq!(seen(subject).await, nothing);
    assert_eq!(subject.sequence().await.expect("sequence").sequence, 77);
    session_control.commit().await.expect("commit failed");
}

/// Two keys have two accumulators, also when the parts of the keys join to one text, and
/// an accumulator is never a set of numbers.
pub async fn keys_that_join_to_one_text_have_their_own_values(
    subject: &impl ResultIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    let mut keys = Vec::new();
    for (namespace, id) in super::JOINED_IDS.into_iter().flatten() {
        keys.push(ResultKey::Element(ElementReference::new(namespace, id)));
        for group in [json!([[namespace, id]]), json!([namespace, id])] {
            let group = group.as_array().expect("a list").iter().cloned();
            let group = group.map(VariableValue::from).collect();
            keys.push(ResultKey::GroupBy(Arc::new(group)));
        }
    }
    // A store can name an accumulator by this hash. The number of a set can be any one.
    let set_id = |key: &ResultKey| {
        let mut hasher = SpookyHasher::default();
        OWNER.hash(&mut hasher);
        key.hash(&mut hasher);
        hasher.finish()
    };

    session_control.begin().await.expect("begin failed");
    for (key, value) in keys.iter().zip(1..) {
        let count = Some(ValueAccumulator::Count { value });
        let set = subject.set(key.clone(), OWNER, count).await;
        set.expect("set failed");
        let number = (value as f64).into();
        let added = subject.increment_value_count(set_id(key), number, 1).await;
        added.expect("increment failed");
    }
    // In the step that wrote them, and in a later one.
    for _ in 0..2 {
        for (key, expected) in keys.iter().zip(1..) {
            let value = subject.get(key, &OWNER).await.expect("get failed");
            let Some(ValueAccumulator::Count { value }) = value else {
                panic!("not a count: {value:?}");
            };
            assert_eq!(value, expected, "{key:?}");
            let first = subject.get_next(set_id(key), None).await;
            let first = first.expect("next failed");
            assert_eq!(first, Some(((expected as f64).into(), 1)));
            let next = subject.get_next(set_id(key), first.map(|it| it.0)).await;
            assert_eq!(next.expect("next failed"), None);
        }
        session_control.commit().await.expect("commit failed");
        session_control.begin().await.expect("begin failed");
    }
    session_control.commit().await.expect("commit failed");
}

/// A set gives its numbers from the lowest to the highest, exactly as they were added:
/// also the negative ones with a fraction, the ones that are close together, and the
/// ends of the range. Zero is one number, whatever its sign.
pub async fn a_set_has_its_numbers_in_order(
    subject: &impl ResultIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    let smallest = f64::from_bits(1);
    let numbers = [
        f64::NEG_INFINITY,
        f64::MIN,
        -1e19,
        -3.0,
        -2.75,
        -2.25,
        -2.0,
        -1.75,
        -1.25,
        -1.0,
        -0.75,
        -0.25,
        -1e-12,
        -smallest,
        0.0,
        smallest,
        1e-12,
        0.25,
        0.3,
        0.1 + 0.2,
        0.75,
        1.0,
        1.25,
        1e19,
        f64::MAX,
        f64::INFINITY,
    ];
    let expected = numbers.map(|number| (number, 1)).to_vec();
    session_control.begin().await.expect("begin failed");
    // Not in their order: 7 has no divisor in common with the number of them.
    for index in 0..numbers.len() {
        add(subject, numbers[index * 7 % numbers.len()]).await;
    }
    // In the step that added them, and in a later one.
    for _ in 0..2 {
        assert_eq!(seen(subject).await.1, expected);
        for (between, next) in [(-2.5, -2.25), (-0.5, -0.25), (0.5, 0.75)] {
            let found = subject.get_next(SET, Some(f64::into(between))).await;
            assert_eq!(found.expect("next failed"), Some((next.into(), 1)));
        }
        session_control.commit().await.expect("commit failed");
        session_control.begin().await.expect("begin failed");
    }

    add(subject, -0.0).await;
    for zero in [0.0, -0.0] {
        let count = subject.get_value_count(SET, f64::into(zero)).await;
        assert_eq!(count.expect("count failed"), 2);
    }
    for (number, count) in [(-0.0, -2), (-1.75, -1), (f64::NEG_INFINITY, -1)] {
        let removed = subject.increment_value_count(SET, f64::into(number), count);
        removed.await.expect("increment failed");
    }
    let mut left = expected;
    left.retain(|(number, _)| ![0.0, -1.75, f64::NEG_INFINITY].contains(number));
    assert_eq!(seen(subject).await.1, left);
    session_control.commit().await.expect("commit failed");
    session_control.begin().await.expect("begin failed");
    assert_eq!(seen(subject).await.1, left);
    session_control.commit().await.expect("commit failed");
}
