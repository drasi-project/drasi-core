// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The SQLite snapshot's published configuration and its settings.

use anyhow::{Context, Result};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_sqlite_common::{validate_selection, TableKey};
use serde::Deserialize;
use serde_json::json;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::PathBuf,
    time::Duration,
};
use tokio::time::Instant;

/// Default `maxTables`.
pub const DEFAULT_MAX_TABLES: usize = 1024;
/// Default `maxBytes`.
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Default `maxDurationMs`.
pub const DEFAULT_MAX_DURATION_MS: u64 = 300_000;
/// Default `outputCapacity`.
pub const DEFAULT_OUTPUT_CAPACITY: usize = 16;
/// Default `shutdownTimeoutMs`.
pub const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 10_000;

fn default_max_tables() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_TABLES).expect("nonzero constant") }
}
fn default_max_bytes() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_BYTES).expect("nonzero constant") }
}
fn default_max_duration_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_MAX_DURATION_MS).expect("nonzero constant") }
}
fn default_output_capacity() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_OUTPUT_CAPACITY).expect("nonzero constant") }
}
fn default_shutdown_timeout_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_SHUTDOWN_TIMEOUT_MS).expect("nonzero constant") }
}

/// The flat `drasi.bootstrap-provider/sqlite-snapshot` configuration.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Configuration {
    pub(crate) path: PathBuf,
    #[serde(default)]
    pub(crate) tables: Vec<String>,
    #[serde(default)]
    pub(crate) table_keys: Vec<TableKey>,
    #[serde(default = "default_max_tables")]
    pub(crate) max_tables: NonZeroUsize,
    #[serde(default = "default_max_bytes")]
    pub(crate) max_bytes: NonZeroUsize,
    #[serde(default = "default_max_duration_ms")]
    pub(crate) max_duration_ms: NonZeroU64,
    #[serde(default = "default_output_capacity")]
    pub(crate) output_capacity: NonZeroUsize,
    #[serde(default = "default_shutdown_timeout_ms")]
    pub(crate) shutdown_timeout_ms: NonZeroU64,
}

impl Configuration {
    pub(crate) fn table_keys(&self) -> Vec<TableKey> {
        self.table_keys.clone()
    }

    pub(crate) fn settings(&self) -> SqliteBootstrapConfig {
        SqliteBootstrapConfig {
            path: self.path.clone(),
            tables: self.tables.clone(),
            table_keys: self.table_keys.clone(),
            max_tables: self.max_tables,
            max_bytes: self.max_bytes,
            max_duration_ms: self.max_duration_ms,
            output_capacity: self.output_capacity,
            shutdown_timeout_ms: self.shutdown_timeout_ms,
        }
    }
}

/// Returns the published `drasi.bootstrap-provider/sqlite-snapshot` configuration.
pub fn definition() -> Schema {
    // The database file and selection decide what readers start from; the
    // bounds, buffering and deadlines only build the provider again.
    let integer = |name: &str, description: &str, default: u64| {
        Field::new(name, ValueType::Integer, false, description)
            .default(default)
            .minimum(1)
            .change(drasi_plugin_sdk::contracts::ChangeClass::Runtime)
    };
    Schema::new([
        Field::new(
            "path",
            ValueType::String,
            true,
            "Database file, opened read-only. It must exist.",
        ),
        Field::new(
            "tables",
            ValueType::Array,
            false,
            "Tables to read; empty reads every regular table. Must equal the served source's \
             selection (checked when the provider's edge binds); a query's labels narrow it.",
        )
        .default(json!([])),
        Field::new(
            "tableKeys",
            ValueType::Array,
            false,
            "Explicit keys, as {\"table\": \"name\", \"keyColumns\": [..]}. Must equal the served \
             source's keys (checked when the provider's edge binds).",
        )
        .default(json!([])),
        integer(
            "maxTables",
            "Largest number of tables read.",
            DEFAULT_MAX_TABLES as u64,
        ),
        integer(
            "maxBytes",
            "Bound on schema metadata and on each emitted row, in bytes.",
            DEFAULT_MAX_BYTES as u64,
        )
        .maximum(i32::MAX as u64),
        integer(
            "maxDurationMs",
            "Deadline for the whole snapshot, and SQLite's busy timeout.",
            DEFAULT_MAX_DURATION_MS,
        )
        .maximum(i32::MAX as u64),
        integer(
            "outputCapacity",
            "Rows buffered ahead of the query.",
            DEFAULT_OUTPUT_CAPACITY as u64,
        ),
        integer(
            "shutdownTimeoutMs",
            "Bound for stopping the snapshot worker.",
            DEFAULT_SHUTDOWN_TIMEOUT_MS,
        ),
    ])
}

/// Explicit bounds for a streamed file snapshot, not a whole-result row limit.
#[derive(Clone, Debug)]
pub struct SqliteBootstrapConfig {
    /// Database file, opened read-only. It must exist.
    pub path: PathBuf,
    /// Empty selects all ordinary application tables in the main database.
    pub tables: Vec<String>,
    /// Explicit keys, as {"table": "name", "keyColumns": [..]}. Must equal the served
    /// source's keys (checked when the provider's edge binds).
    pub table_keys: Vec<TableKey>,
    /// Most tables in the selection.
    pub max_tables: NonZeroUsize,
    /// Bounds schema metadata and each emitted row independently.
    pub max_bytes: NonZeroUsize,
    /// Deadline for the whole snapshot, in milliseconds.
    pub max_duration_ms: NonZeroU64,
    /// Rows buffered between the reader and the query.
    pub output_capacity: NonZeroUsize,
    /// Bound on waiting for the reader to stop, in milliseconds.
    pub shutdown_timeout_ms: NonZeroU64,
}

impl SqliteBootstrapConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            !self.path.as_os_str().is_empty(),
            "SQLite snapshot needs a file path"
        );
        validate_selection(&self.tables, &self.table_keys)?;
        anyhow::ensure!(
            self.output_capacity.get() <= tokio::sync::Semaphore::MAX_PERMITS,
            "SQLite snapshot channel capacity exceeds Tokio's supported bound"
        );
        anyhow::ensure!(
            self.max_bytes.get() <= i32::MAX as usize,
            "SQLite snapshot byte limit must fit signed 32-bit lengths"
        );
        anyhow::ensure!(
            self.max_duration_ms.get() <= i32::MAX as u64,
            "SQLite snapshot duration exceeds its busy-timeout bound"
        );
        Instant::now()
            .checked_add(self.duration())
            .context("SQLite snapshot deadline is not representable")?;
        Instant::now()
            .checked_add(self.timeout())
            .context("SQLite snapshot cleanup deadline is not representable")?;
        Ok(())
    }

    pub(crate) fn duration(&self) -> Duration {
        Duration::from_millis(self.max_duration_ms.get())
    }

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms.get())
    }
}
