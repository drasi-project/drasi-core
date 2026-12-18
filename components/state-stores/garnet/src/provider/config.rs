// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `drasi.state-store/garnet` configuration: its published schema and
//! the parsed settings.

use drasi_contracts::{ChangeClass, ConfigurationRefusal};
use drasi_core::interface::StorageDurability;
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use redis::IntoConnectionInfo;
use serde_json::Value;

/// The published configuration schema.
pub(super) fn definition() -> Schema {
    Schema::new([
        Field::new(
            "connectionString",
            ValueType::String,
            true,
            "Redis or Garnet server URL naming the host, port and database, such as \
             redis://host:6379/0. It holds no credentials: set username and password instead.",
        ),
        Field::new(
            "username",
            ValueType::String,
            false,
            "User to authenticate as (Redis ACL). Requires password.",
        )
        .secret()
        .change(ChangeClass::Runtime),
        Field::new(
            "password",
            ValueType::String,
            false,
            "Password to authenticate with, for username or the server's default user.",
        )
        .secret()
        .change(ChangeClass::Runtime),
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
    /// The server's URL, without credentials.
    pub(super) connection_string: String,
    pub(super) username: Option<String>,
    pub(super) password: Option<String>,
    pub(super) enable_archive: bool,
    /// What the configuration declares the server guarantees; `UNKNOWN`
    /// without `durability`.
    pub(super) durability: StorageDurability,
}

impl GarnetStateStoreConfig {
    /// Parses `configuration`, adding the rules the schema cannot express:
    /// `connectionString` is a nonempty `redis://` URL without credentials,
    /// and `username` comes with a `password`. Pure: it connects to nothing.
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
            connection_string.starts_with("redis://"),
            "connectionString",
            "Garnet connectionString must be a redis:// URL; rediss:// needs TLS, which this \
             build does not include",
        )?;
        // The parser's messages never repeat the URL, so they cannot echo a
        // password.
        let server = connection_string
            .into_connection_info()
            .map_err(|error| {
                ConfigurationRefusal::at(
                    "connectionString",
                    format!("Garnet connectionString is not a usable Redis URL: {error}"),
                )
            })?
            .redis;
        ConfigurationRefusal::ensure(
            server.username.is_none() && server.password.is_none(),
            "connectionString",
            "Garnet connectionString must not hold credentials: set username and password",
        )?;
        let secret = |name: &str| {
            configuration
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (username, password) = (secret("username"), secret("password"));
        ConfigurationRefusal::ensure(
            username.is_none() || password.is_some(),
            "username",
            "Garnet username requires password",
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
            username,
            password,
            enable_archive,
            durability,
        })
    }
}
