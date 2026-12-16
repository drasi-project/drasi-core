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
#[cfg(test)]
mod tests;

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
