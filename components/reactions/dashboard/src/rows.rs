// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! The browser row model.
//!
//! A row is the property map of one output element, keyed by the element's
//! canonical identity (output-scoped namespace plus opaque id). For a query
//! result the properties are the `RETURN` columns and the identity is the
//! evaluator's row identity, so a snapshot row and every later change to it
//! share one key. Graph changes become row operations without losing their
//! semantics: a replacement carries the complete row, a patch only the
//! properties it sets and the names it removes, and a deletion only the key
//! (plus the before image when the record has one).

use drasi_plugin_sdk::contracts::{GraphChange, GraphChangeKind, GraphViewError};
use serde_json::{json, Map, Value};

/// The row key of an element: its namespace with `%` and `/` escaped, a `/`,
/// then its id. Distinct identities always give distinct keys.
pub(crate) fn row_key(namespace: &str, id: &str) -> String {
    let mut key = String::with_capacity(namespace.len() + id.len() + 1);
    for character in namespace.chars() {
        match character {
            '%' => key.push_str("%25"),
            '/' => key.push_str("%2F"),
            character => key.push(character),
        }
    }
    key.push('/');
    key.push_str(id);
    key
}

fn key_of(change: &GraphChange) -> String {
    let reference = change.reference();
    row_key(&reference.namespace, &reference.element_id)
}

fn object(value: Option<Value>) -> Value {
    value.unwrap_or_else(|| Value::Object(Map::new()))
}

/// One row operation for the browser:
///
/// | Change | Operation |
/// |---|---|
/// | `ADD` | `{"op":"add","k","data"}` |
/// | `REPLACE` | `{"op":"update","k","after","before"?}` |
/// | `PATCH` | `{"op":"patch","k","set","removed"}` |
/// | `DELETE` | `{"op":"delete","k","data"?}` |
pub(crate) fn row_operation(change: &GraphChange) -> Result<Value, GraphViewError> {
    let key = key_of(change);
    Ok(match change.kind() {
        GraphChangeKind::Add => {
            json!({"op": "add", "k": key, "data": object(change.after_json()?)})
        }
        GraphChangeKind::Replace => {
            let mut operation =
                json!({"op": "update", "k": key, "after": object(change.after_json()?)});
            if let Some(before) = change.before_json()? {
                operation["before"] = before;
            }
            operation
        }
        GraphChangeKind::Patch => json!({
            "op": "patch",
            "k": key,
            "set": object(change.after_json()?),
            "removed": change.removed_properties().iter().collect::<Vec<_>>(),
        }),
        GraphChangeKind::Delete => {
            let mut operation = json!({"op": "delete", "k": key});
            if let Some(before) = change.before_json()? {
                operation["data"] = before;
            }
            operation
        }
    })
}
