// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The read-only snapshot's configuration and its published definition.

use anyhow::{Context, Result};
use drasi_mssql_common::capture::{definition, provider::DEFAULT_STOP_TIMEOUT_MS, CdcSettings};
use drasi_plugin_sdk::contracts::{ConfigurationRefusal, RefusesSetting};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};

/// Upper bound on `stopTimeoutMs`.
pub const MAX_STOP_TIMEOUT_MS: u64 = 3_600_000;

/// The read-only snapshot's configuration: optional `labels` (an upper bound
/// on the tables read, each query's labels narrowing it) and `stopTimeoutMs`
/// beside the options a snapshot takes from the source
/// (`drasi_mssql_common::capture::definition::snapshot_options`). The served
/// source and stream come from the graph relation. Only `password` is secret.
#[derive(Clone, Debug)]
pub struct MsSqlBootstrapConfig {
    /// Upper bound on the tables read; each query's labels narrow it further. Empty reads every
    /// configured table.
    pub labels: Vec<String>,
    /// Milliseconds `stop` waits for snapshot cleanup.
    pub stop_timeout_ms: u64,
    /// The source's flat settings; the options a snapshot does not take
    /// keep their defaults.
    pub settings: CdcSettings,
}

impl MsSqlBootstrapConfig {
    /// Parses and validates a configuration object against the published
    /// [`definition`]. A key the definition does not publish, such as the
    /// source's `pollIntervalMs` or `barrierTable`, is refused at that key,
    /// and each refusal of a rule names its setting.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or an invalid value.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let mut object = value
            .as_object()
            .context("SQL Server bootstrap configuration must be an object")?
            .clone();
        let published = definition().published();
        for key in object.keys() {
            ConfigurationRefusal::ensure(
                published.fields.contains_key(key),
                key.as_str(),
                "is not a setting of a read-only SQL Server snapshot",
            )?;
        }
        published.validate(value)?;
        let labels = match object.remove("labels") {
            None => Vec::new(),
            Some(value) => serde_json::from_value(value)
                .context("labels must be strings")
                .at_setting("labels")?,
        };
        let stop_timeout_ms = match object.remove("stopTimeoutMs") {
            None => DEFAULT_STOP_TIMEOUT_MS,
            Some(value) => value
                .as_u64()
                .filter(|ms| (1..=MAX_STOP_TIMEOUT_MS).contains(ms))
                .with_context(|| {
                    format!("stopTimeoutMs must be an integer in 1..={MAX_STOP_TIMEOUT_MS}")
                })
                .at_setting("stopTimeoutMs")?,
        };
        let settings = CdcSettings::from_value(serde_json::Value::Object(object))?;
        // A standalone snapshot has no activation credentials.
        settings.validate_credentials(false)?;
        ConfigurationRefusal::ensure(
            !settings.tables.is_empty(),
            "tables",
            "a read-only SQL Server snapshot requires an explicit table list",
        )?;
        Ok(Self {
            labels,
            stop_timeout_ms,
            settings,
        })
    }
}

/// Returns the read-only snapshot's published configuration: `labels` and
/// `stopTimeoutMs` beside the source's own settings options that a snapshot
/// takes (`drasi_mssql_common::capture::definition::snapshot_options`).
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
    options.extend(definition::snapshot_options());
    Schema::new(options)
}
