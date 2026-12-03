// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQLite bootstrap providers.
//!
//! - `drasi.sqlite/snapshot` reads a database file read-only and emits
//!   every selected row with the source's element identities. It does not
//!   establish a replay boundary: order it before live writes. It serves the
//!   source whose bootstrap input it is connected to (that source's namespace
//!   and stream) and declares its element identities, which the graph
//!   compares with the source's when the edge binds.
//! - `drasi.sqlite/coordinated-bootstrap` pairs with a
//!   `drasi.sqlite/replay-transactions` source configured with
//!   `coordinatedSnapshot: true`; the source's coordinator takes the snapshot
//!   with the source's own settings before it admits live writes. It takes no
//!   configuration.
//!
//! Every provider reads only the tables whose label a query declares.
//! Configuration is flat camelCase, with the same field names (`path`,
//! `tables`, `tableKeys`) as the source factories.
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
        clippy::undocumented_unsafe_blocks
    )
)]
mod coordinated;
mod snapshot;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    config::Field, config::Schema, config::ValueType, wire::CreateRequest, BootstrapCompletionKind,
    BootstrapFactory, BootstrapFactoryMetadata, BootstrapOutputDescription, BootstrapSession,
    ElementNamespace, HostSourceProgress, PluginBootstrapProvider, PluginDefinition,
    SubscriberScope,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::PathBuf,
    sync::Arc,
};

pub use coordinated::{coordinated_factory, SQLITE_COORDINATED_BOOTSTRAP};
pub use drasi_plugin_sdk::QuiescentBootstrapProvider;
pub use drasi_sqlite_common::TableKey;
pub use snapshot::{SqliteBootstrapConfig, SqliteBootstrapProvider};

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const SQLITE_SNAPSHOT: &str = "drasi.sqlite/snapshot";

pub struct SqliteSnapshotFactory;

pub const DEFAULT_MAX_TABLES: usize = 1024;
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MAX_DURATION_MS: u64 = 300_000;
pub const DEFAULT_OUTPUT_CAPACITY: usize = 16;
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

/// The flat file-bootstrap configuration.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    path: PathBuf,
    #[serde(default)]
    tables: Vec<String>,
    #[serde(default)]
    table_keys: Vec<TableKey>,
    #[serde(default = "default_max_tables")]
    max_tables: NonZeroUsize,
    #[serde(default = "default_max_bytes")]
    max_bytes: NonZeroUsize,
    #[serde(default = "default_max_duration_ms")]
    max_duration_ms: NonZeroU64,
    #[serde(default = "default_output_capacity")]
    output_capacity: NonZeroUsize,
    #[serde(default = "default_shutdown_timeout_ms")]
    shutdown_timeout_ms: NonZeroU64,
}

impl Configuration {
    fn table_keys(&self) -> Vec<TableKey> {
        self.table_keys.clone()
    }

    fn settings(&self) -> SqliteBootstrapConfig {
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

/// The published file-bootstrap configuration.
pub fn file_definition() -> Schema {
    let integer = |name: &str, description: &str, default: u64| {
        Field::new(name, ValueType::Integer, false, description)
            .default(default)
            .minimum(1)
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

pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![
            Arc::new(SqliteSnapshotFactory),
            Arc::new(coordinated_factory()),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

impl BootstrapFactory for SqliteSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata {
            independent_state: true,
            ..BootstrapFactoryMetadata::new(SQLITE_SNAPSHOT, &file_definition())
        }
    }

    /// A quiescent, unpaired provider in its served source's namespace whose
    /// element identities (tables and keys) must equal that source's.
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        let config = parse(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: Some(drasi_sqlite_common::execution::element_identity(
                &config.tables,
                &config.table_keys(),
            )?),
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
            "file bootstrap does not bind persistent source progress"
        );
        let config = parse(&request.configuration)?;
        let settings = config.settings();
        let scope = SubscriberScope::of_request(request, "SQLite file bootstrap")?;
        let served = session.served()?;
        let mut provider =
            SqliteBootstrapProvider::new(served.source.clone(), served.stream.clone(), settings)?
                .with_labels(session.labels.clone());
        provider.subscriber_scope = Some(scope);
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(provider)))
    }
}

fn parse(configuration: &serde_json::Value) -> Result<Configuration> {
    SqliteSnapshotFactory
        .metadata()
        .configuration
        .validate(configuration)?;
    file_definition().details().validate(configuration)?;
    Ok(serde_json::from_value(configuration.clone())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::{ComponentId, StreamId};
    use drasi_plugin_sdk::{__host::ExportedPlugin, wire::Scope, ServedSource};
    use serde_json::json;

    const SOURCE_ID: &str = "052ef9a0-75ff-5510-bd5a-45b21f5f6ccd";

    fn session() -> Result<BootstrapSession> {
        Ok(BootstrapSession::new(
            Some(ServedSource {
                source: ComponentId::try_new(SOURCE_ID)?,
                stream: StreamId::try_new("source/out")?,
            }),
            None,
        ))
    }

    fn create(request: &CreateRequest) -> Result<PluginBootstrapProvider> {
        SqliteSnapshotFactory.create(request, &session()?, None)
    }

    fn request() -> Result<CreateRequest> {
        Ok(CreateRequest {
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
            id: ComponentId::try_new("c6de0d72-9721-581a-9dad-f91259a2ad07")?,
            implementation: SqliteSnapshotFactory.metadata().implementation,
            configuration_version: 1,
            scope: Some(Scope {
                instance_id: "instance".into(),
                graph_id: "graph".into(),
                generation: 1,
            }),
            configuration: json!({
                "path": "a-file-that-must-not-be-opened-at-construction.db",
                "maxTables": 16,
                "maxBytes": 65536,
                "maxDurationMs": 1000,
                "outputCapacity": 1,
                "shutdownTimeoutMs": 1000
            }),
        })
    }

    #[test]
    fn factory_is_configuration_only_and_query_scoped() -> Result<()> {
        ExportedPlugin::new(plugin()?)?;
        let request = request()?;
        let provider = create(&request)?;
        provider.validate_subscriber_scope("instance", "graph", &request.id)?;
        assert!(provider
            .validate_subscriber_scope("another", "graph", &request.id)
            .is_err());
        assert!(provider
            .validate_subscriber_scope("instance", "another", &request.id)
            .is_err());
        assert!(provider
            .validate_subscriber_scope(
                "instance",
                "graph",
                &ComponentId::try_new("71abd8b9-3bf1-55bb-9d8d-189a533e0ce0")?
            )
            .is_err());
        assert!(!SqliteSnapshotFactory.metadata().source_progress);
        Ok(())
    }

    #[test]
    fn minimal_configuration_uses_published_defaults() -> Result<()> {
        let mut request = request()?;
        request.configuration = json!({
            "path": "a-file-that-must-not-be-opened-at-construction.db",
        });
        create(&request)?;
        let details = file_definition().details();
        details.validate_schema(&SqliteSnapshotFactory.metadata().configuration)?;
        let parsed: Configuration = serde_json::from_value(request.configuration)?;
        assert_eq!(
            details.fields["maxTables"].default,
            Some(json!(parsed.max_tables.get()))
        );
        assert_eq!(
            details.fields["maxBytes"].default,
            Some(json!(parsed.max_bytes.get()))
        );
        assert_eq!(
            details.fields["maxDurationMs"].default,
            Some(json!(parsed.max_duration_ms.get()))
        );
        assert_eq!(
            details.fields["outputCapacity"].default,
            Some(json!(parsed.output_capacity.get()))
        );
        assert_eq!(
            details.fields["shutdownTimeoutMs"].default,
            Some(json!(parsed.shutdown_timeout_ms.get()))
        );
        Ok(())
    }

    #[test]
    fn factory_rejects_unknown_options_invalid_bounds_and_absent_scope() -> Result<()> {
        for field in [
            "unknown", "scope", "source", "stream", "bounds", "nested", "snake",
        ] {
            let mut request = request()?;
            match field {
                "unknown" => request.configuration["extra"] = json!(true),
                "scope" => request.scope = None,
                // The served source and stream come from the graph relation.
                "source" => request.configuration["source"] = json!(SOURCE_ID),
                "stream" => request.configuration["stream"] = json!("source/out"),
                "bounds" => request.configuration["outputCapacity"] = json!(0),
                "nested" => request.configuration["settings"] = json!({}),
                "snake" => request.configuration["max_tables"] = json!(4),
                _ => unreachable!(),
            }
            assert!(create(&request).is_err(), "{field}");
        }
        Ok(())
    }

    #[test]
    fn file_snapshot_declares_identities_from_its_tables_and_keys() -> Result<()> {
        let mut configuration = request()?.configuration;
        configuration["tables"] = json!(["sensors"]);
        configuration["tableKeys"] = json!([{"table": "sensors", "keyColumns": ["serial"]}]);
        let description = SqliteSnapshotFactory.describe(&configuration)?;
        assert_eq!(description.namespace, ElementNamespace::ServedSource);
        assert_eq!(description.completion, BootstrapCompletionKind::Quiescent);
        let keyed = description.identity.expect("declared identity");
        // A source with the same selection declares an equal identity; one
        // that identifies sensors by rowid does not.
        let source = drasi_sqlite_common::execution::element_identity(
            &["sensors".into()],
            &[TableKey {
                table: "sensors".into(),
                key_columns: vec!["serial".into()],
            }],
        )?;
        assert_eq!(keyed, source);
        let rowid = drasi_sqlite_common::execution::element_identity(&["sensors".into()], &[])?;
        assert_ne!(keyed, rowid);
        Ok(())
    }

    #[test]
    fn served_source_is_required_from_the_relation() -> Result<()> {
        let request = request()?;
        assert!(SqliteSnapshotFactory
            .create(&request, &BootstrapSession::default(), None)
            .is_err());
        Ok(())
    }

    #[test]
    fn coordinated_factory_takes_no_configuration_and_requires_its_protocol() -> Result<()> {
        let factory = coordinated_factory();
        let metadata = factory.metadata();
        assert_eq!(
            metadata.pairing,
            Some(drasi_sqlite_common::execution::coordination_protocol())
        );
        assert!(metadata.source_progress);
        assert!(metadata.configuration.fields.is_empty());
        let description = factory.describe(&json!({}))?;
        metadata.validate_description(&description)?;
        assert!(factory
            .describe(&json!({"source": SOURCE_ID, "stream": "source/out"}))
            .is_err());
        Ok(())
    }
}
