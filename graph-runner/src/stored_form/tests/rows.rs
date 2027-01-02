// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Each row alone: its bytes and its key.

use std::{collections::BTreeSet, sync::Arc};

use drasi_contracts::contract::{
    graph_side, Changes, Item, Node, RecordId, Relation, Row, SourceTime,
};
use drasi_core_types::{data_value::DataValue, models::ElementValue};
use drasi_graph_flow::{Phase, Place as Position, Switch};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::{watch::Trace, world::Origin};

/// A value of every kind that a property can have.
fn values() -> Vec<ElementValue> {
    let typed = [
        json!({"Unsigned": u64::MAX}),
        json!({"Date": "2026-12-30"}),
        json!({"LocalTime": "23:59:59.123456789"}),
        json!({"ZonedTime": ["12:00:00", -3600]}),
        json!({"ZonedDateTime": ["2026-12-30T12:00:00.5+01:00", "Europe/Paris"]}),
        json!({"Duration": {"seconds": -5, "nanos": -7, "years": 1, "months": 14}}),
        json!({"Range": [null, 5]}),
        json!({"Element": {"Node": {
            "metadata": {
                "reference": {"namespace": "shop", "element_id": "1"},
                "labels": ["Order"],
                "effective_from": 42
            },
            "properties": {"values": {"total": {"Integer": 5}}}
        }}}),
        json!({"Metadata": {
            "reference": {"namespace": "shop", "element_id": "1"},
            "labels": [],
            "effective_from": 0
        }}),
        json!({"Reference": {"namespace": "shop", "element_id": "1"}}),
        json!("Awaiting"),
    ];
    let typed = typed.map(|value| {
        serde_json::from_value::<DataValue>(value.clone())
            .unwrap_or_else(|error| panic!("{value}: {error}"));
        json!({ "Typed": value })
    });
    let plain = [
        json!("Null"),
        json!({"Bool": true}),
        json!({"Integer": i64::MIN}),
        json!({"Integer": 0}),
        json!({"Integer": i64::MAX}),
        json!({"String": ""}),
        json!({"String": "2026-12-30"}),
        json!({"LocalDateTime": "2026-12-30T12:00:00.000000001"}),
        json!({"ZonedDateTime": "2026-12-30T12:00:00-08:00"}),
    ];
    let values = plain.into_iter().chain(typed);
    let mut values: Vec<ElementValue> = values
        .map(|value| {
            serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{value}: {e}"))
        })
        .collect();
    let nan = f64::from_bits(0x7FF8_0000_0000_1234);
    let floats = [0.1, -0.0, f64::MIN_POSITIVE, f64::INFINITY, nan];
    values.extend(floats.map(|float| ElementValue::Float(float.into())));
    let mut object = drasi_core_types::models::ElementPropertyMap::new();
    for (at, value) in values.iter().enumerate() {
        object.insert(&format!("p{at}"), value.clone());
    }
    values.push(ElementValue::List(values.clone()));
    values.push(ElementValue::Object(object));
    values
}

fn any_item(random: &mut Random, values: &[ElementValue]) -> Item {
    macro_rules! with_properties {
        ($item:expr) => {{
            let mut item = $item;
            for _ in 0..random.below(12) {
                let value = random.one_of(values).clone();
                item = item.set(&random.text(), value);
            }
            item.into()
        }};
    }
    match random.below(3) {
        0 => {
            let mut node = Node::new(random.text(), random.text());
            for _ in 0..random.below(3) {
                node = node.and_label(random.text());
            }
            with_properties!(node)
        }
        1 => with_properties!(Relation::new(
            random.text(),
            random.text(),
            random.text(),
            random.text()
        )),
        _ => with_properties!(Row::new(random.text())),
    }
}

fn any_change(random: &mut Random, values: &[ElementValue]) -> Change {
    let mut change = match random.below(3) {
        0 => Change::insert(any_item(random, values)),
        1 => Change::update(any_item(random, values)),
        _ => Change::delete(random.text()),
    };
    if random.below(2) == 0 {
        change = change.with_before(any_item(random, values));
    }
    match random.maybe() {
        Some(time) => change.at(SourceTime::from_millis(time)),
        None => change,
    }
}

fn any_id(random: &mut Random, links: usize) -> RecordId {
    let mut link = |cause| {
        let component = ComponentId::from_uuid(Uuid::from_u128(
            u128::from(random.any()) << 64 | u128::from(random.any()),
        ));
        let position = graph_side::position(random.any(), random.any());
        graph_side::record_id(component, random.text(), position, cause)
    };
    let first = link(None);
    (1..links).fold(first, |cause, _| link(Some(cause)))
}

fn record(random: &mut Random, id: RecordId, changes: Changes) -> Record<Stored> {
    Record {
        number: random.any(),
        epoch: random.any(),
        step: random.any(),
        source_time: random.any(),
        graph_time: random.any(),
        payload: Stored {
            id,
            changes: changes.into(),
            log_position: random.maybe(),
            origin: Some(Arc::new(Origin {
                accepted: Some(1),
                trace: Trace::NotSampled,
            })),
        },
    }
}

/// The record comes back as it was, without the time and the trace of its push. Its bytes do too,
/// so also what two equal values can differ in, such as the sign of a zero.
fn comes_back(record: &Record<Stored>) {
    let bytes = values::record_to_bytes(record).expect("the bytes");
    let back = values::record_from_bytes((record.epoch, record.number), &bytes);
    let back = back.expect("the record");
    assert_eq!(back, *record);
    assert!(back.payload.origin.is_none());
    assert_eq!(values::record_to_bytes(&back).expect("the bytes"), bytes);
}

#[test]
fn a_record_comes_back_with_a_value_of_every_kind() {
    let mut random = Random(1);
    for value in values() {
        let node = Node::new("Order", "1").set("value", value.clone());
        let before = Node::new("Order", "1").set("value", value);
        let change = Change::update(node).with_before(before);
        let id = any_id(&mut random, 1);
        comes_back(&record(&mut random, id, vec![change]));
    }
}

#[test]
fn any_record_comes_back() {
    let values = values();
    let mut random = Random(2);
    for _ in 0..2_000 {
        let links = 1 + random.below(12);
        let id = any_id(&mut random, links);
        let count = random.below(5);
        let changes = (0..count).map(|_| any_change(&mut random, &values));
        let changes = changes.collect();
        comes_back(&record(&mut random, id, changes));
    }
}

/// A record without a change, a long chain, a notice and starting data, as the runner makes
/// them.
#[test]
fn the_unusual_records_come_back() {
    let mut random = Random(3);
    let epochs = Epochs::new(MADE_AT);
    let long = any_id(&mut random, 1_000);
    comes_back(&record(&mut random, long, Vec::new()));
    let notice = Change::insert(Row::new("look")).at(SourceTime::from_millis(5));
    let place = epochs.of_output(1, 1);
    let of_a_notice = graph_side::record_id(id("big-orders"), "due", place, None);
    comes_back(&record(&mut random, of_a_notice, vec![notice]));
    let order = Node::new("Order", "1").set("total", 100);
    let order = Change::insert(order).at(SourceTime::default());
    let of_a_load = graph_side::record_id(id("big-orders"), "in", epochs.of_load(3, 1), None);
    comes_back(&record(&mut random, of_a_load, vec![order]));
}

#[test]
fn every_row_of_the_flow_comes_back() {
    fn both<T: Serialize + for<'a> Deserialize<'a>>(row: &T) -> T {
        let bytes = values::to_bytes("a row", row).expect("the bytes");
        values::from_bytes("a row", &bytes).expect("the row")
    }
    let mut random = Random(4);
    for _ in 0..2_000 {
        let row = StoredComponent {
            switch: *random.one_of(&[Switch::On, Switch::Off, Switch::Draining]),
            drain_at: random.any(),
            phase: *random.one_of(&[Phase::New, Phase::Loading, Phase::Ready]),
            since: random.maybe(),
            epoch: random.any(),
            steps: random.any(),
            made: random.any(),
            passed: random.any(),
            lates: random.any(),
        };
        assert_eq!(both(&ComponentRow(row)).0, row);
        let row = StoredReading {
            place: *random.one_of(&[Position::None, Position::Placed, Position::Lost]),
            in_error: random.below(2) == 0,
            done: random.any(),
        };
        assert_eq!(both(&ReadingRow(row)).0, row);
        let made_at = GraphTime::from_millis(random.any());
        let (graph_time, epochs) = (random.any(), Epochs::new(made_at).to_store(random.any()));
        let back = both(&GraphRow { graph_time, epochs });
        assert_eq!((back.graph_time, back.epochs), (graph_time, epochs));
        let (size, base) = (random.below(usize::MAX), random.any());
        let back = both(&BufferRow { size, base });
        assert_eq!((back.size, back.base), (size, base));
        let value: Vec<u8> = (0..random.below(300)).map(|byte| byte as u8).collect();
        let (epoch, step) = (random.any(), random.any());
        let row = PartRow {
            epoch,
            step,
            value: &value,
        };
        let bytes = values::to_bytes("a part", &row).expect("the bytes");
        let back: PartRow<'_> = values::from_bytes("a part", &bytes).expect("the part");
        assert_eq!((back.epoch, back.step, back.value), (epoch, step, &*value));
    }
}

// ---- The keys

/// The raw order of the keys of a buffer is the order of its records, across an epoch too.
#[test]
fn the_keys_of_the_records_have_the_order_of_the_buffer() {
    let numbers = [
        0,
        1,
        2,
        9,
        10,
        255,
        256,
        65_535,
        65_536,
        u64::MAX - 1,
        u64::MAX,
    ];
    let of = BufferOf {
        member: member("orders"),
        port: "out".to_owned(),
    };
    let places = numbers.map(|epoch| numbers.map(|number| (epoch, number)));
    let keys: Vec<_> = places
        .as_flattened()
        .iter()
        .map(|(epoch, number)| keys::of_record(&of, *epoch, *number))
        .collect();
    assert!(keys.is_sorted_by(|one, next| one < next));
}

/// Members and names of which one is the beginning of another, and every byte value.
fn all_keys() -> Vec<(Vec<u8>, Key)> {
    let mut uuids: Vec<Uuid> = (0..=255).map(|byte| Uuid::from_bytes([byte; 16])).collect();
    uuids.truncate(256);
    let some = [uuids[0], uuids[1], uuids[255]];
    let members = |uuids: &[Uuid]| -> Vec<Member> {
        let both = uuids.iter().flat_map(|uuid| {
            [false, true].map(|is_for_notices| Member {
                component: ComponentId::from_uuid(*uuid),
                is_for_notices,
            })
        });
        both.collect()
    };
    let mut ports: Vec<String> = ["", "1", "out", "out1", "out1x", "\0", "\0\0", "\0\0\0\u{1}"]
        .map(str::to_owned)
        .to_vec();
    ports.push("o".repeat(256));
    ports.push((0..=127u8).map(char::from).collect());
    let mut keys = vec![(vec![keys::GRAPH], Key::Graph)];
    for member in members(&uuids) {
        for (row, key) in [
            (keys::COMPONENT, Key::Component(member.clone())),
            (keys::EPOCH, Key::Epoch(member.clone())),
            (keys::PART, Key::Part(member.clone())),
        ] {
            keys.push((keys::of_member(row, &member), key));
        }
    }
    for member in members(&some) {
        for port in &ports {
            let buffer = BufferOf {
                member: member.clone(),
                port: port.clone(),
            };
            let key = keys::of_buffer(keys::BUFFER, &buffer);
            keys.push((key, Key::Buffer(buffer.clone())));
            for (epoch, number) in [(0, 0), (0, 1), (1, 0), (256, 1), (u64::MAX, u64::MAX)] {
                let key = keys::of_record(&buffer, epoch, number);
                keys.push((key, Key::Record(buffer.clone(), epoch, number)));
            }
            for reader in members(&some) {
                for in_port in &ports {
                    let input = InputOf {
                        reader: reader.clone(),
                        port: in_port.clone(),
                        from: buffer.clone(),
                    };
                    keys.push((keys::of_input(&input), Key::Reading(input)));
                }
            }
        }
    }
    keys
}

#[test]
fn no_two_rows_have_one_key_and_none_is_the_beginning_of_another() {
    let mut keys = all_keys();
    for (key, parts) in &keys {
        assert_eq!(keys::read(key).as_ref(), Some(parts));
    }
    keys.sort_by(|(one, _), (other, _)| one.cmp(other));
    for pair in keys.windows(2) {
        // In this order a key stands just before the first one that begins with it.
        assert!(
            !pair[1].0.starts_with(&pair[0].0),
            "{:?} {:?}",
            pair[0],
            pair[1]
        );
    }
}

/// What a component or a buffer drops is only its own.
#[test]
fn the_beginning_of_the_keys_of_one_buffer_fits_no_other() {
    let all = all_keys();
    let records = all.iter().filter_map(|(key, parts)| match parts {
        Key::Record(buffer, ..) => Some((key, buffer)),
        _ => None,
    });
    let records: Vec<_> = records.collect();
    let buffers: BTreeSet<_> = records.iter().map(|(_, buffer)| *buffer).collect();
    for own in buffers {
        let of_buffer = keys::of_buffer(keys::RECORD, own);
        let of_member = keys::of_member(keys::RECORD, &own.member);
        for (key, buffer) in &records {
            assert_eq!(key.starts_with(&of_buffer), *buffer == own);
            assert_eq!(key.starts_with(&of_member), buffer.member == own.member);
        }
    }
}

#[test]
fn a_key_that_this_code_did_not_make_is_refused() {
    let member = keys::of_member(keys::COMPONENT, &member("orders"));
    let longer = [&*member, &[0]].concat();
    let shorter = member[..member.len() - 1].to_vec();
    for key in [vec![], vec![keys::PART + 1], longer, shorter] {
        let read = StoredGraph::read([(key.clone(), vec![values::VERSION])]);
        assert!(matches!(read, Err(FormError::UnknownKey(found)) if found == key));
    }
}

// ---- The ids

/// C9: another component, port, epoch, number or cause is another id, and gives other bytes.
#[test]
fn c9_two_different_records_never_have_one_id() {
    let epochs = Epochs::new(MADE_AT);
    let later = Epochs::from_stored(epochs.to_store(7));
    let mut ids = Vec::new();
    let mut causes = vec![None];
    for _ in 0..2 {
        let mut next = Vec::new();
        for cause in &causes {
            for name in ["orders", "orders1"] {
                for port in ["due", "due1"] {
                    for n in [1, 2] {
                        for place in [
                            epochs.of_output(n, 1),
                            epochs.of_output(1, n + 1),
                            epochs.of_load(n, 1),
                            // The loads of the next process.
                            later.of_load(n, 1),
                        ] {
                            let cause: Option<RecordId> = cause.clone();
                            next.push(graph_side::record_id(id(name), port, place, cause));
                        }
                    }
                }
            }
        }
        ids.extend(next.iter().cloned());
        causes = next.into_iter().map(Some).collect();
    }
    let count = ids.len();
    let bytes = ids.into_iter().map(|id| {
        let record = Record {
            number: 1,
            epoch: 1,
            step: 1,
            source_time: 0,
            graph_time: 0,
            payload: Stored {
                id: id.clone(),
                changes: Vec::new().into(),
                log_position: None,
                origin: None,
            },
        };
        comes_back(&record);
        values::record_to_bytes(&record).expect("the bytes")
    });
    assert_eq!(bytes.collect::<BTreeSet<_>>().len(), count);
    assert_eq!(count, 32 + 32 * 32);
}

/// A16: the numbers of the store give the same ids in every process, whatever its clock says,
/// and a load never gets the number of an earlier one.
#[test]
fn a16_c9_the_same_stored_numbers_give_the_same_ids_in_two_processes() {
    let first = Epochs::new(MADE_AT);
    let stored = first.to_store(3);
    let (second, third) = (Epochs::from_stored(stored), Epochs::from_stored(stored));
    for (epoch, number) in [(1, 1), (1, 2), (9, 1)] {
        let place = first.of_output(epoch, number);
        assert_eq!(second.of_output(epoch, number), place);
        assert_eq!(third.of_output(epoch, number), place);
        assert_eq!(second.of_load(epoch, number), third.of_load(epoch, number));
    }
    assert_eq!(second.of_load(1, 1), first.of_load(4, 1));
    // Nothing was loaded: the next process stores what it got.
    assert_eq!(second.to_store(0), stored);
    assert_eq!(second.to_store(2), first.to_store(5));
}
