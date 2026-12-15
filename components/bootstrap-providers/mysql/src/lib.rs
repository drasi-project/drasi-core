// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! MySQL bootstrap providers: query-owned initialization.
//!
//! - `drasi.bootstrap-provider/mysql-coordinated` ([`coordinated_factory`]) pairs with a
//!   `drasi.source/mysql-transactions` source configured with `startFrom: snapshot`
//!   through its declared coordination protocol. The source's coordinator
//!   opens its provider from the source's own identity, stream, server id,
//!   tables, keys and retention, so it takes no configuration.
//! - `drasi.bootstrap-provider/mysql-snapshot` ([`MySqlSnapshotFactory`]) is a standalone
//!   repeatable-read snapshot in the
//!   namespace of the source it is connected to; it takes the same flat
//!   settings as the source (see `config`) plus `labels`.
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
pub mod config;
mod snapshot;
#[cfg(test)]
mod tests;

use anyhow::Result;
use async_trait::async_trait;
use config::MySqlBootstrapConfig;
use drasi_mysql_common::capture::coordination;
use drasi_plugin_sdk::contracts::{
    BootstrapPreparation, BootstrapSnapshot, BootstrapState, BootstrapWatermark, ComponentId,
    GraphChangeCodec, SourceProgressView,
};
use drasi_plugin_sdk::{
    wire::CreateRequest, BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, DurableBootstrapProvider, ElementNamespace,
    HostSourceProgress, PairedBootstrapFactory, PluginBootstrapProvider, PluginDefinition,
};
use std::sync::Arc;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the provider paired with a `drasi.source/mysql-transactions`
/// source.
pub const MYSQL_COORDINATED_BOOTSTRAP: &str = "drasi.bootstrap-provider/mysql-coordinated";
/// Factory kind of the standalone snapshot.
pub const MYSQL_SNAPSHOT: &str = "drasi.bootstrap-provider/mysql-snapshot";

/// Returns the [`MYSQL_COORDINATED_BOOTSTRAP`] factory, paired with
/// `drasi.source/mysql-transactions` (`startFrom: snapshot`).
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(
        MYSQL_COORDINATED_BOOTSTRAP,
        coordination::protocol(coordination::PROTOCOL_MYSQL_COORDINATED_TRANSACTIONS),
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
            Arc::new(MySqlSnapshotFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

/// Creates [`MYSQL_SNAPSHOT`] providers.
pub struct MySqlSnapshotFactory;

impl BootstrapFactory for MySqlSnapshotFactory {
    fn metadata(&self) -> BootstrapFactoryMetadata {
        BootstrapFactoryMetadata::new(MYSQL_SNAPSHOT, &config::definition())
    }
    fn describe(&self, configuration: &serde_json::Value) -> Result<BootstrapOutputDescription> {
        self.metadata().configuration.validate(configuration)?;
        MySqlBootstrapConfig::from_value(configuration)?;
        Ok(BootstrapOutputDescription {
            completion: BootstrapCompletionKind::Durable,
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
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        anyhow::ensure!(
            progress.is_none(),
            "standalone MySQL snapshot has no recovery owner"
        );
        let config = MySqlBootstrapConfig::from_value(&request.configuration)?;
        let served = session.served()?;
        let settings = config.engine_config(&served.source)?;
        Ok(PluginBootstrapProvider::Durable(Arc::new(
            snapshot::Provider {
                scope: drasi_plugin_sdk::SubscriberScope::of_request(
                    request,
                    "MySQL standalone snapshot",
                )?,
                refresh_pending: std::sync::atomic::AtomicBool::new(false),
                inner: drasi_mysql_common::capture::standalone_snapshot::StandaloneSnapshot::new(
                    served.source.clone(),
                    served.stream.clone(),
                    settings,
                )?
                .for_labels(&config.labels)
                .for_request(session.labels.as_ref()),
            },
        )))
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
