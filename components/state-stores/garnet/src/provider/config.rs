// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `drasi.state-store/garnet` configuration: its published schema and
//! the parsed settings.

use drasi_contracts::{ChangeClass, ConfigurationRefusal};
use drasi_core::interface::StorageDurability;
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use serde_json::Value;

/// The published configuration schema.
pub(super) fn definition() -> Schema {
    Schema::new([
        Field::new(
            "connectionString",
            ValueType::String,
            true,
            "Redis or Garnet connection URL, such as redis://host:6379. It may contain a \
             password, so supply it through a reference.",
        ),
        Field::new(
            "enableArchive",
            ValueType::Boolean,
            false,
            "Keep the archive index for point-in-time queries.",
        )
        .default(Value::from(false)),
        Field::new(
            "durability",
            ValueType::String,
            false,
            "processRestart when the server's persistence and eviction configuration \
             guarantees that committed data survives a Drasi restart (the server keeps the data \
             without evicting it): the store then provides persistence. Without it the store \
             provides no persistence, and components that require it refuse it.",
        )
        .allowed([Value::from("processRestart")])
        .change(ChangeClass::Runtime),
    ])
}

/// One store's settings, parsed from a configuration the Host has checked
/// against [`definition`].
pub(super) struct GarnetStateStoreConfig {
    pub(super) connection_string: String,
    pub(super) enable_archive: bool,
    /// What the configuration declares the server guarantees; `UNKNOWN`
    /// without `durability`.
    pub(super) durability: StorageDurability,
}

impl GarnetStateStoreConfig {
    /// Parses `configuration`, adding the rules the schema cannot express:
    /// `connectionString` is a nonempty `redis://` or `rediss://` URL. Pure:
    /// it connects to nothing.
    ///
    /// # Errors
    ///
    /// A [`ConfigurationRefusal`] naming the setting.
    pub(super) fn parse(configuration: &Value) -> anyhow::Result<Self> {
        let connection_string = configuration
            .get("connectionString")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                ConfigurationRefusal::at(
                    "connectionString",
                    "Garnet indexes require a nonempty connectionString",
                )
            })?;
        ConfigurationRefusal::ensure(
            connection_string.starts_with("redis://") || connection_string.starts_with("rediss://"),
            "connectionString",
            "Garnet connectionString must be a redis:// or rediss:// URL",
        )?;
        let enable_archive = configuration
            .get("enableArchive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let durability = match configuration.get("durability").and_then(Value::as_str) {
            None => StorageDurability::UNKNOWN,
            Some("processRestart") => StorageDurability::LOCAL_PROCESS_RESTART,
            Some(other) => {
                return Err(ConfigurationRefusal::at(
                    "durability",
                    format!("unknown Garnet durability '{other}'"),
                )
                .into())
            }
        };
        Ok(Self {
            connection_string: connection_string.to_owned(),
            enable_archive,
            durability,
        })
    }
}
