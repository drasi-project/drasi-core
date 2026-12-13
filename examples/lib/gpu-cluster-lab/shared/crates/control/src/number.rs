// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Whole numbers as the graph writes them.
//!
//! A value that is an integer in the database reaches the control service
//! through query results, where it may be a JSON integer, a JSON number with
//! a zero fraction, or a decimal string.

use serde::{de::Error, Deserialize, Deserializer};
use serde_json::Value;

/// The largest magnitude a JSON floating-point number represents exactly.
const EXACT: f64 = 9_007_199_254_740_992.0;

/// The whole number `value` holds, if it holds one.
pub fn whole(value: &Value) -> Option<i128> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .map(i128::from)
            .or_else(|| number.as_u64().map(i128::from))
            .or_else(|| {
                number
                    .as_f64()
                    .filter(|f| f.is_finite() && f.fract() == 0.0 && f.abs() <= EXACT)
                    .map(|f| f as i128)
            }),
        Value::String(text) => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            (!digits.is_empty() && digits.len() <= 38 && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.parse().ok())
                .flatten()
        }
        _ => None,
    }
}

/// Whether `value` holds the whole number `expected`.
pub fn is(value: &Value, expected: u64) -> bool {
    whole(value) == Some(i128::from(expected))
}

/// Deserializes a required non-negative whole number.
pub fn unsigned<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: TryFrom<i128>,
{
    let value = Value::deserialize(deserializer)?;
    whole(&value)
        .and_then(|number| T::try_from(number).ok())
        .ok_or_else(|| D::Error::custom(format!("expected a non-negative integer, found {value}")))
}

/// Deserializes an amount that may be absent or negative: both count as zero.
pub fn amount<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(0);
    }
    whole(&value)
        .and_then(|number| u32::try_from(number.max(0)).ok())
        .ok_or_else(|| D::Error::custom(format!("expected an integer amount, found {value}")))
}

/// Deserializes a value whose `null` means its default.
pub fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integers_floats_and_decimal_strings_are_whole_numbers() {
        assert_eq!(whole(&json!(42)), Some(42));
        assert_eq!(whole(&json!(-3)), Some(-3));
        assert_eq!(whole(&json!(81920.0)), Some(81920));
        assert_eq!(whole(&json!("17")), Some(17));
        assert_eq!(whole(&json!("-17")), Some(-17));
        assert_eq!(whole(&json!(u64::MAX)), Some(i128::from(u64::MAX)));
        for other in [
            json!(1.5),
            json!("1.0"),
            json!(""),
            json!("-"),
            json!("+1"),
            json!(" 1"),
            json!("0x10"),
            json!(null),
            json!(true),
            json!([1]),
            json!(1e300),
        ] {
            assert_eq!(whole(&other), None, "{other}");
        }
        assert!(is(&json!("7"), 7) && is(&json!(7), 7) && !is(&json!("8"), 7));
    }

    #[derive(Deserialize, Debug)]
    struct Row {
        #[serde(deserialize_with = "unsigned")]
        version: u64,
        #[serde(deserialize_with = "unsigned")]
        index: u32,
        #[serde(default, deserialize_with = "amount")]
        memory: u32,
        #[serde(default, deserialize_with = "or_default")]
        items: Vec<String>,
    }

    #[test]
    fn fields_accept_the_forms_a_query_result_uses() -> anyhow::Result<()> {
        let row: Row = serde_json::from_value(
            json!({"version": "12", "index": 3.0, "memory": -40, "items": null}),
        )?;
        assert_eq!((row.version, row.index, row.memory), (12, 3, 0));
        assert!(row.items.is_empty());
        let row: Row = serde_json::from_value(json!({"version": 1, "index": "0"}))?;
        assert_eq!((row.version, row.index, row.memory), (1, 0, 0));
        for invalid in [
            json!({"version": -1, "index": 0}),
            json!({"version": null, "index": 0}),
            json!({"version": 1, "index": 4294967296u64}),
            json!({"version": 1, "index": 0, "memory": 0.5}),
            json!({"index": 0}),
        ] {
            assert!(
                serde_json::from_value::<Row>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
        Ok(())
    }
}
