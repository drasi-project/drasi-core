// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use serde::{Deserialize, Serialize};

/// An explicit element key for a source table, typically one without a
/// usable primary key: the table and its key columns, in key order.
///
/// Every database source and bootstrap provider reads it as
/// `{"table": ..., "keyColumns": [...]}`; `key_columns` is accepted as an
/// alias. How `table` is qualified (`schema.table`, a default schema) is the
/// database's own rule.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TableKey {
    pub table: String,
    #[serde(alias = "key_columns")]
    pub key_columns: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_columns_are_camel_case_with_a_snake_case_alias() {
        // The copies disagreed: some accepted only `keyColumns`, others only
        // `key_columns`.
        let expected = TableKey {
            table: "items".into(),
            key_columns: vec!["id".into()],
        };
        for json in [
            serde_json::json!({"table": "items", "keyColumns": ["id"]}),
            serde_json::json!({"table": "items", "key_columns": ["id"]}),
        ] {
            assert_eq!(serde_json::from_value::<TableKey>(json).unwrap(), expected);
        }
        assert_eq!(
            serde_json::to_value(&expected).unwrap(),
            serde_json::json!({"table": "items", "keyColumns": ["id"]})
        );
        assert!(serde_json::from_value::<TableKey>(
            serde_json::json!({"table": "items", "keyColumns": ["id"], "extra": 1})
        )
        .is_err());
    }
}
