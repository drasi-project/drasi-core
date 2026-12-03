// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::evaluation::variable_value::{
    float::Float, integer::Integer, zoned_datetime::ZonedDateTime as VarZonedDateTime,
    VariableValue,
};
use chrono::{NaiveDate, TimeZone, Utc};

#[test]
fn external_json_keeps_large_integers_exact_and_never_decodes_envelopes() {
    let big = u64::MAX;
    let payload = serde_json::json!({
        "big": big, "max": i64::MAX, "min": i64::MIN, "ratio": 0.5,
        "nested": [big, {"at": 1}],
        "envelope": {
            "__drasi_v1_envelope__": "drasi.element_value.datetime",
            "__drasi_v1_type__": "drasi.LocalDateTime",
            "value": "2026-01-02 03:04:05"
        }
    });
    let unsigned = ElementValue::Typed(Box::new(TypedElementValue(DataValue::Unsigned(big))));
    let ElementValue::Object(external) = ElementValue::from_external_json(&payload).unwrap() else {
        panic!("object");
    };
    // Before CW-127 the HTTP and mapping converters rounded this to a float.
    assert_eq!(external.get("big"), Some(&unsigned));
    assert_eq!(external.get("max"), Some(&ElementValue::Integer(i64::MAX)));
    assert_eq!(external.get("min"), Some(&ElementValue::Integer(i64::MIN)));
    assert_eq!(
        external.get("ratio"),
        Some(&ElementValue::Float(OrderedFloat(0.5)))
    );
    assert!(matches!(
        external.get("nested"),
        Some(ElementValue::List(items)) if items[0] == unsigned
    ));
    assert!(matches!(
        external.get("envelope"),
        Some(ElementValue::Object(_))
    ));
    // The internal conversion keeps the same numbers and decodes envelopes.
    let ElementValue::Object(internal) = ElementValue::from(&payload) else {
        panic!("object");
    };
    assert_eq!(internal.get("big"), Some(&unsigned));
    assert!(matches!(
        internal.get("envelope"),
        Some(ElementValue::LocalDateTime(_))
    ));
}

#[test]
fn property_mapping_can_borrow_values_and_local_context() {
    let mut properties = ElementPropertyMap::new();
    properties.insert("value", ElementValue::List(vec![ElementValue::Integer(7)]));
    let context = String::from("local");
    let (scope, key, value) = properties
        .map_iter(|key, value| (context.as_str(), key.as_ref(), value))
        .next()
        .unwrap();
    assert_eq!((scope, key), ("local", "value"));
    assert!(std::ptr::eq(value, properties.get("value").unwrap()));
}

fn assert_rich_roundtrip(value: VariableValue) {
    let expected = rmp_serde::to_vec_named(&DataValue::encode(&value).unwrap()).unwrap();
    let property: ElementValue = (&value).try_into().unwrap();
    let assert_value = |property: &ElementValue| {
        let value: VariableValue = property.into();
        let actual = rmp_serde::to_vec_named(&DataValue::encode(&value).unwrap()).unwrap();
        assert_eq!(actual, expected);
    };
    assert_value(&property);
    let binary = rmp_serde::to_vec_named(&property).unwrap();
    assert_value(&rmp_serde::from_slice::<ElementValue>(&binary).unwrap());
    let serialized = serde_json::to_vec(&property).unwrap();
    assert_value(&serde_json::from_slice::<ElementValue>(&serialized).unwrap());
    let json: serde_json::Value = (&property).into();
    assert_value(&ElementValue::try_from_data_json(&json).unwrap());
}

#[test]
fn rich_query_values_remain_typed_properties() {
    use crate::evaluation::variable_value::{
        duration::Duration, zoned_time::ZonedTime, ListRange, RangeBound,
    };

    let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    let time = date.and_hms_opt(3, 4, 5).unwrap().time();
    let offset = FixedOffset::east_opt(3600).unwrap();
    for value in [
        VariableValue::Integer(Integer::from(u64::MAX)),
        VariableValue::Date(date),
        VariableValue::LocalTime(time),
        VariableValue::ZonedTime(ZonedTime::new(time, offset)),
        VariableValue::ZonedDateTime(VarZonedDateTime::new(
            sample_fixed_datetime(),
            Some("Etc/GMT-1".to_string()),
        )),
        VariableValue::Duration(Duration::new(chrono::Duration::seconds(5), 2, 3)),
        VariableValue::ListRange(ListRange {
            start: RangeBound::Index(2),
            end: RangeBound::Unbounded,
        }),
        VariableValue::ElementReference(super::super::ElementReference::new("source", "row")),
        VariableValue::Expression(drasi_query_ast::ast::Expression::ListExpression(
            drasi_query_ast::ast::ListExpression { elements: vec![] },
        )),
        VariableValue::Awaiting,
    ] {
        assert_rich_roundtrip(value);
    }
}

#[test]
fn nonfinite_and_nested_properties_roundtrip_without_defaulting() {
    for bits in [
        (-0.0_f64).to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        0x7ff8_0000_0000_0042,
    ] {
        assert_rich_roundtrip(VariableValue::Float(Float::from(f64::from_bits(bits))));
    }
    assert_rich_roundtrip(VariableValue::Object(BTreeMap::from([(
        "nested".to_string(),
        VariableValue::List(vec![
            VariableValue::Date(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap()),
            VariableValue::Integer(Integer::from(u64::MAX)),
            VariableValue::Float(Float::from(f64::INFINITY)),
        ]),
    )])));
    let mut properties = ElementPropertyMap::new();
    properties.insert(
        "nonfinite",
        ElementValue::Float(OrderedFloat(f64::from_bits(0x7ff8_0000_0000_0042))),
    );
    assert_rich_roundtrip(VariableValue::Element(Arc::new(
        super::super::Element::Node {
            metadata: super::super::ElementMetadata {
                reference: super::super::ElementReference::new("source", "embedded"),
                labels: Arc::from([Arc::from("Nested")]),
                effective_from: 1,
            },
            properties,
        },
    )));
}

#[test]
fn typed_property_deserialization_rejects_invalid_values() {
    let invalid = serde_json::json!({"ZonedTime": ["12:00:00", 999999]});
    assert!(serde_json::from_value::<TypedElementValue>(invalid.clone()).is_err());
    assert!(ElementValue::try_from_data_json(&serde_json::json!({
        "__drasi_v1_envelope__": "drasi.data-value",
        "value": invalid,
    }))
    .is_err());
    assert!(ElementValue::try_from_data_json(&serde_json::json!({
        "__drasi_v1_envelope__": "drasi.data-value",
    }))
    .is_err());
}

#[test]
fn json_unsigned_integer_is_not_rounded_through_float() {
    let property = ElementValue::from(&serde_json::json!(u64::MAX));
    let value: VariableValue = (&property).into();
    assert_eq!(value, VariableValue::Integer(Integer::from(u64::MAX)));
}

fn sample_naive_datetime() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2024, 6, 15)
        .unwrap()
        .and_hms_opt(10, 30, 45)
        .unwrap()
}

fn sample_fixed_datetime() -> DateTime<FixedOffset> {
    let offset = FixedOffset::east_opt(3600).unwrap(); // +01:00
    offset
        .with_ymd_and_hms(2024, 6, 15, 10, 30, 45)
        .single()
        .unwrap()
}

// ── ElementValue → VariableValue ────────────────────────────────────

#[test]
fn local_datetime_to_variable_value() {
    let dt = sample_naive_datetime();
    let ev = ElementValue::LocalDateTime(dt);
    let vv: VariableValue = (&ev).into();
    assert_eq!(vv, VariableValue::LocalDateTime(dt));
}

#[test]
fn zoned_datetime_to_variable_value() {
    let dt = sample_fixed_datetime();
    let ev = ElementValue::ZonedDateTime(dt);
    let vv: VariableValue = (&ev).into();
    let expected = VariableValue::ZonedDateTime(VarZonedDateTime::new(dt, None));
    assert_eq!(vv, expected);
}

// ── VariableValue → ElementValue (by ref) ──────────────────────────

#[test]
fn variable_value_ref_local_datetime_to_element_value() {
    let dt = sample_naive_datetime();
    let vv = VariableValue::LocalDateTime(dt);
    let ev: ElementValue = (&vv).try_into().unwrap();
    assert_eq!(ev, ElementValue::LocalDateTime(dt));
}

#[test]
fn variable_value_ref_zoned_datetime_to_element_value() {
    let dt = sample_fixed_datetime();
    let vv = VariableValue::ZonedDateTime(VarZonedDateTime::new(dt, None));
    let ev: ElementValue = (&vv).try_into().unwrap();
    assert_eq!(ev, ElementValue::ZonedDateTime(dt));
}

// ── VariableValue → ElementValue (by value) ────────────────────────

#[test]
fn variable_value_owned_local_datetime_to_element_value() {
    let dt = sample_naive_datetime();
    let vv = VariableValue::LocalDateTime(dt);
    let ev: ElementValue = vv.try_into().unwrap();
    assert_eq!(ev, ElementValue::LocalDateTime(dt));
}

#[test]
fn variable_value_owned_zoned_datetime_to_element_value() {
    let dt = sample_fixed_datetime();
    let vv = VariableValue::ZonedDateTime(VarZonedDateTime::new(dt, None));
    let ev: ElementValue = vv.try_into().unwrap();
    assert_eq!(ev, ElementValue::ZonedDateTime(dt));
}

// ── ElementValue → serde_json::Value ───────────────────────────────

#[test]
fn local_datetime_to_json() {
    let dt = sample_naive_datetime();
    let ev = ElementValue::LocalDateTime(dt);
    let json: serde_json::Value = (&ev).into();
    assert_eq!(
        json,
        serde_json::json!({
            "__drasi_v1_envelope__": "drasi.element_value.datetime",
            "__drasi_v1_type__": "drasi.LocalDateTime",
            "value": dt.to_string()
        })
    );
}

#[test]
fn zoned_datetime_to_json() {
    let dt = sample_fixed_datetime();
    let ev = ElementValue::ZonedDateTime(dt);
    let json: serde_json::Value = (&ev).into();
    assert_eq!(
        json,
        serde_json::json!({
            "__drasi_v1_envelope__": "drasi.element_value.datetime",
            "__drasi_v1_type__": "drasi.ZonedDateTime",
            "value": dt.to_rfc3339()
        })
    );
}

// ── Round-trip: ElementValue → VariableValue → ElementValue ────────

#[test]
fn roundtrip_local_datetime() {
    let dt = sample_naive_datetime();
    let original = ElementValue::LocalDateTime(dt);
    let vv: VariableValue = (&original).into();
    let recovered: ElementValue = vv.try_into().unwrap();
    assert_eq!(original, recovered);
}

#[test]
fn roundtrip_zoned_datetime() {
    let dt = sample_fixed_datetime();
    let original = ElementValue::ZonedDateTime(dt);
    let vv: VariableValue = (&original).into();
    let recovered: ElementValue = vv.try_into().unwrap();
    assert_eq!(original, recovered);
}

// ── JSON round-trip (note: JSON strings do NOT auto-parse to datetime) ──

#[test]
fn json_string_does_not_become_datetime() {
    // A JSON string that looks like a timestamp should remain an
    // ElementValue::String, not magically become LocalDateTime.
    let json = serde_json::Value::String("2024-06-15 10:30:45".to_string());
    let ev: ElementValue = (&json).into();
    assert!(matches!(ev, ElementValue::String(_)));
}

// ── JSON round-trip via tagged envelope ─────────────────────────────

#[test]
fn json_roundtrip_local_datetime() {
    let dt = sample_naive_datetime();
    let original = ElementValue::LocalDateTime(dt);
    let json: serde_json::Value = (&original).into();
    let recovered: ElementValue = (&json).into();
    assert_eq!(original, recovered);
}

#[test]
fn json_roundtrip_zoned_datetime() {
    let dt = sample_fixed_datetime();
    let original = ElementValue::ZonedDateTime(dt);
    let json: serde_json::Value = (&original).into();
    let recovered: ElementValue = (&json).into();
    assert_eq!(original, recovered);
}

#[test]
fn json_roundtrip_zoned_datetime_utc() {
    let dt = Utc
        .with_ymd_and_hms(2024, 1, 1, 0, 0, 0)
        .single()
        .unwrap()
        .fixed_offset();
    let original = ElementValue::ZonedDateTime(dt);
    let json: serde_json::Value = (&original).into();
    let recovered: ElementValue = (&json).into();
    assert_eq!(original, recovered);
}

#[test]
fn tagged_object_with_unknown_type_stays_object() {
    // An object with the internal tag set to an unknown type should
    // be deserialized as a regular Object, not a datetime.
    let json = serde_json::json!({
        "__drasi_v1_envelope__": "drasi.element_value.datetime",
        "__drasi_v1_type__": "UnknownType",
        "value": "some-value"
    });
    let ev: ElementValue = (&json).into();
    assert!(matches!(ev, ElementValue::Object(_)));
}

#[test]
fn tagged_object_with_invalid_datetime_stays_object() {
    // A tagged envelope with an unparseable value should fall back
    // to Object rather than panic.
    let json = serde_json::json!({
        "__drasi_v1_envelope__": "drasi.element_value.datetime",
        "__drasi_v1_type__": "drasi.ZonedDateTime",
        "value": "not-a-datetime"
    });
    let ev: ElementValue = (&json).into();
    assert!(matches!(ev, ElementValue::Object(_)));
}

#[test]
fn object_with_common_type_key_does_not_get_interpreted_as_datetime() {
    // User objects using a common `_type` key must not collide with internal tags.
    let json = serde_json::json!({
        "_type": "drasi.LocalDateTime",
        "value": "2024-06-15 10:30:45",
        "timezone_name": "UTC"
    });
    let ev: ElementValue = (&json).into();
    assert!(matches!(ev, ElementValue::Object(_)));
}

#[test]
fn object_with_internal_type_but_no_marker_stays_object() {
    // Objects that happen to contain the internal type key are not interpreted
    // as datetime envelopes unless the dedicated marker is also present.
    let json = serde_json::json!({
        "__drasi_v1_type__": "drasi.ZonedDateTime",
        "value": "1970-01-01T00:00:00+00:00"
    });
    let ev: ElementValue = (&json).into();
    assert!(matches!(ev, ElementValue::Object(_)));
}

// ── Other variants still work ──────────────────────────────────────

#[test]
fn null_roundtrip() {
    let ev = ElementValue::Null;
    let vv: VariableValue = (&ev).into();
    assert_eq!(vv, VariableValue::Null);
    let recovered: ElementValue = vv.try_into().unwrap();
    assert_eq!(recovered, ElementValue::Null);
}

#[test]
fn bool_roundtrip() {
    let ev = ElementValue::Bool(true);
    let vv: VariableValue = (&ev).into();
    assert_eq!(vv, VariableValue::Bool(true));
}

#[test]
fn integer_roundtrip() {
    let ev = ElementValue::Integer(42);
    let vv: VariableValue = (&ev).into();
    assert_eq!(vv, VariableValue::Integer(Integer::from(42i64)));
}

#[test]
fn zoned_datetime_utc() {
    let dt = Utc
        .with_ymd_and_hms(2024, 1, 1, 0, 0, 0)
        .single()
        .unwrap()
        .fixed_offset();
    let ev = ElementValue::ZonedDateTime(dt);
    let vv: VariableValue = (&ev).into();
    let recovered: ElementValue = vv.try_into().unwrap();
    assert_eq!(recovered, ev);
}
