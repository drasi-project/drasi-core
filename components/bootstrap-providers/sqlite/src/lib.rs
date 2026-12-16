// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQLite bootstrap providers.
//!
//! - `drasi.bootstrap-provider/sqlite-snapshot` ([`SqliteSnapshotFactory`]) reads a database
//!   file read-only and emits
//!   every selected row with the source's element identities. It does not
//!   establish a replay boundary: order it before live writes. It serves the
//!   source whose bootstrap input it is connected to (that source's namespace
//!   and stream) and declares its element identities, which the graph
//!   compares with the source's when the edge binds.
//! - `drasi.bootstrap-provider/sqlite-coordinated` ([`coordinated_factory`]) pairs
//!   with a
//!   `drasi.source/sqlite-replay-transactions` source configured with
//!   `coordinatedSnapshot: true`; the source's coordinator takes the snapshot
//!   with the source's own settings before it admits live writes. It takes no
//!   configuration.
//!
//! Every provider reads only the tables whose label a query declares.
//! Configuration is flat camelCase, with the same field names (`path`,
//! `tables`, `tableKeys`) as the source factories. See `README.md` in this
//! crate.
//!
//! [`SqliteSnapshot`] can also be built directly; it then serves any
//! subscriber.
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
mod coordinated;
mod snapshot;
#[cfg(test)]
mod tests;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, ElementNamespace, HostSourceProgress,
    PluginBootstrapProvider, PluginDefinition, SubscriberScope,
};
use std::sync::Arc;

pub use config::{definition, SqliteBootstrapConfig};
pub use coordinated::{coordinated_factory, SQLITE_COORDINATED_BOOTSTRAP};
pub use snapshot::SqliteSnapshot;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the read-only file snapshot.
pub const SQLITE_SNAPSHOT: &str = "drasi.bootstrap-provider/sqlite-snapshot";

/// Creates [`SQLITE_SNAPSHOT`] providers.
pub struct SqliteSnapshotFactory;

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
            ..BootstrapFactoryMetadata::new(SQLITE_SNAPSHOT, &definition())
        }
    }

    /// Describes a quiescent, unpaired provider in its served source's namespace whose
    /// element identities (tables and keys) must equal that source's.
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        let config = parse(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Quiescent,
            pairing: None,
            namespace: ElementNamespace::ServedSource,
            identity: Some(drasi_sqlite_common::capture::element_identity(
                &config.tables,
                &config.table_keys,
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
        let scope = SubscriberScope::of_request(request, "SQLite file bootstrap")?;
        let served = session.served()?;
        let mut provider =
            SqliteSnapshot::new(served.source.clone(), served.stream.clone(), config)?
                .with_labels(session.labels.clone());
        provider.subscriber_scope = Some(scope);
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(provider)))
    }
}

/// Parses a configuration for `describe` and `create` alike: the published
/// schema, its bounds, then the typed configuration and its rules.
fn parse(configuration: &serde_json::Value) -> Result<SqliteBootstrapConfig> {
    SqliteSnapshotFactory
        .metadata()
        .configuration
        .validate(configuration)?;
    definition().details().validate(configuration)?;
    SqliteBootstrapConfig::from_value(configuration)
}
