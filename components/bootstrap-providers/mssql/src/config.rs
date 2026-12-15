// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The read-only snapshot's configuration and its published definition.

use anyhow::{Context, Result};
use drasi_mssql_common::capture::{definition, provider::DEFAULT_STOP_TIMEOUT_MS, CdcSettings};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};

/// Upper bound on `stopTimeoutMs`.
pub const MAX_STOP_TIMEOUT_MS: u64 = 3_600_000;

/// The read-only snapshot's configuration: optional `labels` (an upper bound
/// on the tables read, each query's labels narrowing it) and `stopTimeoutMs`
/// beside the same flat settings the source accepts. The served
/// source and stream come from the graph relation. Only `password` is secret.
#[derive(Clone, Debug)]
pub struct MsSqlBootstrapConfig {
    /// Upper bound on the tables read; each query's labels narrow it further. Empty reads every
    /// configured table.
    pub labels: Vec<String>,
    /// Milliseconds `stop` waits for snapshot cleanup.
    pub stop_timeout_ms: u64,
    /// The source's flat settings (without `barrierTable`).
    pub settings: CdcSettings,
}

impl MsSqlBootstrapConfig {
    /// Parses and validates a configuration object.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or an invalid value.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let mut object = value
            .as_object()
            .context("SQL Server bootstrap configuration must be an object")?
            .clone();
        let labels = match object.remove("labels") {
            None => Vec::new(),
            Some(value) => serde_json::from_value(value).context("labels must be strings")?,
        };
        let stop_timeout_ms = match object.remove("stopTimeoutMs") {
            None => DEFAULT_STOP_TIMEOUT_MS,
            Some(value) => value
                .as_u64()
                .filter(|ms| (1..=MAX_STOP_TIMEOUT_MS).contains(ms))
                .context("stopTimeoutMs must be an integer in 1..=3600000")?,
        };
        let settings = CdcSettings::from_value(serde_json::Value::Object(object))?;
        Ok(Self {
            labels,
            stop_timeout_ms,
            settings,
        })
    }
}

/// Returns the read-only snapshot's published configuration: `labels` and
/// `stopTimeoutMs` beside the source's own settings options (from the shared
/// `drasi_mssql_common::capture::definition`), without the source-only
/// `barrierTable`.
pub fn definition() -> Schema {
    let mut options = vec![
        Field::new("labels", ValueType::Array, false, "Upper bound on the tables read; each query's labels narrow it further. Empty reads every configured table.")
            .default(serde_json::json!([])),
        // Only how long stop waits: the shared options carry the marks of
        // `drasi_mssql_common`.
        Field::new("stopTimeoutMs", ValueType::Integer, false, "How long stop waits for snapshot cleanup.")
            .default(DEFAULT_STOP_TIMEOUT_MS)
            .minimum(1)
            .maximum(MAX_STOP_TIMEOUT_MS)
            .change(drasi_plugin_sdk::contracts::ChangeClass::Runtime),
    ];
    options.extend(
        definition::options()
            .into_iter()
            .filter(|option| option.name() != "barrierTable"),
    );
    Schema::new(options)
}
