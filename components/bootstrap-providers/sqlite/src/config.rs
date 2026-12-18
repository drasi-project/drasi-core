// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The SQLite snapshot's published configuration and its settings.

use anyhow::Result;
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::{ConfigurationRefusal, TableKey};
use drasi_sqlite_common::validate_selection;
use serde::Deserialize;
use serde_json::json;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::PathBuf,
    time::Duration,
};
use tokio::time::Instant;

/// Default `maxTables`.
pub(crate) const DEFAULT_MAX_TABLES: usize = 1024;
/// Default `maxBytes`.
pub(crate) const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Default `maxDurationMs`.
pub(crate) const DEFAULT_MAX_DURATION_MS: u64 = 300_000;
/// Default `outputCapacity`.
pub(crate) const DEFAULT_OUTPUT_CAPACITY: usize = 16;
/// Default `shutdownTimeoutMs`.
pub(crate) const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 10_000;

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

/// Returns the published `drasi.bootstrap-provider/sqlite-snapshot`
/// configuration, with the defaults of [`SqliteBootstrapConfig`].
pub fn definition() -> Schema {
    // The database file and selection decide what subscribers start from;
    // the bounds, buffering and deadlines only build the provider again.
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

/// The `drasi.bootstrap-provider/sqlite-snapshot` configuration: one flat
/// camelCase object. Its bounds limit a streamed snapshot, not the number of
/// rows it reads.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SqliteBootstrapConfig {
    /// Database file, opened read-only. It must exist.
    pub path: PathBuf,
    /// Tables to read; empty reads every regular table.
    #[serde(default)]
    pub tables: Vec<String>,
    /// Explicit keys, as {"table": "name", "keyColumns": [..]}. Must equal the served
    /// source's keys (checked when the provider's edge binds).
    #[serde(default)]
    pub table_keys: Vec<TableKey>,
    /// Most tables in the selection.
    #[serde(default = "default_max_tables")]
    pub max_tables: NonZeroUsize,
    /// Bounds schema metadata and each emitted row independently.
    #[serde(default = "default_max_bytes")]
    pub max_bytes: NonZeroUsize,
    /// Deadline for the whole snapshot, in milliseconds.
    #[serde(default = "default_max_duration_ms")]
    pub max_duration_ms: NonZeroU64,
    /// Rows buffered between the reader and the query.
    #[serde(default = "default_output_capacity")]
    pub output_capacity: NonZeroUsize,
    /// Bound on waiting for the reader to stop, in milliseconds.
    #[serde(default = "default_shutdown_timeout_ms")]
    pub shutdown_timeout_ms: NonZeroU64,
}

impl SqliteBootstrapConfig {
    /// Parses and validates a configuration; unknown keys are refused.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or an invalid value.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        config.validate()?;
        Ok(config)
    }

    /// Checks the rules the schema cannot express. A refusal of one setting
    /// names it.
    pub(crate) fn validate(&self) -> Result<()> {
        ConfigurationRefusal::ensure(
            !self.path.as_os_str().is_empty(),
            "path",
            "must name a database file",
        )?;
        validate_selection(&self.tables, &self.table_keys)?;
        ConfigurationRefusal::ensure(
            self.output_capacity.get() <= tokio::sync::Semaphore::MAX_PERMITS,
            "outputCapacity",
            "exceeds Tokio's channel capacity bound",
        )?;
        ConfigurationRefusal::ensure(
            self.max_bytes.get() <= i32::MAX as usize,
            "maxBytes",
            "must fit SQLite's signed 32-bit lengths",
        )?;
        ConfigurationRefusal::ensure(
            self.max_duration_ms.get() <= i32::MAX as u64,
            "maxDurationMs",
            "exceeds SQLite's busy-timeout bound",
        )?;
        for (field, duration) in [
            ("maxDurationMs", self.duration()),
            ("shutdownTimeoutMs", self.timeout()),
        ] {
            ConfigurationRefusal::ensure(
                Instant::now().checked_add(duration).is_some(),
                field,
                "is not representable",
            )?;
        }
        Ok(())
    }

    pub(crate) fn duration(&self) -> Duration {
        Duration::from_millis(self.max_duration_ms.get())
    }

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms.get())
    }
}
