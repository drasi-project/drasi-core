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

//! Shared PostgreSQL type conversion for Drasi source and bootstrap plugins.
//!
//! Both the CDC source and the bootstrap provider convert column values through
//! [`PostgresValue::to_element_value`] so snapshot and live rows emit identical
//! [`drasi_core_types::models::ElementValue`]s.
//! The `capture` feature (module `capture`) also shares the logical replication
//! protocol and transaction assembly, while `storedproc` (module `storedproc`)
//! shares typed parameter binding and the stored-procedure session.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
pub mod oid;
pub mod text_values;
pub mod value;

#[cfg(feature = "capture")]
pub mod capture;
#[cfg(feature = "capture")]
pub mod config;
#[cfg(feature = "capture")]
pub mod connection;
#[cfg(feature = "capture")]
pub mod pgoutput;
#[cfg(feature = "capture")]
pub mod protocol;
#[cfg(feature = "capture")]
pub mod scram;
#[cfg(feature = "capture")]
pub mod snapshot;
#[cfg(feature = "storedproc")]
pub mod sql;
#[cfg(feature = "storedproc")]
pub mod storedproc;
#[cfg(feature = "capture")]
pub mod types;

#[cfg(feature = "capture")]
pub const PRIMARY_KEY_QUERY: &str = "SELECT \
            n.nspname AS schema_name, \
            c.relname AS table_name, \
            a.attname AS column_name \
         FROM pg_constraint con \
         JOIN pg_class c ON con.conrelid = c.oid \
         JOIN pg_namespace n ON c.relnamespace = n.oid \
         JOIN pg_attribute a ON a.attrelid = c.oid \
         WHERE con.contype = 'p' \
             AND a.attnum = ANY(con.conkey) \
             AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
         ORDER BY n.nspname, c.relname, array_position(con.conkey, a.attnum)";

pub use oid::{
    array_element_oid, is_array_oid, oid_from_information_schema, BOOL, BYTEA, CHAR, DATE, FLOAT4,
    FLOAT8, INT2, INT4, INT8, JSON, JSONB, NAME, NUMERIC, TEXT, TIME, TIMESTAMP, TIMESTAMPTZ, UUID,
    VARCHAR,
};
pub use text_values::{
    decode_column_value_text, decode_text_to_element_value, decode_text_to_postgres_value,
    string_element,
};
pub use value::{encode_base64, parse_bytea_text, PostgresValue};

/// Quotes a SQL identifier, doubling any embedded `"`.
pub fn quote_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// Quotes a SQL string literal for the simple-query protocol, doubling any
/// embedded `'`.
pub fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Returns the element ID of a row for complete-transaction sources and their
/// snapshots: `pg:v1:` and the JSON of the namespace, the table and its key
/// columns sorted by name, so distinct keys never collide.
///
/// # Errors
///
/// Returns an error for an empty namespace, table or key, or duplicate key
/// columns.
pub fn transaction_element_id(
    namespace: &str,
    table: &str,
    keys: &[(String, String)],
) -> anyhow::Result<String> {
    anyhow::ensure!(
        !namespace.is_empty() && !table.is_empty() && !keys.is_empty(),
        "transaction row identity requires a table and complete key"
    );
    let mut keys = keys.iter().collect::<Vec<_>>();
    keys.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    anyhow::ensure!(
        keys.windows(2).all(|pair| pair[0].0 != pair[1].0),
        "transaction row identity contains duplicate key columns"
    );
    Ok(format!(
        "pg:v1:{}",
        serde_json::to_string(&(namespace, table, keys))?
    ))
}
