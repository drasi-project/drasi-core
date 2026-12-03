// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::decode_column_value_text;
use chrono::NaiveDate;
use drasi_core_types::models::ElementValue;
use std::sync::Arc;

// ── decode_column_value_text: timestamp (OID 1114) ─────────────────

#[test]
fn decode_timestamp_with_fractional_seconds() {
    let ev = decode_column_value_text("2024-06-15 10:30:45.123456", 1114).unwrap();
    let expected = NaiveDate::from_ymd_opt(2024, 6, 15)
        .unwrap()
        .and_hms_micro_opt(10, 30, 45, 123456)
        .unwrap();
    assert_eq!(ev, ElementValue::LocalDateTime(expected));
}

#[test]
fn decode_timestamp_without_fractional_seconds() {
    let ev = decode_column_value_text("2024-06-15 10:30:45", 1114).unwrap();
    let expected = NaiveDate::from_ymd_opt(2024, 6, 15)
        .unwrap()
        .and_hms_opt(10, 30, 45)
        .unwrap();
    assert_eq!(ev, ElementValue::LocalDateTime(expected));
}

#[test]
fn decode_timestamp_with_leading_trailing_whitespace() {
    let ev = decode_column_value_text("  2024-06-15 10:30:45  ", 1114).unwrap();
    let expected = NaiveDate::from_ymd_opt(2024, 6, 15)
        .unwrap()
        .and_hms_opt(10, 30, 45)
        .unwrap();
    assert_eq!(ev, ElementValue::LocalDateTime(expected));
}

// ── decode_column_value_text: timestamptz (OID 1184) ───────────────

#[test]
fn decode_timestamptz_rfc3339() {
    // Canonical mapping normalizes timestamptz to UTC (matches CDC binary path).
    let ev = decode_column_value_text("2024-06-15T10:30:45+01:00", 1184).unwrap();
    match ev {
        ElementValue::ZonedDateTime(dt) => {
            assert_eq!(dt.offset().local_minus_utc(), 0);
            // 10:30:45+01:00 → 09:30:45 UTC
            assert_eq!(dt.naive_utc().to_string(), "2024-06-15 09:30:45");
        }
        other => panic!("Expected ZonedDateTime, got {other:?}"),
    }
}
use chrono::TimeZone;

#[test]
fn test_decode_timestamptz_text_full_offset() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"2026-05-13 22:03:45.423627+00:00", 1184)
        .expect("should parse timestamptz with full offset");
    match value {
        PostgresValue::TimestampTz(ts) => {
            assert_eq!(
                ts,
                Utc.with_ymd_and_hms(2026, 5, 13, 22, 3, 45)
                    .single()
                    .unwrap()
                    + chrono::Duration::microseconds(423627)
            );
        }
        other => panic!("expected TimestampTz, got {other:?}"),
    }
}

#[test]
fn decode_timestamptz_with_offset_format() {
    // Canonical mapping normalizes to UTC; verify the instant is correct.
    let ev = decode_column_value_text("2024-06-15 10:30:45.123456+0200", 1184).unwrap();
    match ev {
        ElementValue::ZonedDateTime(dt) => {
            assert_eq!(dt.offset().local_minus_utc(), 0);
            // 10:30:45.123456+02:00 → 08:30:45.123456 UTC
            assert_eq!(dt.naive_utc().to_string(), "2024-06-15 08:30:45.123456");
        }
        other => panic!("Expected ZonedDateTime, got {other:?}"),
    }
}

#[test]
fn decode_float4_text_not_binary_bits() {
    let decoder = PgOutputDecoder::new();
    // "1.25" is 4 bytes of ASCII — must not be read as f32 IEEE bits
    let v = decoder
        .decode_column_value(b"1.25", 700)
        .expect("float4 text");
    match v {
        PostgresValue::Float4(f) => assert!((f - 1.25).abs() < 1e-6, "got {f}"),
        other => panic!("expected Float4, got {other:?}"),
    }
}

#[test]
fn decode_float8_text_len8_not_binary_bits() {
    let decoder = PgOutputDecoder::new();
    // "1.234567" is 8 bytes — classic false binary length
    let v = decoder
        .decode_column_value(b"1.234567", 701)
        .expect("float8 text");
    match v {
        PostgresValue::Float8(f) => assert!((f - 1.234567).abs() < 1e-9, "got {f}"),
        other => panic!("expected Float8, got {other:?}"),
    }
}

#[test]
fn test_decode_timestamptz_text_short_offset() {
    // PostgreSQL logical replication sends the short-form timezone offset.
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"2026-05-13 22:03:45.423627+00", 1184)
        .expect("should parse timestamptz with short offset");
    match value {
        PostgresValue::TimestampTz(ts) => {
            assert_eq!(
                ts,
                Utc.with_ymd_and_hms(2026, 5, 13, 22, 3, 45)
                    .single()
                    .unwrap()
                    + chrono::Duration::microseconds(423627)
            );
        }
        other => panic!("expected TimestampTz, got {other:?}"),
    }
}

#[test]
fn decode_timestamptz_utc_via_rfc3339() {
    let ev = decode_column_value_text("2024-06-15T10:30:45+00:00", 1184).unwrap();
    match ev {
        ElementValue::ZonedDateTime(dt) => {
            assert_eq!(dt.offset().local_minus_utc(), 0);
        }
        other => panic!("Expected ZonedDateTime, got {other:?}"),
    }
}

// ── decode_column_value_text: timestamp OID with ambiguous input ───

#[test]
fn decode_timestamptz_oid_with_plain_datetime_string_assumes_utc() {
    // OID 1184 (timestamptz) but the string has no tz info → ZonedDateTime (UTC)
    // This matches the CDC binary path which always produces ZonedDateTime for OID 1184
    let ev = decode_column_value_text("2024-06-15 10:30:45", 1184).unwrap();
    match ev {
        ElementValue::ZonedDateTime(dt) => {
            assert_eq!(dt.offset().local_minus_utc(), 0, "Expected UTC offset");
            assert_eq!(dt.naive_local().to_string(), "2024-06-15 10:30:45");
        }
        other => {
            panic!("Expected ZonedDateTime for timestamptz OID with no tz info, got {other:?}")
        }
    }
}

#[test]
fn test_decode_timestamptz_text_short_negative_offset() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"2026-05-13 22:03:45.423627-05", 1184)
        .expect("should parse timestamptz with short negative offset");
    match value {
        PostgresValue::TimestampTz(ts) => {
            // Local time has a -05:00 offset, so the UTC representation
            // is 5 hours ahead of the wall-clock time in the input.
            assert_eq!(
                ts,
                Utc.with_ymd_and_hms(2026, 5, 14, 3, 3, 45)
                    .single()
                    .unwrap()
                    + chrono::Duration::microseconds(423627)
            );
        }
        other => panic!("expected TimestampTz, got {other:?}"),
    }
}

#[test]
fn test_decode_timestamptz_text_z_suffix() {
    // A space-separated timestamp with a bare `Z` suffix fails
    // `parse_from_rfc3339` (which requires a `T` separator) and must be
    // handled by the `%#z` fallback.
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"2026-05-13 22:03:45.423627Z", 1184)
        .expect("should parse timestamptz with bare Z UTC suffix");
    match value {
        PostgresValue::TimestampTz(ts) => {
            assert_eq!(
                ts,
                Utc.with_ymd_and_hms(2026, 5, 13, 22, 3, 45)
                    .single()
                    .unwrap()
                    + chrono::Duration::microseconds(423627)
            );
        }
        other => panic!("expected TimestampTz, got {other:?}"),
    }
}

#[test]
fn decode_timestamptz_oid_with_fractional_no_offset_assumes_utc() {
    // OID 1184 with fractional seconds but no offset → ZonedDateTime (UTC)
    let ev = decode_column_value_text("2024-06-15 10:30:45.123456", 1184).unwrap();
    match ev {
        ElementValue::ZonedDateTime(dt) => {
            assert_eq!(dt.offset().local_minus_utc(), 0, "Expected UTC offset");
        }
        other => panic!("Expected ZonedDateTime, got {other:?}"),
    }
}

#[test]
fn decode_timestamp_oid_with_rfc3339_string() {
    // OID 1114 (timestamp) with tz info is malformed for this OID,
    // so it must remain String.
    let ev = decode_column_value_text("2024-06-15T10:30:45+05:00", 1114).unwrap();
    assert!(
        matches!(ev, ElementValue::String(_)),
        "Expected String fallback for rfc3339 input on timestamp OID, got {ev:?}"
    );
}

#[test]
fn decode_unparseable_timestamp_falls_back_to_string() {
    let ev = decode_column_value_text("not-a-date", 1114).unwrap();
    assert!(
        matches!(ev, ElementValue::String(_)),
        "Expected String fallback, got {ev:?}"
    );
}

// ── decode_column_value_text: non-timestamp types still work ───────

#[test]
fn decode_bool_text() {
    assert_eq!(
        decode_column_value_text("true", 16).unwrap(),
        ElementValue::Bool(true)
    );
    assert_eq!(
        decode_column_value_text("t", 16).unwrap(),
        ElementValue::Bool(true)
    );
    assert_eq!(
        decode_column_value_text("f", 16).unwrap(),
        ElementValue::Bool(false)
    );
}

#[test]
fn decode_int4_text() {
    assert_eq!(
        decode_column_value_text("42", 23).unwrap(),
        ElementValue::Integer(42)
    );
}

#[test]
fn decode_text_type() {
    assert_eq!(
        decode_column_value_text("hello world", 25).unwrap(),
        ElementValue::String(Arc::from("hello world"))
    );
}

#[test]
fn test_decode_timestamptz_text_no_fractional_seconds() {
    // The `%.f` specifier is optional, so whole-second timestamps (which
    // PostgreSQL emits when subsecond precision is zero) must parse too.
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"2026-05-13 22:03:45+00", 1184)
        .expect("should parse timestamptz without fractional seconds");
    match value {
        PostgresValue::TimestampTz(ts) => {
            assert_eq!(
                ts,
                Utc.with_ymd_and_hms(2026, 5, 13, 22, 3, 45)
                    .single()
                    .unwrap()
            );
        }
        other => panic!("expected TimestampTz, got {other:?}"),
    }
}

// ── decode_column_value: bool (OID 16) via streaming/pgoutput path ─
#[test]
fn test_decode_bool_text_true() {
    let decoder = PgOutputDecoder::new();
    // pgoutput streams booleans in text format as "t"/"f".
    for input in [b"t".as_slice(), b"true".as_slice()] {
        match decoder.decode_column_value(input, 16).unwrap() {
            PostgresValue::Bool(b) => assert!(b, "expected true for {input:?}"),
            other => panic!("expected Bool, got {other:?}"),
        }
    }
}

#[test]
fn test_decode_bool_text_false() {
    let decoder = PgOutputDecoder::new();
    // Regression test: "f" (0x66) is non-zero, so the old `data[0] != 0`
    // logic incorrectly decoded it as true.
    for input in [b"f".as_slice(), b"false".as_slice()] {
        match decoder.decode_column_value(input, 16).unwrap() {
            PostgresValue::Bool(b) => assert!(!b, "expected false for {input:?}"),
            other => panic!("expected Bool, got {other:?}"),
        }
    }
}

#[test]
fn test_decode_bool_binary_fallback() {
    // pgoutput always sends text, but binary bytes are tolerated defensively.
    let decoder = PgOutputDecoder::new();
    match decoder.decode_column_value(&[1], 16).unwrap() {
        PostgresValue::Bool(b) => assert!(b),
        other => panic!("expected Bool, got {other:?}"),
    }
    match decoder.decode_column_value(&[0], 16).unwrap() {
        PostgresValue::Bool(b) => assert!(!b),
        other => panic!("expected Bool, got {other:?}"),
    }
}

#[test]
fn test_decode_bool_invalid_errors() {
    let decoder = PgOutputDecoder::new();
    // Inputs pgoutput never emits for a boolean must error rather than
    // silently decode. Covers: unrecognised text, empty slice (no panic on
    // len==0), case-sensitive/SQL literal forms not sent by pgoutput, and
    // out-of-range binary bytes beyond the 0x00/0x01 fallback.
    for input in [
        b"maybe".as_slice(),
        b"".as_slice(),
        b"T".as_slice(),
        b"TRUE".as_slice(),
        b"y".as_slice(),
        b"1".as_slice(),
        b"\x02".as_slice(),
    ] {
        assert!(
            decoder.decode_column_value(input, 16).is_err(),
            "expected error decoding bool from {input:?}"
        );
    }
}

// ── text-format decode for types that previously dropped CDC rows (#669) ─

#[test]
fn test_decode_uuid_text() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"550e8400-e29b-41d4-a716-446655440000", 2950)
        .expect("uuid text");
    match value {
        PostgresValue::Uuid(u) => {
            assert_eq!(u.to_string(), "550e8400-e29b-41d4-a716-446655440000");
        }
        other => panic!("expected Uuid, got {other:?}"),
    }
}

#[test]
fn test_decode_date_text() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"2024-06-15", 1082)
        .expect("date text");
    match value {
        PostgresValue::Date(d) => {
            assert_eq!(d, NaiveDate::from_ymd_opt(2024, 6, 15).unwrap());
        }
        other => panic!("expected Date, got {other:?}"),
    }
}

#[test]
fn test_decode_time_text() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"10:30:45.123456", 1083)
        .expect("time text");
    match value {
        PostgresValue::Time(t) => assert_eq!(t.to_string(), "10:30:45.123456"),
        other => panic!("expected Time, got {other:?}"),
    }
}

#[test]
fn test_decode_time_text_exactly_eight_bytes() {
    // Regression: "10:30:45" is 8 bytes — same as binary int64 micros.
    // Must not take the binary path (#669).
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(b"10:30:45", 1083)
        .expect("time text 8 bytes");
    match value {
        PostgresValue::Time(t) => assert_eq!(t.to_string(), "10:30:45"),
        other => panic!("expected Time, got {other:?}"),
    }
}

#[test]
fn test_decode_jsonb_text_without_version_byte() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(br#"{"k":1}"#, 3802)
        .expect("jsonb text");
    match value {
        PostgresValue::Jsonb(v) => assert_eq!(v["k"], 1),
        other => panic!("expected Jsonb, got {other:?}"),
    }
}

#[test]
fn test_decode_bytea_hex_text() {
    let decoder = PgOutputDecoder::new();
    let value = decoder
        .decode_column_value(br"\xdeadbeef", 17)
        .expect("bytea text");
    match value {
        PostgresValue::Bytea(b) => assert_eq!(b, vec![0xde, 0xad, 0xbe, 0xef]),
        other => panic!("expected Bytea, got {other:?}"),
    }
}
