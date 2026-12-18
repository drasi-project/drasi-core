// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The flat PostgreSQL configuration shared by the source and
//! its bootstrap providers, and the identity of the replication slots they
//! own.
//!
//! The configuration is a single object of camelCase fields. `password` is a
//! top-level field so the host can resolve it from a secret reference. A
//! managed slot's name is derived from the graph and source identifiers, so
//! erasing disposal can find and remove exactly the slots this source owns.

use super::*;
use crate::config::{default_tls_mode, TlsMode};
use drasi_contracts::RefusesSetting;
use drasi_contracts::{SecretString, TableKey};
use drasi_network_common::client_tls::ClientTls;

/// Default PostgreSQL port.
pub const DEFAULT_PORT: u16 = 5432;
/// Default bound on one PostgreSQL protocol message or metadata result.
pub const DEFAULT_MAX_PROTOCOL_BYTES: usize = 16 * 1024 * 1024;
/// Default I/O deadline for connection, metadata and feedback operations.
pub const DEFAULT_IO_TIMEOUT_MS: u64 = 30_000;
/// Default standby-status interval. It must stay below the server's
/// `wal_sender_timeout` (60 s by default) so an idle or paused source is not
/// disconnected.
pub const DEFAULT_FEEDBACK_INTERVAL_MS: u64 = 10_000;
/// Default bound on the changes in one source transaction.
pub const DEFAULT_MAX_TRANSACTION_CHANGES: usize = 100_000;
/// Default bound on the encoded bytes of one source transaction.
pub const DEFAULT_MAX_TRANSACTION_BYTES: usize = 64 * 1024 * 1024;
/// Default deadline for assembling and publishing one source transaction.
pub const DEFAULT_MAX_TRANSACTION_DURATION_MS: u64 = 300_000;
/// Default total time allowed for reconnecting after a transport failure.
pub const DEFAULT_RECONNECT_BUDGET_MS: u64 = 300_000;
/// WAL a source keeps behind the server's WAL end while every subscriber is
/// stopped: 1 GiB.
pub const DEFAULT_STOPPED_HISTORY_LIMIT_BYTES: u64 = 1 << 30;
/// Upper bound on a configured reconnect budget.
pub const MAX_RECONNECT_BUDGET_MS: u64 = 86_400_000;
/// Longest PostgreSQL identifier (`NAMEDATALEN - 1`).
pub const MAX_IDENTIFIER_BYTES: usize = 63;
/// Longest coordinated slot prefix: the provider appends `_` and 32 hex digits.
pub const MAX_MANAGED_PREFIX_BYTES: usize = 30;

/// The client TLS rules shared by the source and the standalone snapshot:
/// the shared [`ClientTls`] checks, a client certificate only with TLS, and
/// every PEM value within the protocol limit.
pub fn validate_client_tls(
    tls: &ClientTls,
    ssl_mode: TlsMode,
    max_protocol_bytes: usize,
) -> Result<()> {
    tls.validate()?;
    drasi_contracts::ConfigurationRefusal::ensure(
        !tls.has_identity() || ssl_mode != TlsMode::Disable,
        "sslMode",
        "a TLS client certificate requires an sslMode other than disable",
    )?;
    for (field, pem) in [
        ("tlsCaPem", tls.ca_pem.as_deref()),
        ("tlsClientCertificatePem", tls.certificate_pem.as_deref()),
        (
            "tlsClientPrivateKeyPem",
            tls.private_key_pem.as_ref().map(|key| key.expose()),
        ),
    ] {
        drasi_contracts::ConfigurationRefusal::ensure(
            pem.is_none_or(|pem| pem.len() <= max_protocol_bytes),
            field,
            "PostgreSQL TLS PEM values must fit maxProtocolBytes",
        )?;
    }
    Ok(())
}

/// Who creates, owns and removes the replication slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SlotOwnership {
    /// The source creates its slot on first start and drops it on erasing
    /// disposal. The name is derived from the instance, graph and source
    /// identifiers.
    #[default]
    Managed,
    /// An operator creates and removes `slotName`; the source never creates
    /// or drops it.
    External,
}

/// The instance and graph a managed slot belongs to. Every slot of one
/// graph starts with the same prefix ([`SlotScope::prefix`]), so the slots
/// of a graph can be told apart from other graphs' on the same database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotScope {
    /// The DrasiLib instance.
    pub instance: String,
    /// The graph.
    pub graph: String,
}

const GRAPH_TAG_HEX: usize = 10;
const SOURCE_TAG_HEX: usize = 13;
const SUFFIX_HEX: usize = 32;

impl SlotScope {
    /// The scope of `graph` in `instance`.
    pub fn new(instance: impl Into<String>, graph: impl Into<String>) -> Self {
        Self {
            instance: instance.into(),
            graph: graph.into(),
        }
    }

    fn digest(&self, parts: &[&str]) -> String {
        let mut hash = Sha256::new();
        hash.update(b"drasi.postgres/slot/v1\0");
        for part in [self.instance.as_str(), self.graph.as_str()]
            .into_iter()
            .chain(parts.iter().copied())
        {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// The prefix every managed slot of this graph starts with.
    pub fn prefix(&self) -> String {
        format!("drasi_{}_", &self.digest(&["graph"])[..GRAPH_TAG_HEX])
    }
}

/// The slot names a managed source owns, derived from its identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotIdentity {
    /// Prefix of every slot this source owns, including coordinated snapshot
    /// slots (`{prefix}_{32 hex digits}`): the graph's prefix
    /// ([`SlotScope::prefix`]) and a tag of the source.
    pub prefix: String,
    /// The managed live slot used without a coordinated snapshot.
    pub live: String,
}

impl SlotIdentity {
    /// Derives the identity for `source` in `scope`. Stable across restarts,
    /// processes and configuration updates; distinct across instances and
    /// graphs.
    pub fn derive(scope: &SlotScope, source: &ComponentId) -> Self {
        let source_tag = scope.digest(&[source.as_str(), "prefix"]);
        let prefix = format!("{}{}", scope.prefix(), &source_tag[..SOURCE_TAG_HEX]);
        let live = format!(
            "{prefix}_{}",
            &scope.digest(&[source.as_str(), "live"])[..SUFFIX_HEX]
        );
        Self { prefix, live }
    }

    /// Whether `slot` is one of the slots this identity owns.
    pub fn owns(&self, slot: &str) -> bool {
        validate_managed_slot(&self.prefix, slot).is_ok()
    }

    /// The source prefix of a managed slot of `scope`'s graph, or `None`
    /// for any other slot name.
    pub fn source_prefix(scope: &SlotScope, slot: &str) -> Option<String> {
        let graph = scope.prefix();
        let tail = slot.strip_prefix(&graph)?;
        let (tag, suffix) = tail.split_once('_')?;
        let hex = |text: &str, length: usize| {
            text.len() == length
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        };
        (hex(tag, SOURCE_TAG_HEX) && hex(suffix, SUFFIX_HEX)).then(|| format!("{graph}{tag}"))
    }
}

/// Runtime-only slot selection; never serialized.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RuntimeSlot {
    /// The instance the configuration runs in, which a managed slot's name
    /// carries.
    instance: Option<String>,
    identity: Option<SlotIdentity>,
    active: Option<String>,
}

/// PostgreSQL CDC configuration, shared by the source and its
/// bootstrap providers so both compute the same binding.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostgresTransactionConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub database: String,
    pub user: String,
    /// Optional when the host supplies activation credentials; an unwritten
    /// password is not written back.
    #[serde(default, skip_serializing_if = "SecretString::is_empty")]
    pub password: SecretString,
    /// The written `sslMode`; [`Self::ssl_mode`] gives the effective one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssl_mode: Option<TlsMode>,
    /// Additional trusted CA certificates (PEM) for TLS verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    /// Client certificate chain (PEM) presented for mutual TLS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    /// Private key (PEM) of the client certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
    /// The publication to stream. It must publish inserts, updates and
    /// deletes, and must not publish TRUNCATE.
    pub publication: String,
    /// Tables to emit (`schema.table`); empty means every publication table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub table_keys: Vec<TableKey>,
    #[serde(default)]
    pub slot_ownership: SlotOwnership,
    /// Required for `external` ownership; rejected for `managed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_name: Option<String>,
    /// Initial cursor before the first checkpoint. When absent, streaming
    /// starts at the slot's confirmed position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_lsn: Option<String>,
    #[serde(default = "default_max_transaction_changes")]
    pub max_transaction_changes: NonZeroUsize,
    #[serde(default = "default_max_transaction_bytes")]
    pub max_transaction_bytes: NonZeroUsize,
    #[serde(default = "default_max_transaction_duration_ms")]
    pub max_transaction_duration_ms: NonZeroU64,
    #[serde(default = "default_max_protocol_bytes")]
    pub max_protocol_bytes: NonZeroUsize,
    #[serde(default = "default_io_timeout_ms")]
    pub io_timeout_ms: NonZeroU64,
    #[serde(default = "default_feedback_interval_ms")]
    pub feedback_interval_ms: NonZeroU64,
    /// Total time to keep reconnecting after a transport failure; `0`
    /// disables reconnection.
    #[serde(default = "default_reconnect_budget_ms")]
    pub reconnect_budget_ms: u64,
    /// While every subscriber is stopped, the WAL the slot keeps behind the
    /// server's WAL end, in bytes. Beyond it the source confirms the oldest
    /// WAL as released; a subscriber that returns behind it takes a new
    /// snapshot or fails. While any subscriber runs, its position bounds the
    /// slot instead.
    #[serde(default = "default_stopped_history_limit_bytes")]
    pub stopped_history_limit_bytes: u64,
    #[serde(skip)]
    runtime: RuntimeSlot,
}

fn default_host() -> String {
    "localhost".into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_max_transaction_changes() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_TRANSACTION_CHANGES).expect("nonzero constant") }
}
fn default_max_transaction_bytes() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_TRANSACTION_BYTES).expect("nonzero constant") }
}
fn default_max_transaction_duration_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_MAX_TRANSACTION_DURATION_MS).expect("nonzero constant") }
}
fn default_max_protocol_bytes() -> NonZeroUsize {
    const { NonZeroUsize::new(DEFAULT_MAX_PROTOCOL_BYTES).expect("nonzero constant") }
}
fn default_io_timeout_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_IO_TIMEOUT_MS).expect("nonzero constant") }
}
fn default_feedback_interval_ms() -> NonZeroU64 {
    const { NonZeroU64::new(DEFAULT_FEEDBACK_INTERVAL_MS).expect("nonzero constant") }
}
fn default_reconnect_budget_ms() -> u64 {
    DEFAULT_RECONNECT_BUDGET_MS
}
fn default_stopped_history_limit_bytes() -> u64 {
    DEFAULT_STOPPED_HISTORY_LIMIT_BYTES
}

impl PostgresTransactionConfig {
    /// The client TLS settings ([`ClientTls`]).
    pub fn client_tls(&self) -> ClientTls {
        ClientTls::new(
            self.tls_ca_pem.as_deref(),
            self.tls_client_certificate_pem.as_deref(),
            self.tls_client_private_key_pem
                .as_ref()
                .map(SecretString::expose),
        )
    }

    /// The effective `sslMode`: the written one, else `require`, or `prefer`
    /// for a loopback host.
    pub fn ssl_mode(&self) -> TlsMode {
        self.ssl_mode
            .unwrap_or_else(|| default_tls_mode(&self.host))
    }

    /// A configuration with every operational default, for the given
    /// connection, publication and slot ownership.
    pub fn new(
        host: impl Into<String>,
        port: u16,
        database: impl Into<String>,
        user: impl Into<String>,
        publication: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            database: database.into(),
            user: user.into(),
            password: SecretString::default(),
            ssl_mode: None,
            tls_ca_pem: None,
            tls_client_certificate_pem: None,
            tls_client_private_key_pem: None,
            publication: publication.into(),
            tables: Vec::new(),
            table_keys: Vec::new(),
            slot_ownership: SlotOwnership::Managed,
            slot_name: None,
            start_lsn: None,
            max_transaction_changes: default_max_transaction_changes(),
            max_transaction_bytes: default_max_transaction_bytes(),
            max_transaction_duration_ms: default_max_transaction_duration_ms(),
            max_protocol_bytes: default_max_protocol_bytes(),
            io_timeout_ms: default_io_timeout_ms(),
            feedback_interval_ms: default_feedback_interval_ms(),
            reconnect_budget_ms: default_reconnect_budget_ms(),
            stopped_history_limit_bytes: default_stopped_history_limit_bytes(),
            runtime: RuntimeSlot::default(),
        }
    }

    /// Uses an operator-owned slot.
    pub fn with_external_slot(mut self, slot: impl Into<String>) -> Self {
        self.slot_ownership = SlotOwnership::External;
        self.slot_name = Some(slot.into());
        self
    }

    /// Source transaction limits built from the flat limit fields.
    pub fn transactions(&self) -> SourceTransactionLimits {
        SourceTransactionLimits {
            max_changes: self.max_transaction_changes,
            max_bytes: self.max_transaction_bytes,
            max_duration_ms: self.max_transaction_duration_ms,
        }
    }

    /// Binds the configuration to the instance it runs in, from its
    /// creation request's scope.
    pub fn bind_instance(&mut self, instance: &str) -> Result<()> {
        drasi_contracts::validate_identifier("instance", instance)?;
        self.runtime.instance = Some(instance.to_owned());
        Ok(())
    }

    /// The scope of this configuration's managed slots in `graph`.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration is not bound to an instance.
    pub fn slot_scope(&self, graph: &str) -> Result<SlotScope> {
        drasi_contracts::validate_identifier("graph", graph)?;
        let instance = self
            .runtime
            .instance
            .as_deref()
            .context("managed PostgreSQL slots need the instance the source runs in")?;
        Ok(SlotScope::new(instance, graph))
    }

    /// Binds a managed configuration to its owner. Required before any
    /// connection for `managed` ownership, after [`Self::bind_instance`];
    /// a no-op for `external`.
    pub fn resolve(&mut self, graph: &str, source: &ComponentId) -> Result<()> {
        drasi_contracts::validate_identifier("graph", graph)?;
        if self.slot_ownership == SlotOwnership::Managed {
            let scope = self.slot_scope(graph)?;
            self.runtime.identity = Some(SlotIdentity::derive(&scope, source));
        }
        Ok(())
    }

    /// A copy that streams from `slot`, a slot this configuration owns
    /// (a coordinated snapshot's slot), starting at `start`.
    pub fn with_active_slot(&self, slot: String, start: u64) -> Self {
        let mut config = self.clone();
        config.runtime.active = Some(slot);
        config.start_lsn = Some(format_lsn(start));
        config
    }

    /// The managed identity, when ownership is managed and resolved.
    pub fn slot_identity(&self) -> Option<&SlotIdentity> {
        self.runtime.identity.as_ref()
    }

    /// The slot this configuration streams from. Empty only for an unresolved
    /// managed configuration, which [`Self::validate`] rejects.
    pub fn slot_name(&self) -> &str {
        if let Some(active) = &self.runtime.active {
            return active;
        }
        match self.slot_ownership {
            SlotOwnership::External => self.slot_name.as_deref().unwrap_or_default(),
            SlotOwnership::Managed => self
                .runtime
                .identity
                .as_ref()
                .map_or("", |identity| identity.live.as_str()),
        }
    }

    /// The coordinated snapshot slot prefix. Coordinated snapshots require
    /// managed ownership.
    pub fn managed_prefix(&self) -> Result<&str> {
        Ok(&self
            .slot_identity()
            .context("coordinated PostgreSQL snapshots require managed slot ownership")?
            .prefix)
    }

    /// Whether the source may create the slot it streams from.
    pub fn creates_slot(&self) -> bool {
        self.slot_ownership == SlotOwnership::Managed && self.runtime.active.is_none()
    }

    /// The initial cursor, when configured.
    pub fn start_lsn(&self) -> Result<Option<u64>> {
        self.start_lsn.as_deref().map(parse_lsn).transpose()
    }

    /// Validates the configuration without I/O. Managed configurations must
    /// be resolved first.
    pub fn validate(&self) -> Result<()> {
        self.validate_static()?;
        anyhow::ensure!(
            !self.slot_name().is_empty(),
            "managed PostgreSQL slot ownership is not bound to a graph and source"
        );
        Ok(())
    }

    /// Validates the configuration for a coordinated snapshot, which creates
    /// and hands over its own managed slots.
    pub fn validate_coordinated(&self) -> Result<()> {
        self.validate()?;
        anyhow::ensure!(
            self.managed_prefix()?.len() <= MAX_MANAGED_PREFIX_BYTES,
            "managed PostgreSQL slot prefix is too long"
        );
        Ok(())
    }

    /// Validation that needs no owner identity.
    pub fn validate_static(&self) -> Result<()> {
        for (name, value) in [
            ("host", &self.host),
            ("database", &self.database),
            ("user", &self.user),
            ("publication", &self.publication),
        ] {
            drasi_contracts::ConfigurationRefusal::ensure(
                !value.is_empty() && !value.contains('\0'),
                name,
                format!("PostgreSQL {name} must be nonempty and contain no NUL"),
            )?;
        }
        drasi_contracts::ConfigurationRefusal::ensure(
            self.port != 0,
            "port",
            "PostgreSQL port must be 1..=65535",
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            !self.password.expose().contains('\0'),
            "password",
            "PostgreSQL password cannot contain NUL",
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            self.database.len() <= MAX_IDENTIFIER_BYTES
                && self.publication.len() <= MAX_IDENTIFIER_BYTES,
            "database",
            "PostgreSQL database and publication names are at most 63 bytes",
        )?;
        match self.slot_ownership {
            SlotOwnership::External => {
                let slot = self
                    .slot_name
                    .as_deref()
                    .context("external PostgreSQL slot ownership requires slotName")
                    .at_setting("slotName")?;
                validate_slot_name(slot).at_setting("slotName")?;
            }
            SlotOwnership::Managed => drasi_contracts::ConfigurationRefusal::ensure(
                self.slot_name.is_none(),
                "slotName",
                "managed PostgreSQL slots are named by the source; remove slotName or use external ownership",
            )?,
        }
        for table in &self.tables {
            drasi_contracts::ConfigurationRefusal::ensure(
                !table.is_empty() && !table.contains('\0'),
                "tables",
                "PostgreSQL table names must be nonempty and contain no NUL",
            )?;
        }
        let mut keyed = BTreeSet::new();
        for key in &self.table_keys {
            drasi_contracts::ConfigurationRefusal::ensure(
                keyed.insert(table_name(&key.table)),
                "tableKeys",
                format!(
                    "duplicate PostgreSQL table key configuration for {}",
                    key.table
                ),
            )?;
            drasi_contracts::ConfigurationRefusal::ensure(
                !key.key_columns.is_empty()
                    && key.key_columns.iter().collect::<BTreeSet<_>>().len()
                        == key.key_columns.len(),
                "tableKeys",
                "PostgreSQL table key columns must be nonempty and unique",
            )?;
        }
        drasi_contracts::ConfigurationRefusal::ensure(
            self.max_protocol_bytes.get() >= 64,
            "maxProtocolBytes",
            "PostgreSQL protocol byte limit must be at least 64",
        )?;
        validate_client_tls(
            &self.client_tls(),
            self.ssl_mode(),
            self.max_protocol_bytes.get(),
        )?;
        drasi_contracts::ConfigurationRefusal::ensure(
            self.reconnect_budget_ms <= MAX_RECONNECT_BUDGET_MS,
            "reconnectBudgetMs",
            format!("PostgreSQL reconnectBudgetMs is at most {MAX_RECONNECT_BUDGET_MS}"),
        )?;
        self.start_lsn().at_setting("startLsn")?;
        Instant::now()
            .checked_add(self.transactions().duration())
            .ok_or(SourceTransactionError::InvalidDeadline)?;
        anyhow::ensure!(
            Instant::now().checked_add(self.timeout()).is_some()
                && Instant::now()
                    .checked_add(Duration::from_millis(self.feedback_interval_ms.get()))
                    .is_some(),
            "PostgreSQL I/O or heartbeat duration is not representable"
        );
        Ok(())
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.io_timeout_ms.get())
    }

    pub fn feedback_interval(&self) -> Duration {
        Duration::from_millis(self.feedback_interval_ms.get())
    }

    /// The reconnect budget, or `None` when reconnection is disabled.
    pub fn reconnect_budget(&self) -> Option<Duration> {
        (self.reconnect_budget_ms > 0).then(|| Duration::from_millis(self.reconnect_budget_ms))
    }

    /// The configuration with activation credentials applied.
    pub fn with_credentials(&self, user: String, password: String) -> Self {
        let mut config = self.clone();
        config.user = user;
        config.password = SecretString::new(password);
        config
    }
}

/// Rejects names PostgreSQL would fold, truncate or need quoting for in the
/// replication protocol.
pub fn validate_slot_name(slot: &str) -> Result<()> {
    anyhow::ensure!(
        !slot.is_empty()
            && slot.len() <= MAX_IDENTIFIER_BYTES
            && slot
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
        "replication slot must contain 1 to 63 lowercase letters, digits or underscores"
    );
    Ok(())
}

pub use crate::{quote_identifier, quote_literal};

#[cfg(test)]
mod tests {
    use super::*;

    /// An unwritten `sslMode` is `require`, or `prefer` for a loopback
    /// host; only a written value is written back.
    #[test]
    fn an_unwritten_ssl_mode_requires_tls_unless_the_host_is_loopback() {
        for (host, written, effective) in [
            ("db.example", None, TlsMode::Require),
            ("10.1.2.3", None, TlsMode::Require),
            ("localhost", None, TlsMode::Prefer),
            ("127.0.0.1", None, TlsMode::Prefer),
            ("::1", None, TlsMode::Prefer),
            ("db.example", Some("disable"), TlsMode::Disable),
            ("db.example", Some("prefer"), TlsMode::Prefer),
            ("localhost", Some("require"), TlsMode::Require),
            ("localhost", Some("disable"), TlsMode::Disable),
        ] {
            let mut config = serde_json::to_value(PostgresTransactionConfig::new(
                host, 5432, "app", "drasi", "changes",
            ))
            .unwrap();
            assert!(config.get("sslMode").is_none(), "{config}");
            if let Some(mode) = written {
                config["sslMode"] = serde_json::json!(mode);
            }
            let parsed: PostgresTransactionConfig = serde_json::from_value(config.clone()).unwrap();
            assert_eq!(parsed.ssl_mode(), effective, "{host} {written:?}");
            assert_eq!(serde_json::to_value(&parsed).unwrap(), config);
        }
    }

    #[test]
    fn client_tls_uses_the_shared_rules_within_the_protocol_limit() {
        let ca = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
        let tls = ClientTls::new(Some(ca), None, None);
        validate_client_tls(&tls, TlsMode::Prefer, 1024).unwrap();
        validate_client_tls(&tls, TlsMode::Disable, 1024).unwrap();
        let error = validate_client_tls(&tls, TlsMode::Require, 32).unwrap_err();
        assert!(error.to_string().contains("maxProtocolBytes"), "{error}");
        let unpaired = ClientTls::new(None, Some(ca), None);
        let error = validate_client_tls(&unpaired, TlsMode::Require, 1024).unwrap_err();
        assert!(
            format!("{error:#}").contains("tlsClientPrivateKeyPem"),
            "{error:#}"
        );
        let mut config: PostgresTransactionConfig = serde_json::from_value(serde_json::json!({
            "database": "app", "user": "drasi", "publication": "pub",
            "tlsClientCertificatePem": ca
        }))
        .unwrap();
        assert!(config.validate_static().is_err());
        config.tls_client_certificate_pem = None;
        config.validate_static().unwrap();
    }

    #[test]
    fn managed_identity_is_stable_distinct_and_fits_postgres_limits() {
        let orders = ComponentId::generate();
        let graph_a = SlotScope::new("instance", "graph-a");
        let first = SlotIdentity::derive(&graph_a, &orders);
        assert_eq!(first, SlotIdentity::derive(&graph_a, &orders));
        for other in [
            SlotScope::new("instance", "graph-b"),
            SlotScope::new("other-instance", "graph-a"),
        ] {
            let other = SlotIdentity::derive(&other, &orders);
            assert_ne!(first, other);
            assert!(!first.owns(&other.live));
        }
        assert_ne!(
            first,
            SlotIdentity::derive(&graph_a, &ComponentId::generate())
        );
        assert!(first.prefix.len() <= MAX_MANAGED_PREFIX_BYTES);
        assert!(first.live.len() <= MAX_IDENTIFIER_BYTES);
        validate_slot_name(&first.live).unwrap();
        assert!(first.owns(&first.live));
        assert!(first.owns(&format!("{}_{}", first.prefix, "0".repeat(32))));
        assert!(!first.owns(&format!("{}_extra", first.prefix)));
    }

    #[test]
    fn a_graphs_slots_share_its_prefix_and_map_back_to_their_source_prefix() {
        let scope = SlotScope::new("instance", "graph");
        let other = SlotScope::new("instance", "other");
        assert_ne!(scope.prefix(), other.prefix());
        assert!(scope.prefix().len() < MAX_MANAGED_PREFIX_BYTES);
        let source = SlotIdentity::derive(&scope, &ComponentId::generate());
        assert!(source.prefix.starts_with(&scope.prefix()));
        assert!(source.live.starts_with(&scope.prefix()));
        let snapshot = format!("{}_{}", source.prefix, "a".repeat(32));
        for slot in [&source.live, &snapshot] {
            assert_eq!(
                SlotIdentity::source_prefix(&scope, slot).as_deref(),
                Some(source.prefix.as_str())
            );
            assert_eq!(SlotIdentity::source_prefix(&other, slot), None);
        }
        for slot in [
            "ops_slot".to_owned(),
            format!("{}_extra", source.prefix),
            format!("{}_{}", source.prefix, "A".repeat(32)),
            format!("{}zz_{}", scope.prefix(), "a".repeat(32)),
        ] {
            assert_eq!(SlotIdentity::source_prefix(&scope, &slot), None, "{slot}");
        }
    }

    #[test]
    fn defaults_fill_every_operational_field() {
        let config: PostgresTransactionConfig = serde_json::from_value(serde_json::json!({
            "database": "app", "user": "drasi", "publication": "pub"
        }))
        .unwrap();
        assert_eq!(config.host, "localhost");
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(config.slot_ownership, SlotOwnership::Managed);
        assert_eq!(config.reconnect_budget_ms, DEFAULT_RECONNECT_BUDGET_MS);
        config.validate_static().unwrap();
        assert!(
            config.validate().is_err(),
            "an unresolved managed slot is rejected"
        );
        let mut resolved = config.clone();
        assert!(
            resolved.resolve("graph", &ComponentId::generate()).is_err(),
            "a managed slot needs its instance"
        );
        resolved.bind_instance("instance").unwrap();
        resolved.resolve("graph", &ComponentId::generate()).unwrap();
        resolved.validate_coordinated().unwrap();
        assert!(resolved.slot_name().starts_with("drasi_"));
        assert_eq!(
            serde_json::to_value(&resolved).unwrap(),
            serde_json::to_value(&config).unwrap(),
            "runtime slot selection is never serialized"
        );
    }

    #[test]
    fn slot_ownership_rules_are_explicit() {
        let base = PostgresTransactionConfig::new("h", 5432, "db", "u", "pub");
        let mut managed_with_name = base.clone();
        managed_with_name.slot_name = Some("mine".into());
        assert!(managed_with_name.validate_static().is_err());
        let mut external_without_name = base.clone();
        external_without_name.slot_ownership = SlotOwnership::External;
        assert!(external_without_name.validate_static().is_err());
        let external = base.clone().with_external_slot("ops_slot");
        external.validate().unwrap();
        assert_eq!(external.slot_name(), "ops_slot");
        assert!(!external.creates_slot());
        assert!(external.managed_prefix().is_err());
        assert!(base
            .clone()
            .with_external_slot("Bad-Name")
            .validate_static()
            .is_err());
    }

    /// A configuration without a password (the host supplies activation
    /// credentials) exposes none; a written password is written back.
    #[test]
    fn only_a_written_password_is_written_back() {
        let unwritten =
            serde_json::json!({"database": "app", "user": "drasi", "publication": "pub"});
        let parsed: PostgresTransactionConfig = serde_json::from_value(unwritten).unwrap();
        let exposed = serde_json::to_value(&parsed).unwrap();
        assert!(exposed.get("password").is_none(), "{exposed}");
        let mut written = parsed;
        written.password = SecretString::new("p");
        assert_eq!(serde_json::to_value(&written).unwrap()["password"], "p");
    }

    #[test]
    fn debug_redacts_the_password() {
        let mut config = PostgresTransactionConfig::new("h", 5432, "db", "u", "pub");
        config.password = SecretString::new("hunter2");
        assert!(!format!("{config:?}").contains("hunter2"));
    }

    #[test]
    fn quoting_doubles_embedded_quotes() {
        assert_eq!(quote_literal("o'brien"), "'o''brien'");
        assert_eq!(quote_identifier("a\"b"), "\"a\"\"b\"");
    }
}
