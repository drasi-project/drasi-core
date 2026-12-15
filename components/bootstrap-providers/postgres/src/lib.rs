// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! PostgreSQL bootstrap providers.
//!
//! - `drasi.bootstrap-provider/postgres-snapshot` ([`PostgresSnapshotFactory`]) is a
//!   standalone, read-only snapshot. It serves
//!   the source whose bootstrap input it is connected to (that source's
//!   namespace and stream, from the graph relation) and declares a quiescent
//!   completion.
//! - The coordinated providers (`drasi.bootstrap-provider/postgres-coordinated`,
//!   [`coordinated_factory`], for whole commits;
//!   `drasi.bootstrap-provider/postgres-coordinated-changes`, [`coordinated_changes_factory`],
//!   for row changes) pair with the PostgreSQL source through its declared
//!   coordination protocol. The source's
//!   coordinator creates their providers from the source's own identity,
//!   stream and settings (see `drasi_source_postgres::bootstrap`),
//!   so they take no configuration and can only create slots under that
//!   source's managed prefix.
//!
//! Every provider reads only the tables whose label the query declares. See
//! `README.md` in this crate.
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
mod config;
mod snapshot;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ElementNamespace, HostSourceProgress,
    PairedBootstrapFactory, PluginBootstrapProvider, PluginDefinition, SubscriberScope,
};
use drasi_postgres_common::capture::coordination;
use std::sync::Arc;

pub use config::{definition, PostgresBootstrapConfig};
pub use snapshot::PostgresSnapshot;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the provider paired with a whole-commit source.
pub const POSTGRES_COORDINATED_BOOTSTRAP: &str = "drasi.bootstrap-provider/postgres-coordinated";
/// Factory kind of the standalone read-only snapshot.
pub const POSTGRES_SNAPSHOT: &str = "drasi.bootstrap-provider/postgres-snapshot";
/// Factory kind of the provider paired with a row-change source.
pub const POSTGRES_COORDINATED_CHANGES_BOOTSTRAP: &str =
    "drasi.bootstrap-provider/postgres-coordinated-changes";

/// Creates [`POSTGRES_SNAPSHOT`] providers.
pub struct PostgresSnapshotFactory;

fn paired(name: &str, protocol: &str) -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(name, coordination::protocol(protocol))
}

/// Returns the [`POSTGRES_COORDINATED_BOOTSTRAP`] factory, paired with
/// `drasi.source/postgres-transactions` configured with `coordinatedSnapshot: true`.
pub fn coordinated_factory() -> PairedBootstrapFactory {
    paired(
        POSTGRES_COORDINATED_BOOTSTRAP,
        coordination::PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS,
    )
}

/// Returns the [`POSTGRES_COORDINATED_CHANGES_BOOTSTRAP`] factory, paired with
/// `drasi.source/postgres-changes` configured with `coordinatedSnapshot: true`.
pub fn coordinated_changes_factory() -> PairedBootstrapFactory {
    paired(
        POSTGRES_COORDINATED_CHANGES_BOOTSTRAP,
        coordination::PROTOCOL_POSTGRES_COORDINATED_CHANGES,
    )
}

/// Returns the plugin definition with every provider factory of this crate,
/// linked statically or exported by the dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![
            Arc::new(coordinated_factory()),
            Arc::new(PostgresSnapshotFactory),
            Arc::new(coordinated_changes_factory()),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

impl BootstrapFactory for PostgresSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata {
            independent_state: true,
            ..BootstrapFactoryMetadata::new(POSTGRES_SNAPSHOT, &config::definition())
        }
    }

    /// Describes a quiescent, unpaired provider in the served source's namespace.
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        PostgresBootstrapConfig::from_value(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: None,
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        session: &BootstrapSession,
        progress: Option<HostSourceProgress>,
    ) -> Result<PluginBootstrapProvider> {
        anyhow::ensure!(
            progress.is_none(),
            "standalone PostgreSQL snapshots do not own source progress"
        );
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        let config = PostgresBootstrapConfig::from_value(&request.configuration)?;
        let scope = SubscriberScope::of_request(request, "PostgreSQL snapshot")?;
        let served = session.served()?;
        let mut provider =
            PostgresSnapshot::new(served.source.clone(), served.stream.clone(), config)?
                .with_labels(session.labels.clone());
        provider.subscriber_scope = Some(scope);
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(provider)))
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::{ComponentId, StreamId};
    use drasi_plugin_sdk::{__host::ExportedPlugin, wire::Scope, ServedSource};

    const SOURCE_ID: &str = "ca61606a-85bf-514b-83b4-bdf81b539289";

    #[test]
    fn coordinated_factories_are_paired_and_take_no_settings() -> Result<()> {
        ExportedPlugin::new(plugin()?)?;
        for (factory, protocol) in [
            (
                coordinated_factory(),
                coordination::PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS,
            ),
            (
                coordinated_changes_factory(),
                coordination::PROTOCOL_POSTGRES_COORDINATED_CHANGES,
            ),
        ] {
            let metadata = factory.metadata();
            assert!(metadata.source_progress);
            assert_eq!(metadata.pairing, Some(coordination::protocol(protocol)));
            assert!(
                metadata.configuration.fields.is_empty(),
                "the source owns the settings, slot prefix and table selection"
            );
            metadata.validate_description(&factory.describe(&serde_json::json!({}))?)?;
            assert!(factory
                .describe(&serde_json::json!({"source": SOURCE_ID, "stream": "items/out"}))
                .is_err());
        }
        let standalone = PostgresSnapshotFactory.metadata().configuration;
        let secrets: Vec<_> = standalone
            .fields
            .iter()
            .filter(|(_, field)| field.secret)
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            secrets,
            ["password", "tlsClientPrivateKeyPem"],
            "only the password and the client key are secret"
        );
        Ok(())
    }

    fn request() -> Result<CreateRequest> {
        Ok(CreateRequest {
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
            id: ComponentId::try_new("5244cc6b-39d7-5693-be0e-6cbc7e8504ad")?,
            implementation: PostgresSnapshotFactory.metadata().implementation,
            configuration_version: 1,
            scope: Some(Scope {
                instance_id: "instance".into(),
                graph_id: "graph".into(),
                generation: 1,
            }),
            configuration: serde_json::json!({
                "host": "must-not-connect-at-construction", "database": "db", "user": "reader",
                "tables": ["items"], "maxTables": 8, "maxProtocolBytes": 65536,
                "ioTimeoutMs": 1000, "maxDurationMs": 10000
            }),
        })
    }

    #[test]
    fn standalone_factory_needs_no_replication_or_progress_and_is_configuration_only() -> Result<()>
    {
        let request = request()?;
        let session = BootstrapSession::new(
            Some(ServedSource {
                source: ComponentId::try_new(SOURCE_ID)?,
                stream: StreamId::try_new("seed/out")?,
            }),
            None,
        );
        let provider = PostgresSnapshotFactory.create(&request, &session, None)?;
        assert_eq!(provider.completion(), BootstrapCompletionKind::Quiescent);
        provider.validate_subscriber_scope("instance", "graph", &request.id)?;
        assert!(provider.recovery_reader().is_none());
        assert!(provider
            .validate_subscriber_scope("other", "graph", &request.id)
            .is_err());
        assert!(
            PostgresSnapshotFactory
                .create(&request, &BootstrapSession::default(), None)
                .is_err(),
            "the served source comes from the graph relation"
        );
        let mut retired = request.configuration.clone();
        retired["source"] = serde_json::json!(SOURCE_ID);
        assert!(PostgresSnapshotFactory.describe(&retired).is_err());
        Ok(())
    }

    /// The snapshot connects with `sslMode` `require` to a remote host
    /// unless another mode is written, and with `prefer` to a loopback one.
    #[test]
    fn an_unwritten_ssl_mode_requires_tls_unless_the_host_is_loopback() -> Result<()> {
        use drasi_postgres_common::config::TlsMode;
        for (host, written, effective) in [
            ("db.example", None, TlsMode::Require),
            ("localhost", None, TlsMode::Prefer),
            ("127.0.0.1", None, TlsMode::Prefer),
            ("db.example", Some("disable"), TlsMode::Disable),
            ("localhost", Some("require"), TlsMode::Require),
        ] {
            let mut value = serde_json::json!({"host": host, "database": "db", "user": "reader", "tables": ["items"]});
            if let Some(mode) = written {
                value["sslMode"] = serde_json::json!(mode);
            }
            let config = PostgresBootstrapConfig::from_value(&value)?;
            assert_eq!(config.ssl_mode(), effective, "{host} {written:?}");
            assert_eq!(config.options().ssl_mode, effective, "{host} {written:?}");
        }
        Ok(())
    }

    #[test]
    fn standalone_configuration_is_flat_camel_case_with_published_defaults() -> Result<()> {
        let definition = definition();
        let schema = definition.published();
        drasi_plugin_sdk::config::ensure_camel_case(&schema)?;
        let minimal = serde_json::json!({"database": "db", "user": "reader", "tables": ["items"]});
        let parsed = serde_json::to_value(PostgresBootstrapConfig::from_value(&minimal)?)?;
        for (name, field) in definition.details().fields {
            if let Some(default) = field.default {
                assert_eq!(parsed.get(&name), Some(&default), "{name}");
            }
        }
        let shared = drasi_plugin_sdk::config::Schema::new(
            drasi_postgres_common::capture::definition::options(),
        )
        .published();
        for name in [
            "host",
            "port",
            "sslMode",
            "tlsCaPem",
            "tlsClientCertificatePem",
            "tlsClientPrivateKeyPem",
            "tableKeys",
            "password",
        ] {
            assert_eq!(
                schema.fields[name].secret, shared.fields[name].secret,
                "{name} is published as the source publishes it"
            );
        }
        for (key, value) in [
            ("settings", serde_json::json!({})),
            ("max_tables", serde_json::json!(4)),
            ("ssl_mode", serde_json::json!("disable")),
            (
                "tableKeys",
                serde_json::json!([{"table": "items", "key_columns": ["id"]}]),
            ),
        ] {
            let mut config = minimal.clone();
            config[key] = value;
            assert!(
                PostgresSnapshotFactory.describe(&config).is_err(),
                "{key} is refused"
            );
        }
        Ok(())
    }

    #[test]
    fn the_table_selection_is_state_and_bounds_are_runtime() {
        use drasi_plugin_sdk::contracts::FingerprintChange::{Runtime, State};
        drasi_plugin_sdk::testing::assert_bootstrap_changes(
            &PostgresSnapshotFactory,
            &serde_json::json!({"database": "db", "user": "reader", "tables": ["items"]}),
            &[
                ("/tables", serde_json::json!(["items", "orders"]), State),
                ("/maxTables", serde_json::json!(5), Runtime),
                ("/ioTimeoutMs", serde_json::json!(5), Runtime),
                ("/maxDurationMs", serde_json::json!(5), Runtime),
            ],
        );
    }
}
