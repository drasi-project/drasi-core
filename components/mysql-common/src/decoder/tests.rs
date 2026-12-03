// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use mysql_common::Value;
use ordered_float::OrderedFloat;

fn point(x: f64, y: f64) -> Vec<u8> {
    let mut bytes = vec![1, 1, 0, 0, 0];
    bytes.extend(x.to_le_bytes());
    bytes.extend(y.to_le_bytes());
    bytes
}

#[test]
fn geometries_decode_to_extended_wkt() -> Result<()> {
    let mut value = 4326u32.to_le_bytes().to_vec();
    value.extend(point(1.5, -2.0));
    assert_eq!(geometry_text(&value, 1024)?, "SRID=4326;POINT(1.5 -2)");
    let mut line = 0u32.to_le_bytes().to_vec();
    line.extend([1, 2, 0, 0, 0, 2, 0, 0, 0]);
    line.extend(0f64.to_le_bytes());
    line.extend(0f64.to_le_bytes());
    line.extend(1f64.to_le_bytes());
    line.extend(1f64.to_le_bytes());
    assert_eq!(geometry_text(&line, 1024)?, "SRID=0;LINESTRING(0 0,1 1)");
    let mut multi = 0u32.to_le_bytes().to_vec();
    multi.extend([1, 4, 0, 0, 0, 2, 0, 0, 0]);
    multi.extend(point(1.0, 2.0));
    multi.extend(point(3.0, 4.0));
    assert_eq!(
        geometry_text(&multi, 1024)?,
        "SRID=0;MULTIPOINT((1 2),(3 4))"
    );
    let mut collection = 0u32.to_le_bytes().to_vec();
    collection.extend([1, 7, 0, 0, 0, 1, 0, 0, 0]);
    collection.extend(point(5.0, 6.0));
    assert_eq!(
        geometry_text(&collection, 1024)?,
        "SRID=0;GEOMETRYCOLLECTION(POINT(5 6))"
    );
    let mut empty = 0u32.to_le_bytes().to_vec();
    empty.extend([1, 7, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        geometry_text(&empty, 1024)?,
        "SRID=0;GEOMETRYCOLLECTION EMPTY"
    );
    assert!(geometry_text(&value[..10], 1024).is_err());
    let mut huge = 0u32.to_le_bytes().to_vec();
    huge.extend([1, 2, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f]);
    assert!(
        geometry_text(&huge, 1024).is_err(),
        "counts are bounded by data"
    );
    Ok(())
}

#[test]
fn vectors_decode_to_float_lists() -> Result<()> {
    let mut bytes = 1.5f32.to_le_bytes().to_vec();
    bytes.extend((-2.0f32).to_le_bytes());
    assert_eq!(
        vector_value(&bytes)?,
        ElementValue::List(vec![
            ElementValue::Float(OrderedFloat(1.5)),
            ElementValue::Float(OrderedFloat(-2.0))
        ])
    );
    assert!(vector_value(&bytes[..3]).is_err());
    assert!(vector_value(&f32::NAN.to_le_bytes()).is_err());
    Ok(())
}

#[test]
fn non_utf8_text_is_transcoded_from_the_catalog_charset() -> Result<()> {
    let column = crate::capture::catalog::Column {
        name: "name".into(),
        sql_type: "varchar(10)".into(),
        key: false,
        nullable: true,
        charset: Some("latin1".into()),
        collation: Some(8),
    };
    assert_eq!(
        transcode_text(&[0x63, 0x61, 0x66, 0xe9], &column, 1024)?,
        Some(Value::Bytes("café".as_bytes().to_vec()))
    );
    let utf8 = crate::capture::catalog::Column {
        charset: Some("utf8mb4".into()),
        ..column
    };
    assert_eq!(transcode_text("café".as_bytes(), &utf8, 1024)?, None);
    Ok(())
}

#[test]
fn positional_values_use_bounded_real_catalog_hints() -> Result<()> {
    let mut column = crate::capture::catalog::Column {
        name: "description".into(),
        sql_type: "varchar(80)".into(),
        key: false,
        nullable: false,
        charset: Some("latin1".into()),
        collation: Some(8),
    };
    let text = ctx(ColumnType::MYSQL_TYPE_VARCHAR, None, None, None);
    let raw = BinlogValue::Value(Value::Bytes(b"caf\xe9".to_vec()));
    assert_eq!(
        positional_value(&raw, &text, &column, false, false, 16)?,
        Some(Value::Bytes("caf\u{e9}".as_bytes().to_vec()))
    );
    assert!(positional_value(&raw, &text, &column, false, false, 4).is_err());
    column.charset = Some("ascii".into());
    assert!(positional_value(&raw, &text, &column, false, false, 16).is_err());
    column.charset = None;
    column.sql_type = "bigint unsigned".into();
    assert_eq!(
        positional_value(
            &BinlogValue::Value(Value::Int(-1)),
            &ctx(ColumnType::MYSQL_TYPE_LONGLONG, None, None, None),
            &column,
            false,
            true,
            32,
        )?,
        Some(Value::UInt(u64::MAX))
    );
    assert!(charset_encoding("not-a-real-charset").is_err());
    Ok(())
}

#[test]
fn values_reject_lossy_text_nonfinite_numbers_and_unbounded_json() -> Result<()> {
    use mysql_common::binlog::jsonb::{JsonbString, Value as Json};
    let string = ctx(ColumnType::MYSQL_TYPE_VARCHAR, None, None, None);
    let bytes = BinlogValue::Value(Value::Bytes(vec![0, 255]));
    assert!(strict_value(&bytes, &string, false, false, 1024).is_err());
    assert_eq!(
        strict_value(&bytes, &string, true, false, 1024)?,
        ElementValue::List(vec![ElementValue::Integer(0), ElementValue::Integer(255)])
    );
    assert!(strict_value(
        &BinlogValue::Value(Value::Double(f64::NAN)),
        &string,
        false,
        false,
        1024
    )
    .is_err());
    assert!(strict_value(
        &BinlogValue::JsonDiff(Vec::new()),
        &string,
        false,
        false,
        1024
    )
    .is_err());
    assert!(strict_json(&Json::String(JsonbString::new(vec![255])), 0, &mut 1024).is_err());
    assert!(strict_json(&Json::F64(f64::INFINITY), 0, &mut 1024).is_err());
    assert!(strict_json(&Json::Null, 100, &mut 1024).is_err());
    assert!(strict_json(
        &Json::String(JsonbString::new(b"four".as_slice())),
        0,
        &mut 67
    )
    .is_err());
    assert_eq!(
        strict_json(
            &Json::String(JsonbString::new(b"four".as_slice())),
            0,
            &mut 68
        )?,
        serde_json::json!("four")
    );
    let json = ctx(ColumnType::MYSQL_TYPE_JSON, None, None, None);
    for (text, limit, valid) in [
        ("\"four\"".to_string(), 67, false),
        ("\"four\"".to_string(), 68, true),
        ("[0,0,0]".to_string(), 255, false),
        ("[0,0,0]".to_string(), 256, true),
        ("{".to_string(), 1024, false),
        (
            format!("{}0{}", "[".repeat(99), "]".repeat(99)),
            10000,
            true,
        ),
        (
            format!("{}0{}", "[".repeat(100), "]".repeat(100)),
            10000,
            false,
        ),
    ] {
        assert_eq!(
            strict_value(
                &BinlogValue::Value(Value::Bytes(text.into_bytes())),
                &json,
                false,
                false,
                limit
            )
            .is_ok(),
            valid
        );
    }
    let enumeration = ctx(
        ColumnType::MYSQL_TYPE_ENUM,
        None,
        Some(vec!["one".into()]),
        None,
    );
    assert!(strict_value(
        &BinlogValue::Value(Value::Int(2)),
        &enumeration,
        false,
        false,
        1024
    )
    .is_err());
    let set = ctx(
        ColumnType::MYSQL_TYPE_SET,
        None,
        None,
        Some(vec!["one".into()]),
    );
    assert!(strict_value(
        &BinlogValue::Value(Value::Bytes(vec![2])),
        &set,
        false,
        false,
        1024
    )
    .is_err());
    Ok(())
}

#[test]
fn mediumint_values_are_sign_extended_without_changing_unsigned_values() -> Result<()> {
    let context = ctx(ColumnType::MYSQL_TYPE_INT24, None, None, None);
    for (raw, signed) in [
        (0, 0),
        (8_388_607, 8_388_607),
        (8_388_608, -8_388_608),
        (16_777_215, -1),
    ] {
        let value = BinlogValue::Value(Value::Int(raw));
        assert_eq!(
            strict_value(&value, &context, false, false, 1024)?,
            ElementValue::Integer(signed)
        );
        assert_eq!(
            strict_value(&value, &context, false, true, 1024)?,
            ElementValue::Integer(raw)
        );
    }
    let negative = BinlogValue::Value(Value::Int(-8_388_608));
    assert_eq!(
        strict_value(&negative, &context, false, false, 1024)?,
        ElementValue::Integer(-8_388_608)
    );
    assert!(strict_value(&negative, &context, false, true, 1024).is_err());
    assert!(strict_value(
        &BinlogValue::Value(Value::Int(16_777_216)),
        &context,
        false,
        false,
        1024
    )
    .is_err());
    Ok(())
}

fn ctx(
    col_type: ColumnType,
    fsp: Option<u8>,
    enum_labels: Option<Vec<String>>,
    set_labels: Option<Vec<String>>,
) -> ColumnContext {
    ColumnContext {
        col_type: Some(col_type),
        fsp,
        enum_labels,
        set_labels,
    }
}

#[test]
fn test_null() {
    let v = mysql_value_to_element_value(&Value::NULL, None);
    assert_eq!(v, ElementValue::Null);
}

#[test]
fn test_int() {
    let v = mysql_value_to_element_value(&Value::Int(123_456), None);
    assert_eq!(v, ElementValue::Integer(123_456));
}

#[test]
fn test_uint_overflow() {
    let v = mysql_value_to_element_value(&Value::UInt((i64::MAX as u64) + 1), None);
    assert_eq!(
        v,
        ElementValue::String(Arc::from(((i64::MAX as u64) + 1).to_string()))
    );
}

#[test]
fn test_float() {
    let v = mysql_value_to_element_value(&Value::Float(1.23), None);
    assert_eq!(v, ElementValue::Float(OrderedFloat(f64::from(1.23_f32))));
}

#[test]
fn test_double() {
    let v = mysql_value_to_element_value(&Value::Double(1.23456789), None);
    assert_eq!(v, ElementValue::Float(OrderedFloat(1.23456789)));
}

#[test]
fn test_bytes() {
    let v = mysql_value_to_element_value(&Value::Bytes(b"hello".to_vec()), None);
    assert_eq!(v, ElementValue::String(Arc::from("hello")));
}

#[test]
fn test_date_without_fraction() {
    let c = ctx(ColumnType::MYSQL_TYPE_DATETIME, Some(0), None, None);
    let v = mysql_value_to_element_value(&Value::Date(2024, 6, 15, 13, 45, 30, 0), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from("2024-06-15 13:45:30")));
}

#[test]
fn test_date_with_micros() {
    let c = ctx(ColumnType::MYSQL_TYPE_DATETIME2, Some(6), None, None);
    let v = mysql_value_to_element_value(&Value::Date(2025, 6, 15, 13, 45, 30, 123456), Some(&c));
    assert_eq!(
        v,
        ElementValue::String(Arc::from("2025-06-15 13:45:30.123456"))
    );
}

#[test]
fn test_time() {
    let v = mysql_value_to_element_value(&Value::Time(false, 1, 13, 45, 30, 500), None);
    assert_eq!(v, ElementValue::String(Arc::from("037:45:30.000500")));
}

#[test]
fn test_year_bytes_parsed_as_integer() {
    let c = ctx(ColumnType::MYSQL_TYPE_YEAR, None, None, None);
    let v = mysql_value_to_element_value(&Value::Bytes(b"2025".to_vec()), Some(&c));
    assert_eq!(v, ElementValue::Integer(2025));
}

#[test]
fn test_year_zero_remaps_mysql_common_offset() {
    let c = ctx(ColumnType::MYSQL_TYPE_YEAR, None, None, None);
    // mysql_common decodes YEAR wire byte 0 as Int(1900).
    let v = mysql_value_to_element_value(&Value::Int(1900), Some(&c));
    assert_eq!(v, ElementValue::Integer(0));
    let v = mysql_value_to_element_value(&Value::Bytes(b"0000".to_vec()), Some(&c));
    assert_eq!(v, ElementValue::Integer(0));
    let v = mysql_value_to_element_value(&Value::Bytes(b"1900".to_vec()), Some(&c));
    assert_eq!(v, ElementValue::Integer(0));
}

#[test]
fn test_timestamp_zero_sentinel() {
    let c = ctx(ColumnType::MYSQL_TYPE_TIMESTAMP, Some(0), None, None);
    let v = mysql_value_to_element_value(&Value::Int(0), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from("0000-00-00 00:00:00")));
}

#[test]
fn test_enum_ordinal_to_label() {
    let c = ctx(
        ColumnType::MYSQL_TYPE_ENUM,
        None,
        Some(vec!["red".into(), "green".into(), "blue".into()]),
        None,
    );
    let v = mysql_value_to_element_value(&Value::Int(2), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from("green")));
}

#[test]
fn test_set_bitmask_to_labels() {
    let c = ctx(
        ColumnType::MYSQL_TYPE_SET,
        None,
        None,
        Some(vec!["a".into(), "b".into(), "c".into()]),
    );
    // 0b101 = a,c
    let v = mysql_value_to_element_value(&Value::Bytes(vec![0b101]), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from("a,c")));
}

#[test]
fn test_set_without_labels_falls_back_to_hex() {
    let c = ctx(ColumnType::MYSQL_TYPE_SET, None, None, None);
    let v = mysql_value_to_element_value(&Value::Bytes(vec![0b101]), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from("0x05")));
}

#[test]
fn test_enum_without_labels_keeps_integer() {
    let c = ctx(ColumnType::MYSQL_TYPE_ENUM, None, None, None);
    let v = mysql_value_to_element_value(&Value::Int(2), Some(&c));
    assert_eq!(v, ElementValue::Integer(2));
}

#[test]
fn test_timestamp_epoch_int() {
    let c = ctx(ColumnType::MYSQL_TYPE_TIMESTAMP, Some(0), None, None);
    // 2025-06-15 13:45:30 UTC
    let secs = chrono::DateTime::parse_from_rfc3339("2025-06-15T13:45:30Z")
        .unwrap()
        .timestamp();
    let v = mysql_value_to_element_value(&Value::Int(secs), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from("2025-06-15 13:45:30")));
}

#[test]
fn test_timestamp2_epoch_bytes() {
    let c = ctx(ColumnType::MYSQL_TYPE_TIMESTAMP2, Some(6), None, None);
    let secs = chrono::DateTime::parse_from_rfc3339("2025-06-15T13:45:30Z")
        .unwrap()
        .timestamp();
    let payload = format!("{secs}.123456");
    let v = mysql_value_to_element_value(&Value::Bytes(payload.into_bytes()), Some(&c));
    assert_eq!(
        v,
        ElementValue::String(Arc::from("2025-06-15 13:45:30.123456"))
    );
}

#[test]
fn test_json_bytes_canonicalized() {
    let c = ctx(ColumnType::MYSQL_TYPE_JSON, None, None, None);
    let v = mysql_value_to_element_value(&Value::Bytes(br#"{"k": 1}"#.to_vec()), Some(&c));
    assert_eq!(v, ElementValue::String(Arc::from(r#"{"k":1}"#)));
}
