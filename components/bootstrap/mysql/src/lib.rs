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
pub mod config;
mod snapshot;
#[cfg(test)]
mod tests;
pub use snapshot::MySqlSnapshotFactory;

use anyhow::Result;
use async_trait::async_trait;
use config::BootstrapConfig;
use drasi_mysql_common::replication::coordination;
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

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const MYSQL_COORDINATED_BOOTSTRAP: &str = "drasi.mysql/coordinated-bootstrap";
pub const MYSQL_SNAPSHOT: &str = "drasi.mysql/snapshot";

/// Paired with `drasi.mysql/transactions` (`startFrom: snapshot`).
pub fn coordinated_factory() -> PairedBootstrapFactory {
    PairedBootstrapFactory::new(
        MYSQL_COORDINATED_BOOTSTRAP,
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
            Arc::new(MySqlSnapshotFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
