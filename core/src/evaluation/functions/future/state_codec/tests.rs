// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

use chrono::DateTime;
use drasi_query_ast::ast;
use serde_json::json;

use crate::evaluation::variable_value::float::Float;
use crate::evaluation::variable_value::integer::Integer;
use crate::evaluation::variable_value::zoned_datetime::ZonedDateTime;

fn stored(value: serde_json::Value) -> ElementValue {
    ElementValue::from(&value)
}

fn state(entries: &[(&str, ElementValue)]) -> ElementPropertyMap {
    let mut map = ElementPropertyMap::new();
    for (key, value) in entries {
        map.insert(key, value.clone());
    }
    map
}

fn date(y: i32, m: u32, d: u32) -> VariableValue {
    VariableValue::Date(NaiveDate::from_ymd_opt(y, m, d).unwrap())
}

fn time(h: u32, m: u32, s: u32, nanos: u32) -> NaiveTime {
    NaiveTime::from_hms_nano_opt(h, m, s, nanos).unwrap()
}

fn zoned_time(time: NaiveTime, offset_secs: i32) -> VariableValue {
    VariableValue::ZonedTime(ZonedTime::new(
        time,
        FixedOffset::east_opt(offset_secs).unwrap(),
    ))
}

fn duration(delta: TimeDelta, years: i64, months: i64) -> VariableValue {
    VariableValue::Duration(Duration::new(delta, years, months))
}

fn variable_object(entries: Vec<(&str, VariableValue)>) -> VariableValue {
    VariableValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn metadata(effective_from: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("src", "e1"),
        labels: Arc::new([Arc::from("A"), Arc::from("B")]),
        effective_from,
    }
}

fn properties_with_type_key() -> ElementPropertyMap {
    state(&[
        (TYPE_KEY, stored(json!("Date"))),
        ("days", stored(json!(1))),
        ("name", stored(json!("x"))),
    ])
}

fn node(properties: ElementPropertyMap) -> VariableValue {
    VariableValue::Element(Arc::new(Element::Node {
        metadata: metadata(1_700_000_000_000),
        properties,
    }))
}

fn relation(properties: ElementPropertyMap) -> VariableValue {
    VariableValue::Element(Arc::new(Element::Relation {
        metadata: metadata(1_700_000_000_000),
        in_node: ElementReference::new("src", "n1"),
        out_node: ElementReference::new("src", "n2"),
        properties,
    }))
}

fn list_range(start: RangeBound, end: RangeBound) -> VariableValue {
    VariableValue::ListRange(ListRange { start, end })
}

fn expression() -> VariableValue {
    VariableValue::Expression(ast::Expression::UnaryExpression(
        ast::UnaryExpression::Literal(ast::Literal::Null),
    ))
}

fn assert_round_trip(name: &str, value: &VariableValue) {
    let encoded = encode(value).unwrap();
    let decoded = decode(&encoded).unwrap();
    assert_eq!(&decoded, value, "{name}");
    assert_eq!(encode(&decoded).unwrap(), encoded, "{name}: not canonical");
}

#[test]
fn new_types_round_trip() {
    let cases = vec![
        ("min date", VariableValue::Date(NaiveDate::MIN)),
        ("max date", VariableValue::Date(NaiveDate::MAX)),
        ("date", date(2024, 1, 1)),
        (
            "leap second",
            VariableValue::LocalTime(time(23, 59, 59, 1_500_000_000)),
        ),
        (
            "local time nanos",
            VariableValue::LocalTime(time(12, 34, 56, 123_456_789)),
        ),
        ("max east offset", zoned_time(time(1, 2, 3, 4), 86_399)),
        ("max west offset", zoned_time(time(1, 2, 3, 4), -86_399)),
        (
            "zoned leap second",
            zoned_time(time(23, 59, 59, 1_999_999_999), 3_600),
        ),
        ("zero duration", duration(TimeDelta::zero(), 0, 0)),
        ("+1 ns", duration(TimeDelta::nanoseconds(1), 0, 0)),
        ("-1 ns", duration(TimeDelta::nanoseconds(-1), 0, 0)),
        ("+1.5 s", duration(TimeDelta::milliseconds(1_500), 0, 0)),
        ("-1.5 s", duration(TimeDelta::milliseconds(-1_500), 0, 0)),
        ("min duration", duration(TimeDelta::MIN, 0, 0)),
        (
            "min duration + 1 ns",
            duration(TimeDelta::MIN + TimeDelta::nanoseconds(1), 0, 0),
        ),
        ("max duration", duration(TimeDelta::MAX, 0, 0)),
        (
            "negative years and months",
            duration(TimeDelta::seconds(5), -3, -7),
        ),
        (
            "element reference",
            VariableValue::ElementReference(ElementReference::new("src", "e1")),
        ),
        (
            "metadata with max effective_from",
            VariableValue::ElementMetadata(metadata(u64::MAX)),
        ),
        ("node", node(properties_with_type_key())),
        ("relation", relation(properties_with_type_key())),
        ("awaiting", VariableValue::Awaiting),
        (
            "bounded range",
            list_range(RangeBound::Index(1), RangeBound::Index(3)),
        ),
        (
            "range without end",
            list_range(RangeBound::Index(-2), RangeBound::Unbounded),
        ),
        (
            "range without start",
            list_range(RangeBound::Unbounded, RangeBound::Index(2)),
        ),
        (
            "unbounded range",
            list_range(RangeBound::Unbounded, RangeBound::Unbounded),
        ),
        (
            "range with i64 limits",
            list_range(RangeBound::Index(i64::MIN), RangeBound::Index(i64::MAX)),
        ),
    ];
    for (name, value) in &cases {
        assert_round_trip(name, value);
    }
}

#[test]
fn duration_parts_round_toward_zero() {
    let encoded = encode(&duration(TimeDelta::milliseconds(-1_500), 0, 0)).unwrap();
    let ElementValue::Object(map) = encoded else {
        panic!("expected an object");
    };
    assert_eq!(map.get("secs"), Some(&ElementValue::Integer(-1)));
    assert_eq!(map.get("nanos"), Some(&ElementValue::Integer(-500_000_000)));
}

#[test]
fn envelope_formats_are_pinned() {
    let element_metadata = json!({
        "reference": {"namespace": "src", "element_id": "e1"},
        "labels": ["A", "B"],
        "effective_from": "1700000000000",
    });
    let cases = vec![
        (
            "Date",
            date(2024, 1, 1),
            json!({TYPE_KEY: "Date", "days": 738_886}),
        ),
        (
            "LocalTime",
            VariableValue::LocalTime(time(12, 34, 56, 123_456_789)),
            json!({TYPE_KEY: "LocalTime", "secs": 45_296, "nanos": 123_456_789}),
        ),
        (
            "ZonedTime",
            zoned_time(time(12, 34, 56, 0), -3_600),
            json!({TYPE_KEY: "ZonedTime", "secs": 45_296, "nanos": 0, "offset": -3_600}),
        ),
        (
            "Duration",
            duration(TimeDelta::milliseconds(-1_500), -1, 2),
            json!({
                TYPE_KEY: "Duration",
                "years": -1,
                "months": 2,
                "secs": -1,
                "nanos": -500_000_000,
            }),
        ),
        (
            "ElementReference",
            VariableValue::ElementReference(ElementReference::new("src", "e1")),
            json!({TYPE_KEY: "ElementReference", "namespace": "src", "element_id": "e1"}),
        ),
        (
            "ElementMetadata",
            VariableValue::ElementMetadata(metadata(1_700_000_000_000)),
            json!({
                TYPE_KEY: "ElementMetadata",
                "reference": {"namespace": "src", "element_id": "e1"},
                "labels": ["A", "B"],
                "effective_from": "1700000000000",
            }),
        ),
        (
            "Node",
            node(state(&[("name", stored(json!("x")))])),
            json!({
                TYPE_KEY: "Node",
                "metadata": element_metadata,
                "properties": {"name": "x"},
            }),
        ),
        (
            "Relation",
            relation(state(&[("name", stored(json!("x")))])),
            json!({
                TYPE_KEY: "Relation",
                "metadata": element_metadata,
                "in_node": {"namespace": "src", "element_id": "n1"},
                "out_node": {"namespace": "src", "element_id": "n2"},
                "properties": {"name": "x"},
            }),
        ),
        (
            "Awaiting",
            VariableValue::Awaiting,
            json!({TYPE_KEY: "Awaiting"}),
        ),
        (
            "ListRange",
            list_range(RangeBound::Index(1), RangeBound::Unbounded),
            json!({TYPE_KEY: "ListRange", "start": 1, "end": null}),
        ),
        (
            "Object",
            variable_object(vec![
                (TYPE_KEY, VariableValue::String("Date".to_string())),
                ("days", VariableValue::Integer(Integer::from(1))),
            ]),
            json!({TYPE_KEY: "Object", "value": {TYPE_KEY: "Date", "days": 1}}),
        ),
    ];
    for (name, value, expected) in cases {
        assert_eq!(encode(&value).unwrap(), stored(expected), "{name}");
    }
}

#[test]
fn supported_values_keep_their_stored_form() {
    let local = NaiveDate::from_ymd_opt(2024, 1, 1)
        .unwrap()
        .and_hms_nano_opt(12, 0, 0, 123_456_789)
        .unwrap();
    let zoned = DateTime::parse_from_rfc3339("2024-01-01T12:00:00+01:00").unwrap();
    let cases = vec![
        ("null", VariableValue::Null, ElementValue::Null),
        ("bool", VariableValue::Bool(true), ElementValue::Bool(true)),
        (
            "integer",
            VariableValue::Integer(Integer::from(-42)),
            ElementValue::Integer(-42),
        ),
        (
            "integer above i64::MAX",
            VariableValue::Integer(Integer::from(u64::MAX)),
            // Stored losslessly as a typed value, not truncated.
            ElementValue::Typed(Box::new(
                crate::models::TypedElementValue::try_from(
                    drasi_core_types::data_value::DataValue::encode(&VariableValue::Integer(
                        Integer::from(u64::MAX),
                    ))
                    .unwrap(),
                )
                .unwrap(),
            )),
        ),
        (
            "float",
            VariableValue::Float(Float::from(1.5)),
            ElementValue::Float(1.5.into()),
        ),
        (
            "NaN",
            VariableValue::Float(Float::from(f64::NAN)),
            // Kept as is, not replaced with zero.
            ElementValue::Float(f64::NAN.into()),
        ),
        (
            "infinity",
            VariableValue::Float(Float::from(f64::INFINITY)),
            // Kept as is, not replaced with zero.
            ElementValue::Float(f64::INFINITY.into()),
        ),
        (
            "negative infinity",
            VariableValue::Float(Float::from(f64::NEG_INFINITY)),
            // Kept as is, not replaced with zero.
            ElementValue::Float(f64::NEG_INFINITY.into()),
        ),
        (
            "string",
            VariableValue::String("hello".to_string()),
            stored(json!("hello")),
        ),
        (
            "local datetime",
            VariableValue::LocalDateTime(local),
            ElementValue::LocalDateTime(local),
        ),
        (
            "zoned datetime with zone name",
            VariableValue::ZonedDateTime(ZonedDateTime::new(
                zoned,
                Some("Europe/Berlin".to_string()),
            )),
            // The zone name is kept, as a typed value.
            ElementValue::Typed(Box::new(
                crate::models::TypedElementValue::try_from(
                    drasi_core_types::data_value::DataValue::encode(&VariableValue::ZonedDateTime(
                        ZonedDateTime::new(zoned, Some("Europe/Berlin".to_string())),
                    ))
                    .unwrap(),
                )
                .unwrap(),
            )),
        ),
    ];
    for (name, value, expected) in cases {
        let unversioned: ElementValue = (&value).try_into().unwrap();
        let encoded = encode(&value).unwrap();
        assert_eq!(encoded, unversioned, "{name}");
        assert_eq!(encoded, expected, "{name}");
    }
}

#[test]
fn nested_values_round_trip() {
    let cases = vec![
        (
            "list of dates",
            VariableValue::List(vec![date(2024, 1, 1), date(2024, 1, 2)]),
        ),
        (
            "list of lists of dates",
            VariableValue::List(vec![VariableValue::List(vec![date(2024, 1, 1)])]),
        ),
        (
            "map with a date",
            variable_object(vec![("d", date(2024, 1, 1))]),
        ),
        (
            "map in a list in a map",
            variable_object(vec![(
                "outer",
                VariableValue::List(vec![variable_object(vec![
                    ("d", date(2024, 1, 1)),
                    ("s", VariableValue::String("x".to_string())),
                ])]),
            )]),
        ),
        (
            "list of ranges",
            VariableValue::List(vec![
                list_range(RangeBound::Index(1), RangeBound::Index(3)),
                list_range(RangeBound::Unbounded, RangeBound::Index(2)),
            ]),
        ),
        (
            "map with a range",
            variable_object(vec![(
                "r",
                list_range(RangeBound::Index(1), RangeBound::Unbounded),
            )]),
        ),
    ];
    for (name, value) in &cases {
        assert_round_trip(name, value);
    }
}

#[test]
fn user_maps_with_the_type_key_are_escaped() {
    let envelope_shaped = variable_object(vec![
        (TYPE_KEY, VariableValue::String("Date".to_string())),
        ("days", VariableValue::Integer(Integer::from(1))),
    ]);
    let cases = vec![
        ("top level", envelope_shaped.clone()),
        (
            "in a list",
            VariableValue::List(vec![envelope_shaped.clone()]),
        ),
        (
            "in a map",
            variable_object(vec![("m", envelope_shaped.clone())]),
        ),
        (
            "as the type key value",
            variable_object(vec![(TYPE_KEY, envelope_shaped.clone())]),
        ),
        (
            "holding a date",
            variable_object(vec![(TYPE_KEY, date(2024, 1, 1))]),
        ),
    ];
    for (name, value) in &cases {
        assert_round_trip(name, value);
    }
}

#[test]
fn expressions_are_unsupported() {
    let cases = vec![
        ("expression", expression()),
        (
            "expression in a list",
            VariableValue::List(vec![expression()]),
        ),
        (
            "expression in a map",
            variable_object(vec![("e", expression())]),
        ),
    ];
    for (name, value) in &cases {
        assert_eq!(encode(value), Err(StateCodecError::Unsupported), "{name}");
    }
}

#[test]
fn invalid_envelopes_are_corrupt() {
    let max = TimeDelta::MAX;
    let cases = vec![
        ("unknown type", json!({TYPE_KEY: "Bogus"})),
        ("non-string type", json!({TYPE_KEY: 1})),
        ("missing field", json!({TYPE_KEY: "Date"})),
        ("wrong field type", json!({TYPE_KEY: "Date", "days": "1"})),
        (
            "days above i32",
            json!({TYPE_KEY: "Date", "days": 3_000_000_000_i64}),
        ),
        (
            "days above max date",
            json!({TYPE_KEY: "Date", "days": i32::MAX}),
        ),
        (
            "secs past midnight",
            json!({TYPE_KEY: "LocalTime", "secs": 86_400, "nanos": 0}),
        ),
        (
            "negative secs",
            json!({TYPE_KEY: "LocalTime", "secs": -1, "nanos": 0}),
        ),
        (
            "leap nanos off :59",
            json!({TYPE_KEY: "LocalTime", "secs": 0, "nanos": 1_000_000_000}),
        ),
        (
            "nanos 2e9",
            json!({TYPE_KEY: "LocalTime", "secs": 59, "nanos": 2_000_000_000}),
        ),
        (
            "offset 86400",
            json!({TYPE_KEY: "ZonedTime", "secs": 0, "nanos": 0, "offset": 86_400}),
        ),
        (
            "offset -86400",
            json!({TYPE_KEY: "ZonedTime", "secs": 0, "nanos": 0, "offset": -86_400}),
        ),
        (
            "duration nanos 1e9",
            json!({TYPE_KEY: "Duration", "years": 0, "months": 0, "secs": 0, "nanos": 1_000_000_000}),
        ),
        (
            "duration nanos -1e9",
            json!({TYPE_KEY: "Duration", "years": 0, "months": 0, "secs": 0, "nanos": -1_000_000_000}),
        ),
        (
            "duration nanos i64::MIN",
            json!({TYPE_KEY: "Duration", "years": 0, "months": 0, "secs": 0, "nanos": i64::MIN}),
        ),
        (
            "duration secs i64::MAX",
            json!({TYPE_KEY: "Duration", "years": 0, "months": 0, "secs": i64::MAX, "nanos": 0}),
        ),
        (
            "duration above max",
            json!({
                TYPE_KEY: "Duration",
                "years": 0,
                "months": 0,
                "secs": max.num_seconds(),
                "nanos": max.subsec_nanos() + 1,
            }),
        ),
        (
            "duration +secs -nanos",
            json!({TYPE_KEY: "Duration", "years": 0, "months": 0, "secs": 1, "nanos": -1}),
        ),
        (
            "duration -secs +nanos",
            json!({TYPE_KEY: "Duration", "years": 0, "months": 0, "secs": -1, "nanos": 1}),
        ),
        (
            "non-numeric effective_from",
            json!({
                TYPE_KEY: "ElementMetadata",
                "reference": {"namespace": "src", "element_id": "e1"},
                "labels": [],
                "effective_from": "abc",
            }),
        ),
        (
            "negative effective_from",
            json!({
                TYPE_KEY: "ElementMetadata",
                "reference": {"namespace": "src", "element_id": "e1"},
                "labels": [],
                "effective_from": "-1",
            }),
        ),
        (
            "effective_from above u64::MAX",
            json!({
                TYPE_KEY: "ElementMetadata",
                "reference": {"namespace": "src", "element_id": "e1"},
                "labels": [],
                "effective_from": "18446744073709551616",
            }),
        ),
        (
            "non-string label",
            json!({
                TYPE_KEY: "ElementMetadata",
                "reference": {"namespace": "src", "element_id": "e1"},
                "labels": [1],
                "effective_from": "0",
            }),
        ),
        (
            "escaped value not a map",
            json!({TYPE_KEY: "Object", "value": [1]}),
        ),
        (
            "range without end field",
            json!({TYPE_KEY: "ListRange", "start": 1}),
        ),
        (
            "string range bound",
            json!({TYPE_KEY: "ListRange", "start": "1", "end": null}),
        ),
        (
            "float range bound",
            json!({TYPE_KEY: "ListRange", "start": null, "end": 1.5}),
        ),
        ("corrupt item in a list", json!([{TYPE_KEY: "Bogus"}])),
        ("corrupt value in a map", json!({"m": {TYPE_KEY: "Bogus"}})),
    ];
    for (name, value) in cases {
        assert_eq!(
            decode(&stored(value)).map(|_| ()),
            Err(StateCodecError::Corrupt),
            "{name}"
        );
    }
}

#[test]
fn invalid_state_is_corrupt() {
    let cases = vec![
        (
            "v1 state without slot 1",
            state(&[("v", stored(json!(1))), ("0", ElementValue::Null)]),
        ),
        (
            "unknown version",
            state(&[
                ("v", stored(json!(2))),
                ("0", ElementValue::Null),
                ("1", ElementValue::Null),
            ]),
        ),
        (
            "non-integer version",
            state(&[
                ("v", stored(json!("1"))),
                ("0", ElementValue::Null),
                ("1", ElementValue::Null),
            ]),
        ),
    ];
    for (name, value) in &cases {
        assert_eq!(read_state(value), Err(StateCodecError::Corrupt), "{name}");
    }
}

#[test]
fn v1_state_round_trips() {
    let first = encode(&date(2024, 1, 1)).unwrap();
    let second = encode(&VariableValue::Awaiting).unwrap();
    let ValueAccumulator::Map(written) = write_state(first.clone(), second.clone()) else {
        panic!("expected a map");
    };
    assert_eq!(
        written,
        state(&[
            ("v", stored(json!(1))),
            ("0", first.clone()),
            ("1", second.clone())
        ])
    );
    assert_eq!(read_state(&written), Ok([first, second]));
}

#[test]
fn unversioned_state_reads_as_before() {
    let local = NaiveDate::from_ymd_opt(2024, 1, 1)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap();
    let envelope_shaped = stored(json!({TYPE_KEY: "Date", "days": 1}));
    let cases = vec![
        (
            "envelope-shaped user map and [Null]",
            Some(envelope_shaped.clone()),
            Some(stored(json!([null]))),
        ),
        (
            "local datetime and a missing slot",
            Some(ElementValue::LocalDateTime(local)),
            None,
        ),
    ];
    for (name, first, second) in cases {
        let mut unversioned = ElementPropertyMap::new();
        for (slot, value) in SLOT_KEYS.iter().zip([&first, &second]) {
            if let Some(value) = value {
                unversioned.insert(slot, value.clone());
            }
        }
        let migrated = read_state(&unversioned).unwrap();
        for (stored_value, encoded) in [&first, &second].into_iter().zip(&migrated) {
            let expected = match stored_value {
                Some(value) => VariableValue::from(value),
                None => VariableValue::Null,
            };
            assert_eq!(decode(encoded).unwrap(), expected, "{name}");
        }
    }

    let unversioned = state(&[("0", envelope_shaped)]);
    let [escaped, _] = read_state(&unversioned).unwrap();
    assert_eq!(
        escaped,
        stored(json!({TYPE_KEY: "Object", "value": {TYPE_KEY: "Date", "days": 1}}))
    );
}
