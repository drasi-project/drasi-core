// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standalone PostgreSQL snapshot's configuration and its published
//! definition.

use crate::snapshot::table_name;
use anyhow::Result;
use drasi_network_common::client_tls::ClientTls;
use drasi_plugin_sdk::contracts::{ConfigurationRefusal, SecretString, TableKey};
use drasi_postgres_common::{
    capture::settings::{
        validate_client_tls, DEFAULT_IO_TIMEOUT_MS, DEFAULT_MAX_PROTOCOL_BYTES, DEFAULT_PORT,
    },
    capture::ConnectionOptions,
    config::TlsMode,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    num::{NonZeroU64, NonZeroUsize},
    time::Duration,
};
use tokio::time::Instant;

/// Default `maxTables`.
pub(crate) const DEFAULT_MAX_TABLES: usize = 256;
/// Default `maxDurationMs`.
pub(crate) const DEFAULT_MAX_DURATION_MS: u64 = 300_000;

/// The standalone snapshot's configuration: one flat camelCase object.
/// `password` and `tlsClientPrivateKeyPem` are secret. Unknown keys at any
/// level are refused.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostgresBootstrapConfig {
    /// Server host name or address; defaults to `localhost`.
    #[serde(default = "default_host")]
    pub host: String,
    /// Server port; defaults to 5432.
    #[serde(default = "default_port")]
    pub port: u16,
    /// Database to read.
    pub database: String,
    /// Login user.
    pub user: String,
    /// Login password; a secret.
    #[serde(default)]
    pub password: SecretString,
    /// The written `sslMode`: `disable`, `prefer` or `require`;
    /// [`Self::ssl_mode`] gives the effective one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssl_mode: Option<TlsMode>,
    /// Additional CA certificates (PEM) trusted when verifying the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Private key (PEM) of the client certificate; a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
    /// Tables to read, as schema.table (public may be omitted); at least one and at most maxTables.
    pub tables: Vec<String>,
    /// Explicit keys for tables without a usable primary key.
    #[serde(default)]
    pub table_keys: Vec<TableKey>,
    /// Most tables in the selection.
    #[serde(default = "default_max_tables")]
    pub max_tables: NonZeroUsize,
    /// Largest PostgreSQL protocol message or catalog result accepted, in
    /// bytes.
    #[serde(default = "default_max_protocol_bytes")]
    pub max_protocol_bytes: NonZeroUsize,
    /// Deadline for connecting and each catalog or row read.
    #[serde(default = "default_io_timeout_ms")]
    pub io_timeout_ms: NonZeroU64,
    /// Deadline for the whole snapshot.
    #[serde(default = "default_max_duration_ms")]
    pub max_duration_ms: NonZeroU64,
}

fn default_host() -> String {
    "localhost".into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_max_tables() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_TABLES).expect("nonzero constant") }
}
fn default_max_protocol_bytes() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_PROTOCOL_BYTES).expect("nonzero constant") }
}
fn default_io_timeout_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_IO_TIMEOUT_MS).expect("nonzero constant") }
}
fn default_max_duration_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_MAX_DURATION_MS).expect("nonzero constant") }
}

/// Returns the published configuration: the source's own connection and key options
/// (`drasi_postgres_common::capture::definition::snapshot_options`) plus
/// the snapshot's explicit table list and bounds, with the serde defaults.
pub fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
    let mut options = drasi_postgres_common::capture::definition::snapshot_options();
    // The selection decides what subscribers start from; bounds and deadlines
    // only build the provider again. The shared options carry the marks of
    // `drasi_postgres_common`.
    let runtime = drasi_plugin_sdk::contracts::ChangeClass::Runtime;
    options.extend([
        Field::new("tables", ValueType::Array, true, "Tables to read, as schema.table (public may be omitted); at least one and at most maxTables."),
        Field::new("maxTables", ValueType::Integer, false, "Most tables in the selection.").default(DEFAULT_MAX_TABLES as u64).minimum(1).change(runtime),
        Field::new("ioTimeoutMs", ValueType::Integer, false, "Deadline for connecting and each catalog or row read.").default(DEFAULT_IO_TIMEOUT_MS).minimum(1).change(runtime),
        Field::new("maxDurationMs", ValueType::Integer, false, "Deadline for the whole snapshot.").default(DEFAULT_MAX_DURATION_MS).minimum(1).change(runtime),
    ]);
    Schema::new(options)
}

impl PostgresBootstrapConfig {
    /// Parses and statically validates a configuration.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type or an invalid value.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        config.validate()?;
        Ok(config)
    }

    /// The effective `sslMode`: the written one, else `require`, or `prefer`
    /// for a loopback host.
    pub fn ssl_mode(&self) -> TlsMode {
        self.ssl_mode
            .unwrap_or_else(|| TlsMode::default_for_host(&self.host))
    }

    /// Checks the rules the schema cannot express. Each refusal names its
    /// setting.
    pub(crate) fn validate(&self) -> Result<()> {
        for (field, value) in [
            ("host", self.host.as_str()),
            ("database", self.database.as_str()),
            ("user", self.user.as_str()),
        ] {
            ConfigurationRefusal::ensure(
                !value.is_empty() && !value.contains('\0'),
                field,
                "must be nonempty and contain no NUL",
            )?;
        }
        ConfigurationRefusal::ensure(self.port > 0, "port", "must be in 1..=65535")?;
        ConfigurationRefusal::ensure(
            !self.password.expose().contains('\0'),
            "password",
            "must contain no NUL",
        )?;
        ConfigurationRefusal::ensure(
            self.max_protocol_bytes.get() >= 64,
            "maxProtocolBytes",
            "must be at least 64",
        )?;
        validate_client_tls(
            &self.client_tls(),
            self.ssl_mode(),
            self.max_protocol_bytes.get(),
        )?;
        ConfigurationRefusal::ensure(
            !self.tables.is_empty() && self.tables.len() <= self.max_tables.get(),
            "tables",
            "must name at least one table and at most maxTables",
        )?;
        let mut tables = BTreeSet::new();
        for (index, table) in self.tables.iter().enumerate() {
            let (schema, name) = table_name(table);
            ConfigurationRefusal::ensure(
                !schema.is_empty()
                    && !name.is_empty()
                    && !table.contains('\0')
                    && tables.insert((schema, name)),
                format!("tables[{index}]"),
                "must be a schema.table name that is not repeated",
            )?;
        }
        let mut keys = BTreeSet::new();
        for (index, key) in self.table_keys.iter().enumerate() {
            let table = table_name(&key.table);
            ConfigurationRefusal::ensure(
                tables.contains(&table) && keys.insert(table),
                format!("tableKeys[{index}].table"),
                "must name a table in tables, once",
            )?;
            ConfigurationRefusal::ensure(
                !key.key_columns.is_empty()
                    && key
                        .key_columns
                        .iter()
                        .all(|column| !column.is_empty() && !column.contains('\0'))
                    && key.key_columns.iter().collect::<BTreeSet<_>>().len()
                        == key.key_columns.len(),
                format!("tableKeys[{index}].keyColumns"),
                "must name distinct, nonempty columns",
            )?;
        }
        for (field, duration) in [
            ("ioTimeoutMs", self.io_timeout_ms),
            ("maxDurationMs", self.max_duration_ms),
        ] {
            ConfigurationRefusal::ensure(
                Instant::now()
                    .checked_add(Duration::from_millis(duration.get()))
                    .is_some(),
                field,
                "is not representable",
            )?;
        }
        Ok(())
    }
    pub(crate) fn client_tls(&self) -> ClientTls {
        ClientTls::new(
            self.tls_ca_pem.as_deref(),
            self.tls_client_certificate_pem.as_deref(),
            self.tls_client_private_key_pem
                .as_ref()
                .map(SecretString::expose),
        )
    }
    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_millis(self.io_timeout_ms.get())
    }
    pub(crate) fn options(&self) -> ConnectionOptions<'_> {
        ConnectionOptions {
            host: &self.host,
            port: self.port,
            database: &self.database,
            user: &self.user,
            password: self.password.expose(),
            ssl_mode: self.ssl_mode(),
            tls: self.client_tls(),
            max_protocol_bytes: self.max_protocol_bytes,
            timeout: self.timeout(),
        }
    }
}
