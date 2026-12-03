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

//! Key formatting and identifier helpers for MySQL plugins.

use drasi_core_types::{evaluation::variable_value::VariableValue, models::ElementValue};

/// Returns the element ID of a row, shared by initial loading and live
/// changes: `mysql:v1:` and the JSON of the database, the table and its key
/// columns sorted by name (`-0.0` normalized to `0.0`).
///
/// # Errors
///
/// Returns an error for an empty database, table or key, a duplicate key
/// column, or a key value that cannot identify a row (null, object, list of
/// non-bytes, or non-finite float).
pub fn transaction_element_id(
    database: &str,
    table: &str,
    parts: &[(String, ElementValue)],
) -> anyhow::Result<String> {
    anyhow::ensure!(
        !database.is_empty() && !table.is_empty() && !parts.is_empty(),
        "incomplete MySQL key"
    );
    let mut sorted = std::collections::BTreeMap::new();
    for (column, value) in parts {
        anyhow::ensure!(!column.is_empty(), "empty MySQL key column");
        match value {
            ElementValue::Null | ElementValue::Object(_) => {
                anyhow::bail!("unsupported MySQL key value")
            }
            ElementValue::Float(value) => {
                anyhow::ensure!(value.is_finite(), "non-finite MySQL key")
            }
            ElementValue::List(values) => anyhow::ensure!(
                values
                    .iter()
                    .all(|value| matches!(value, ElementValue::Integer(0..=255))),
                "MySQL binary keys require bytes"
            ),
            ElementValue::Typed(_) => match VariableValue::from(value) {
                VariableValue::Null
                | VariableValue::List(_)
                | VariableValue::Object(_)
                | VariableValue::Element(_)
                | VariableValue::ElementMetadata(_)
                | VariableValue::ElementReference(_)
                | VariableValue::Expression(_)
                | VariableValue::ListRange(_)
                | VariableValue::Awaiting => anyhow::bail!("unsupported MySQL key value"),
                VariableValue::Float(value) => {
                    anyhow::ensure!(value.is_finite(), "non-finite MySQL key")
                }
                _ => {}
            },
            _ => {}
        }
        let value = match value {
            ElementValue::Float(value) if value.0 == 0.0 => {
                std::borrow::Cow::Owned(ElementValue::Float(0.0.into()))
            }
            value => std::borrow::Cow::Borrowed(value),
        };
        anyhow::ensure!(
            sorted.insert(column, value).is_none(),
            "duplicate MySQL key column"
        );
    }
    Ok(format!(
        "mysql:v1:{}",
        serde_json::to_string(&(database, table, sorted))?
    ))
}

/// Formats an `ElementValue` into a string suitable for use as part of an element ID key.
pub fn format_value_for_key(value: &ElementValue) -> String {
    match value {
        ElementValue::Null => "null".to_string(),
        ElementValue::Bool(b) => b.to_string(),
        ElementValue::Float(f) => f.to_string(),
        ElementValue::Integer(i) => i.to_string(),
        ElementValue::String(s) => s.to_string(),
        ElementValue::LocalDateTime(dt) => dt.to_string(),
        ElementValue::ZonedDateTime(dt) => dt.to_string(),
        ElementValue::List(l) => l
            .iter()
            .map(format_value_for_key)
            .collect::<Vec<_>>()
            .join("-"),
        ElementValue::Object(_) => "object".to_string(),
        ElementValue::Typed(_) => VariableValue::from(value).to_string(),
    }
}

/// Escapes backticks in an identifier for safe use in MySQL queries.
pub fn escape_identifier(value: &str) -> String {
    value.replace('`', "``")
}

/// Quotes a MySQL identifier with backticks, escaping any internal backticks.
pub fn quote_identifier(value: &str) -> String {
    format!("`{}`", escape_identifier(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn keys_preserve_types_column_boundaries_and_order() -> anyhow::Result<()> {
        let key = |parts: &[(String, ElementValue)]| transaction_element_id("db", "rows", parts);
        let first = [
            ("a".into(), ElementValue::String("x_y".into())),
            ("b".into(), ElementValue::String("z".into())),
        ];
        let second = [
            ("a".into(), ElementValue::String("x".into())),
            ("b".into(), ElementValue::String("y_z".into())),
        ];
        assert_ne!(key(&first)?, key(&second)?);
        assert_eq!(key(&first)?, key(&[first[1].clone(), first[0].clone()])?);
        assert_ne!(
            key(&[("a".into(), ElementValue::Integer(1))])?,
            key(&[("a".into(), ElementValue::String("1".into()))])?
        );
        assert_ne!(
            key(&[(
                "a".into(),
                ElementValue::List(vec![ElementValue::Integer(255)])
            )])?,
            key(&[("a".into(), ElementValue::String("255".into()))])?
        );
        assert!(key(&[("a".into(), ElementValue::Null)]).is_err());
        assert!(key(&[first[0].clone(), first[0].clone()]).is_err());
        assert_eq!(
            key(&[("a".into(), ElementValue::Float((-0.0).into()))])?,
            key(&[("a".into(), ElementValue::Float(0.0.into()))])?
        );
        Ok(())
    }

    #[test]
    fn test_format_value_for_key_null() {
        assert_eq!(format_value_for_key(&ElementValue::Null), "null");
    }

    #[test]
    fn test_format_value_for_key_bool() {
        assert_eq!(format_value_for_key(&ElementValue::Bool(true)), "true");
        assert_eq!(format_value_for_key(&ElementValue::Bool(false)), "false");
    }

    #[test]
    fn test_format_value_for_key_integer() {
        assert_eq!(format_value_for_key(&ElementValue::Integer(42)), "42");
        assert_eq!(format_value_for_key(&ElementValue::Integer(-1)), "-1");
    }

    #[test]
    fn test_format_value_for_key_string() {
        assert_eq!(
            format_value_for_key(&ElementValue::String(Arc::from("hello"))),
            "hello"
        );
    }

    #[test]
    fn test_format_value_for_key_list() {
        let list = ElementValue::List(vec![
            ElementValue::Integer(1),
            ElementValue::Integer(2),
            ElementValue::Integer(3),
        ]);
        assert_eq!(format_value_for_key(&list), "1-2-3");
    }

    #[test]
    fn test_escape_identifier_no_backticks() {
        assert_eq!(escape_identifier("users"), "users");
    }

    #[test]
    fn test_escape_identifier_with_backticks() {
        assert_eq!(escape_identifier("my`table"), "my``table");
    }

    #[test]
    fn test_quote_identifier() {
        assert_eq!(quote_identifier("users"), "`users`");
        assert_eq!(quote_identifier("my`table"), "`my``table`");
    }
}
