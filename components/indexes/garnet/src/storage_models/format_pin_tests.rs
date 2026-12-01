// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Pins the exact bytes this index stores for each storage model. A change
//! here breaks existing databases and needs a new storage format version.

use std::sync::Arc;

use chrono::{Duration as ChronoDuration, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use drasi_core::evaluation::functions::aggregation::ValueAccumulator;
use drasi_core::evaluation::variable_value::{duration::Duration, VariableValue};
use drasi_core::interface::FutureElementRef;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue,
};
use prost::Message;

use super::{
    StoredElement, StoredElementContainer, StoredFutureElementRef,
    StoredFutureElementRefWithContext, StoredValueAccumulator, StoredValueAccumulatorContainer,
    StoredValueMap,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect()
}

fn properties(value: ElementValue) -> ElementPropertyMap {
    let mut map = ElementPropertyMap::new();
    map.insert("p", value);
    map
}

fn precise_datetime() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2024, 6, 15)
        .expect("date")
        .and_hms_nano_opt(10, 30, 45, 123_456_789)
        .expect("time")
}

fn typed(value: VariableValue) -> ElementValue {
    (&value).try_into().expect("typed value")
}

fn nested(levels: usize) -> ElementValue {
    (0..levels).fold(ElementValue::Integer(7), |inner, _| {
        ElementValue::List(vec![inner])
    })
}

fn reference(id: &str) -> ElementReference {
    ElementReference::new("source", id)
}

/// One-property maps of every stored value kind, with their stored bytes.
fn values() -> Vec<(&'static str, ElementValue, &'static str)> {
    let zoned = FixedOffset::east_opt(5 * 3600 + 1800)
        .expect("offset")
        .from_local_datetime(&precise_datetime())
        .single()
        .expect("zoned");
    let mut object = ElementPropertyMap::new();
    object.insert("k", ElementValue::Integer(2));
    vec![
        (
            "null",
            ElementValue::Null,
            "0a070a017012024a00",
        ),
        (
            "bool",
            ElementValue::Bool(true),
            "0a070a017012020801",
        ),
        (
            "integer",
            ElementValue::Integer(-42),
            "0a100a0170120b18d6ffffffffffffffff01",
        ),
        (
            "float",
            ElementValue::Float(1.5.into()),
            "0a0e0a0170120911000000000000f83f",
        ),
        (
            "string",
            ElementValue::String(Arc::from("héllo")),
            "0a0d0a01701208220668c3a96c6c6f",
        ),
        (
            "list",
            ElementValue::List(vec![
                ElementValue::Integer(1),
                ElementValue::String(Arc::from("a")),
            ]),
            "0a100a0170120b2a090a0218010a03220161",
        ),
        (
            "object",
            ElementValue::Object(object),
            "0a100a0170120b32090a070a016b12021802",
        ),
        (
            "local_datetime",
            ElementValue::LocalDateTime(precise_datetime()),
            "0a120a0170120d3a0b08d5dab5b30610959aef3a",
        ),
        (
            "zoned_datetime",
            ElementValue::ZonedDateTime(zoned),
            "0a160a01701211420f08fdbfb4b30610959aef3a18d89a01",
        ),
        (
            "typed_date",
            typed(VariableValue::Date(
                NaiveDate::from_ymd_opt(2024, 2, 29).expect("date"),
            )),
            "0a1d0a017012185216080000000a00000000000000323032342d30322d3239",
        ),
        (
            "typed_duration",
            typed(VariableValue::Duration(Duration::new(
                ChronoDuration::milliseconds(90_061_001),
                1,
                2,
            ))),
            "0a270a0170122252200d000000cd5f01000000000040420f0001000000000000000200000000000000",
        ),
        (
            "nested",
            nested(17),
            "0a5f0a0170125a2a580a562a540a522a500a4e2a4c0a4a2a480a462a440a422a400a3e2a3c0a3a2a380a362a340a322a300a2e2a2c0a2a2a280a262a240a222a200a1e2a1c0a1a5a18050000000100000000000000030000000700000000000000",
        ),
    ]
}

#[test]
fn stored_value_bytes_are_pinned() {
    let mut mismatches = Vec::new();
    for (name, value, expected) in values() {
        let map = properties(value.clone());
        let bytes = StoredValueMap::try_from(&map)
            .expect("store")
            .encode_to_vec();
        if hex(&bytes) != expected {
            mismatches.push(format!("{name}: {}", hex(&bytes)));
            continue;
        }
        let decoded = StoredValueMap::decode(unhex(expected).as_slice()).expect("decode");
        assert_eq!(
            ElementPropertyMap::try_from(decoded).expect("read"),
            map,
            "{name}"
        );
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

fn metadata(id: &str) -> ElementMetadata {
    ElementMetadata {
        reference: reference(id),
        labels: Arc::from(vec![Arc::from("A"), Arc::from("B")]),
        effective_from: 1_234_567,
    }
}

#[test]
fn stored_element_bytes_are_pinned() {
    let elements = [
        (
            "node",
            Element::Node {
                metadata: metadata("n1"),
                properties: properties(ElementValue::Integer(5)),
            },
            "0a250a180a0c0a06736f7572636512026e311201411201421887ad4b12090a070a017012021805",
        ),
        (
            "relation",
            Element::Relation {
                metadata: metadata("r1"),
                properties: properties(ElementValue::String(Arc::from("x"))),
                in_node: reference("n1"),
                out_node: reference("n2"),
            },
            "12420a180a0c0a06736f75726365120272311201411201421887ad4b120a0a080a017012032201781a0c0a06736f7572636512026e31220c0a06736f7572636512026e32",
        ),
    ];
    let mut mismatches = Vec::new();
    for (name, element, expected) in elements {
        let container = StoredElementContainer {
            element: Some(StoredElement::try_from(&element).expect("store")),
        };
        let bytes = container.encode_to_vec();
        if hex(&bytes) != expected {
            mismatches.push(format!("{name}: {}", hex(&bytes)));
            continue;
        }
        let decoded = StoredElementContainer::decode(unhex(expected).as_slice()).expect("decode");
        let read = Element::try_from(decoded.element.expect("element")).expect("read");
        assert_eq!(read, element, "{name}");
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn stored_accumulator_bytes_are_pinned() {
    let accumulators = [
        (
            "sum",
            ValueAccumulator::Sum { value: 2.5 },
            "090000000000000440",
        ),
        (
            "avg",
            ValueAccumulator::Avg {
                sum: 10.0,
                count: 4,
            },
            "120b0900000000000024401004",
        ),
        (
            "count",
            ValueAccumulator::Count { value: -3 },
            "18fdffffffffffffffff01",
        ),
        (
            "time_marker",
            ValueAccumulator::TimeMarker {
                timestamp: 1_700_000_000_000,
            },
            "2080d095ffbc31",
        ),
        (
            "signature",
            ValueAccumulator::Signature(u64::MAX - 1),
            "28feffffffffffffffff01",
        ),
        (
            "linear_gradient",
            ValueAccumulator::LinearGradient {
                count: 3,
                mean_x: 1.0,
                mean_y: 2.0,
                m2: 0.5,
                cov: -0.25,
            },
            "3226080311000000000000f03f19000000000000004021000000000000e03f29000000000000d0bf",
        ),
        (
            "value",
            ValueAccumulator::Value(ElementValue::LocalDateTime(precise_datetime())),
            "3a0d3a0b08d5dab5b30610959aef3a",
        ),
        (
            "map",
            ValueAccumulator::Map(properties(ElementValue::Bool(false))),
            "42090a070a017012020800",
        ),
    ];
    let mut mismatches = Vec::new();
    for (name, accumulator, expected) in accumulators {
        let stored = StoredValueAccumulator::try_from(accumulator.clone()).expect("store");
        let serialized = hex(&stored.serialize());
        let container = StoredValueAccumulatorContainer {
            value: Some(stored),
        };
        let bytes = container.encode_to_vec();
        if hex(&bytes) != expected || serialized != expected {
            mismatches.push(format!("{name}: {}", hex(&bytes)));
            continue;
        }
        let decoded =
            StoredValueAccumulatorContainer::decode(unhex(expected).as_slice()).expect("decode");
        let read = ValueAccumulator::try_from(decoded.value.expect("value")).expect("read");
        assert_eq!(format!("{read:?}"), format!("{accumulator:?}"), "{name}");
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

fn future_ref() -> FutureElementRef {
    FutureElementRef {
        element_ref: reference("n1"),
        original_time: 1_000,
        due_time: 61_000,
        group_signature: 0xfeed_beef,
    }
}

#[test]
fn stored_future_bytes_are_pinned() {
    let stored = StoredFutureElementRef::from(future_ref());
    assert_eq!(
        hex(&stored.encode_to_vec()),
        "0a0c0a06736f7572636512026e3110e80718c8dc03"
    );
    let with_context = StoredFutureElementRefWithContext::from((future_ref(), 3));
    assert_eq!(
        hex(&with_context.encode_to_vec()),
        "0a150a0c0a06736f7572636512026e3110e80718c8dc0310effdb6f70f1803"
    );
    let decoded =
        StoredFutureElementRefWithContext::decode(with_context.encode_to_vec().as_slice())
            .expect("decode");
    assert_eq!(FutureElementRef::from(&decoded), future_ref());
}
