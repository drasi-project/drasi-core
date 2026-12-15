// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! MySQL change capture (binary log replication) with directly owned network I/O.

use anyhow::{Context, Result};
use drasi_contracts::sync::RwLockExt;
use drasi_contracts::{SecretString, SourceTransactionLimits};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    num::{NonZeroU32, NonZeroU64, NonZeroUsize},
    time::Duration,
};

pub mod binlog;
pub mod catalog;
pub mod connection;
pub mod ddl;
pub mod definition;
pub mod errors;
pub mod rows;
pub mod schema;
pub mod session;
pub mod settings;
pub mod snapshot;
pub mod source;
pub mod standalone_snapshot;
#[cfg(test)]
mod tests;
pub use connection::MySqlServerError;
pub use drasi_network_common::client_tls::{ServerVerification, TlsMode};
pub use settings::{MySqlSourceSettings, StartFrom};
pub use snapshot::MySqlSnapshot;
pub use source::{MySqlBinlogCapture, MySqlCatchUp};

/// Where a source's replay progress is bound and whether it must survive a
/// process restart, which decides its declared description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MySqlProgress {
    /// No replay: the source keeps no progress.
    None,
    /// Whole transactions replay from one query's committed cursor
    /// (`source_progress`), which must be durable.
    Single,
}

/// The declaration a MySQL source with `descriptor` makes, for the loaded
/// plugin and the in-process wrapper alike. Outputs carry only source replay
/// progress, kept in the bound progress resource, so they claim no producer
/// identity. A replaying source provides `persistence` and requires it of
/// that resource, so the graph refuses binding it to volatile progress
/// before anything starts, and its output is restartable: a subscriber that
/// kept its position resumes exactly after it. A source without replay
/// keeps no progress of its own, starts again where it is configured to in
/// every process, and claims nothing.
pub fn declaration(
    progress: MySqlProgress,
    descriptor: &drasi_contracts::ComponentDescriptor,
) -> drasi_contracts::InstanceDeclaration {
    use drasi_contracts::{Capability, Claim, InstanceDeclaration};
    match progress {
        MySqlProgress::None => InstanceDeclaration::undeclared(),
        MySqlProgress::Single => InstanceDeclaration::undeclared()
            .providing(Claim::component(Capability::Persistence))
            .providing_on_outputs(descriptor, Capability::RestartableOutput)
            .requiring(Claim::slot(Capability::Persistence, "source_progress")),
    }
}

/// The lists of a MySQL source keeping `progress` ([`declaration`]).
pub fn kind_capabilities(progress: MySqlProgress) -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim, KindCapabilities};
    match progress {
        MySqlProgress::None => KindCapabilities::new(),
        MySqlProgress::Single => KindCapabilities::new()
            .with_provides(Claim::component(Capability::Persistence))
            .with_provides(Claim::any_output(Capability::RestartableOutput))
            .with_requires(Claim::slot(Capability::Persistence, "source_progress")),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MySqlConnectionConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: SecretString,
    pub ssl_mode: TlsMode,
    /// How a TLS connection checks the server certificate.
    #[serde(default)]
    pub tls_verify: ServerVerification,
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) presented for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_cert_pem: Option<String>,
    /// PKCS#8 private key (PEM) of the client certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_key_pem: Option<SecretString>,
    pub server_id: NonZeroU32,
    pub heartbeat_interval_ms: NonZeroU64,
}

impl MySqlConnectionConfig {
    pub fn validate(&self, max_bytes: usize) -> Result<()> {
        self.validate_with_activation_credentials(max_bytes, false)
    }

    pub fn validate_with_activation_credentials(
        &self,
        max_bytes: usize,
        credentials_bound: bool,
    ) -> Result<()> {
        anyhow::ensure!(
            !self.host.trim().is_empty()
                && self.port != 0
                && (credentials_bound || !self.user.is_empty())
                && settings::validate_identifier("database", &self.database).is_ok()
                && self.text_fields().iter().all(|value| !value.contains('\0')),
            "invalid MySQL connection settings"
        );
        anyhow::ensure!(
            max_bytes >= 256 && max_bytes <= u32::MAX as usize,
            "MySQL protocol byte limit must be between 256 and u32::MAX"
        );
        anyhow::ensure!(
            self.text_fields()
                .iter()
                .map(|value| value.len())
                .sum::<usize>()
                <= max_bytes / 2,
            "MySQL connection settings exceed protocol byte limit"
        );
        for pem in [
            self.tls_ca_pem.as_deref(),
            self.tls_client_cert_pem.as_deref(),
            self.tls_client_key_pem.as_ref().map(SecretString::expose),
        ] {
            anyhow::ensure!(
                pem.as_ref().is_none_or(|pem| !pem.is_empty()
                    && pem.len() <= drasi_network_common::config::MAX_PEM_BYTES
                    && pem.len() <= max_bytes),
                "MySQL TLS PEM material must fit the protocol limit and 256 KiB"
            );
        }
        anyhow::ensure!(
            self.tls_client_cert_pem.is_some() == self.tls_client_key_pem.is_some(),
            "MySQL client certificate and key must be configured together"
        );
        Ok(())
    }

    fn text_fields(&self) -> [&str; 4] {
        [
            &self.host,
            &self.database,
            &self.user,
            self.password.expose(),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MySqlOutput {
    Changes,
    Transactions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MySqlRetention {
    /// Resume only while the server retains the requested history; gaps fail.
    Server,
    /// Requires automatic expiry disabled; never changes settings or purges logs.
    UntilProcessed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MySqlStartPosition {
    Start,
    End,
    Gtid {
        set: String,
    },
    Position {
        file: String,
        position: u32,
    },
    /// Opt-in server-wide read locking, only while establishing the initial view.
    Snapshot {
        lock_timeout_ms: NonZeroU64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MySqlConfig {
    pub connection: MySqlConnectionConfig,
    pub tables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub table_keys: Vec<crate::TableKey>,
    pub start: MySqlStartPosition,
    pub output: MySqlOutput,
    pub replay: Option<MySqlRetention>,
    pub transactions: SourceTransactionLimits,
    pub max_protocol_bytes: NonZeroUsize,
    pub io_timeout_ms: NonZeroU64,
    /// Total time to keep reconnecting after a transport failure; `0`
    /// disables reconnection.
    #[serde(default = "default_reconnect_budget_ms")]
    pub reconnect_budget_ms: u64,
}

fn default_reconnect_budget_ms() -> u64 {
    settings::DEFAULT_RECONNECT_BUDGET_MS
}

impl MySqlConfig {
    pub fn validate(&self) -> Result<()> {
        self.validate_common()?;
        anyhow::ensure!(
            self.replay.is_none()
                || (self.output == MySqlOutput::Transactions
                    && matches!(
                        self.start,
                        MySqlStartPosition::Position { .. } | MySqlStartPosition::Snapshot { .. }
                    )),
            "MySQL replay requires transaction output and a fixed initial position"
        );
        if matches!(self.start, MySqlStartPosition::Snapshot { .. }) {
            anyhow::ensure!(
                self.replay.is_some(),
                "MySQL snapshot requires query-owned replay"
            );
        }
        Ok(())
    }

    fn validate_common(&self) -> Result<()> {
        let connection = &self.connection;
        connection.validate(self.max_protocol_bytes.get())?;
        anyhow::ensure!(
            connection.heartbeat_interval_ms.get() <= u64::MAX / 1_000_000,
            "MySQL heartbeat duration exceeds protocol range"
        );
        anyhow::ensure!(
            self.tables
                .iter()
                .all(|table| settings::validate_identifier("table", table).is_ok())
                && self.tables.iter().collect::<BTreeSet<_>>().len() == self.tables.len(),
            "MySQL requires distinct valid table names"
        );
        anyhow::ensure!(
            self.reconnect_budget_ms <= settings::MAX_RECONNECT_BUDGET_MS,
            "MySQL reconnect budget is at most one day"
        );
        anyhow::ensure!(
            self.table_keys
                .iter()
                .map(|key| &key.table)
                .collect::<BTreeSet<_>>()
                .len()
                == self.table_keys.len(),
            "duplicate MySQL table key configuration"
        );
        for key in &self.table_keys {
            anyhow::ensure!(
                settings::validate_identifier("table", &key.table).is_ok()
                    && (self.tables.is_empty() || self.tables.contains(&key.table))
                    && !key.key_columns.is_empty()
                    && key.key_columns.iter().collect::<BTreeSet<_>>().len()
                        == key.key_columns.len()
                    && key.key_columns.iter().all(|column| !column.is_empty()
                        && column.chars().count() <= 64
                        && !column.contains('\0')),
                "invalid MySQL table key configuration"
            );
        }
        if let MySqlStartPosition::Position { file, position } = &self.start {
            file_number(file)?;
            anyhow::ensure!(*position >= 4, "MySQL binlog positions start at four");
        }
        if let MySqlStartPosition::Gtid { set } = &self.start {
            parse_gtid_set(set)?;
        }
        if let MySqlStartPosition::Snapshot { lock_timeout_ms } = self.start {
            anyhow::ensure!(
                lock_timeout_ms.get() <= 31_536_000_000,
                "MySQL snapshot lock timeout exceeds one year"
            );
        }
        tokio::time::Instant::now()
            .checked_add(self.timeout())
            .context("invalid MySQL I/O deadline")?;
        tokio::time::Instant::now()
            .checked_add(self.transactions.duration())
            .context("invalid MySQL transaction deadline")?;
        Ok(())
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.io_timeout_ms.get())
    }

    /// The reconnect budget, or `None` when reconnection is disabled.
    pub fn reconnect_budget(&self) -> Option<Duration> {
        (self.reconnect_budget_ms > 0).then(|| Duration::from_millis(self.reconnect_budget_ms))
    }

    /// The configuration with activation credentials applied.
    pub fn with_credentials(&self, user: String, password: String) -> Self {
        let mut config = self.clone();
        config.connection.user = user;
        config.connection.password = password.into();
        config
    }
}

/// The user and password a source's current activation connects with, shared
/// with its paired bootstrap providers. `None` while the source is not
/// activated with host credentials.
pub type ActivationCredentials = std::sync::Arc<std::sync::RwLock<Option<(String, String)>>>;

/// `config` with the paired source's activation credentials, if any.
pub fn with_activation(
    config: &MySqlConfig,
    activation: Option<&ActivationCredentials>,
) -> MySqlConfig {
    let credentials = activation.and_then(|activation| activation.read_recover().clone());
    match credentials {
        Some((user, password)) => config.with_credentials(user, password),
        None => config.clone(),
    }
}

/// Source/bootstrap coordination protocols shared by the MySQL source
/// (which declares and implements them) and the bootstrap library (whose
/// paired factories require them).
pub mod coordination {
    use drasi_contracts::BootstrapProtocol;

    /// `drasi.source/mysql-transactions` with `startFrom: snapshot` and
    /// `drasi.bootstrap-provider/mysql-coordinated`.
    pub const PROTOCOL_MYSQL_COORDINATED_TRANSACTIONS: &str =
        "drasi.protocol.mysql.coordinated-transactions";
    /// Version of every MySQL coordination protocol.
    pub const VERSION: u32 = 1;

    /// The versioned protocol named `name` (the constant above).
    pub fn protocol(name: &str) -> BootstrapProtocol {
        BootstrapProtocol::new(name, VERSION)
    }
}

pub fn parse_gtid_set(value: &str) -> Result<Vec<mysql_common::packets::Sid<'static>>> {
    use std::str::FromStr;
    anyhow::ensure!(value.len() <= 60 * 1024, "MySQL GTID set exceeds 60 KiB");
    let values = value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            mysql_common::packets::Sid::from_str(entry)
                .with_context(|| format!("Invalid GTID set entry '{entry}'"))
        })
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(
        !values.is_empty(),
        "Invalid GTID set: no GTID intervals were provided"
    );
    Ok(values)
}

pub fn file_number(file: &str) -> Result<u32> {
    let (prefix, number) = file
        .rsplit_once('.')
        .context("MySQL binlog file requires a numeric suffix")?;
    anyhow::ensure!(
        !prefix.is_empty()
            && prefix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            && number.len() >= 6
            && number.bytes().all(|byte| byte.is_ascii_digit()),
        "invalid MySQL binlog filename"
    );
    let number: u32 = number.parse()?;
    anyhow::ensure!(number != 0, "MySQL binlog file number must be positive");
    Ok(number)
}
