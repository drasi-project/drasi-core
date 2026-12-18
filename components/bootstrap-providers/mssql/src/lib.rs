// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQL Server bootstrap providers.
//!
//! - `drasi.bootstrap-provider/mssql-coordinated` ([`coordinated_factory`]) pairs
//!   with a `drasi.source/mssql-changes` source that owns a `barrierTable`, through
//!   its declared coordination protocol. The
//!   source's coordinator opens each provider from the source's own settings,
//!   tables, keys and barrier table, so the provider takes no configuration
//!   and its markers are the ones the source erases.
//! - `drasi.bootstrap-provider/mssql-snapshot` ([`MsSqlSnapshotFactory`]) is a read-only
//!   snapshot in the namespace of the
//!   source it is connected to, with the options a snapshot shares with the
//!   source plus `labels` and `stopTimeoutMs`.
//!
//! Every provider reads only the tables whose label a query declares. See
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
use anyhow::{ensure, Result};
use drasi_mssql_common::capture::{coordination, provider::SnapshotProvider};
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryEntry,
    BootstrapFactoryMetadata, BootstrapOutputDescription, BootstrapSession, ElementNamespace,
    HostSourceProgress, PairedBootstrapFactory, PluginBootstrapProvider, PluginDefinition,
    SubscriberScope,
};
use std::sync::Arc;

mod config;
mod snapshot;
#[cfg(test)]
mod tests;

pub use config::{definition, MsSqlBootstrapConfig, MAX_STOP_TIMEOUT_MS};
pub use snapshot::MsSqlSnapshot;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the provider paired with a `drasi.source/mssql-changes` source.
pub const MSSQL_COORDINATED_KIND: &str = "drasi.bootstrap-provider/mssql-coordinated";
/// Factory kind of the read-only snapshot.
pub const MSSQL_SNAPSHOT_KIND: &str = "drasi.bootstrap-provider/mssql-snapshot";
/// Creates [`MSSQL_SNAPSHOT_KIND`] providers.
pub struct MsSqlSnapshotFactory;

/// A read-only snapshot initializes neither the source nor the subscriber,
/// so its output is also an independent read.
fn snapshot_metadata() -> BootstrapFactoryMetadata {
    BootstrapFactoryMetadata {
        independent_state: true,
        ..BootstrapFactoryMetadata::new(MSSQL_SNAPSHOT_KIND, &definition())
    }
}

/// Returns the [`MSSQL_COORDINATED_KIND`] factory, paired with a
/// `drasi.source/mssql-changes` source that owns a `barrierTable`.
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(MSSQL_COORDINATED_KIND, coordination::protocol())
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
            BootstrapFactoryEntry::from(coordinated_factory()),
            Arc::new(MsSqlSnapshotFactory).into(),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

impl BootstrapFactory for MsSqlSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        snapshot_metadata()
    }
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        MsSqlBootstrapConfig::from_value(configuration)?;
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
        ensure!(
            progress.is_none(),
            "standalone SQL Server snapshots do not own CDC progress"
        );
        let config = MsSqlBootstrapConfig::from_value(&request.configuration)?;
        let served = session.served()?;
        let inner = SnapshotProvider::read_only(
            served.source.clone(),
            served.stream.clone(),
            config.settings,
            config.labels,
        )?
        .with_labels(session.labels.clone())
        .with_stop_timeout_ms(config.stop_timeout_ms);
        SubscriberScope::of_request(request, "SQL Server snapshot")?;
        Ok(PluginBootstrapProvider::Quiescent(Arc::new(
            MsSqlSnapshot::new(inner),
        )))
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
