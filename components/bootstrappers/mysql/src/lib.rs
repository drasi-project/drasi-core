// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Query-owned MySQL initialization.
//!
//! - `drasi.mysql/coordinated-bootstrap` pairs with a
//!   `drasi.mysql/transactions` source configured with `startFrom: snapshot`
//!   through its declared coordination protocol. The source's coordinator
//!   opens its provider from the source's own identity, stream, server id,
//!   tables, keys and retention, so it takes no configuration.
//! - `drasi.mysql/snapshot` is a standalone repeatable-read snapshot in the
//!   namespace of the source it is connected to; it takes the same flat
//!   settings as the source (see `config`) plus `labels`.
//!
//! Every provider reads only the tables whose label a query declares.
#![warn(unreachable_pub)]

pub mod config;
mod standalone;
#[cfg(test)]
mod tests;
pub use standalone::MySqlStandaloneBootstrapFactory;

use anyhow::Result;
use async_trait::async_trait;
use config::BootstrapConfig;
use drasi_contracts::{
    BootstrapPreparation, BootstrapState, BootstrapWatermark, ComponentId,
    ComputationBootstrapSnapshot, GraphChangeCodec, ImplementationIdentity, SourceProgressView,
};
use drasi_mysql_common::replication::coordination;
use drasi_plugin_sdk::{
    BootstrapCompletionKind, BootstrapFactory, BootstrapFactoryMetadata,
    BootstrapOutputDescription, BootstrapSession, CreateRequest, DurableBootstrapProvider,
    ElementNamespace, HostSourceProgress, PairedBootstrapFactory, PluginBootstrapProvider,
    PluginDefinition,
};
use std::sync::Arc;

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const MYSQL_BOOTSTRAP: &str = "drasi.mysql/coordinated-bootstrap";
pub const MYSQL_STANDALONE_BOOTSTRAP: &str = "drasi.mysql/snapshot";

/// Paired with `drasi.mysql/transactions` (`startFrom: snapshot`).
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(
        ImplementationIdentity::try_new(MYSQL_BOOTSTRAP, "1").expect("constant implementation"),
        coordination::protocol(coordination::TRANSACTIONS),
    )
}

pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new_with_bootstrap(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        Vec::new(),
        vec![
            Arc::new(coordinated_factory()),
            Arc::new(MySqlStandaloneBootstrapFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_computation_plugin!(plugin());
