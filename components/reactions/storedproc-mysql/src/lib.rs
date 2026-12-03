// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi.mysql/storedproc`: MySQL stored-procedure delivery.
//!
//! An external consumer of the host `DeliveryRunner`. Each operation of an
//! input runs one rendered `CALL` with positional `?` parameters inside its
//! own MySQL transaction, which also advances this component's row in a
//! destination cursor table. The effect and its receipt commit together, so
//! a retried or replayed operation is not applied twice unless the procedure
//! ends the transaction itself. See `DESIGN.md` and `CONFIGURATION.md`.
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
mod backend;
pub mod config;
pub mod management;
#[cfg(test)]
mod tests;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;
use drasi_storedproc_common::{StoredProcFactory, StoredProcReaction};
use std::sync::Arc;

pub use backend::{endpoint, MySql};
pub use config::MySqlStoredProcConfig;
pub use drasi_reaction_common::{RouteTemplates, TemplateSpec};
pub use drasi_storedproc_common::{owner, RenderError};

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const MYSQL_STOREDPROC: &str = "drasi.mysql/storedproc";

/// Factory for `drasi.mysql/storedproc`.
pub type MySqlStoredProcFactory = StoredProcFactory<MySql>;
/// The factory value, used like a unit struct.
#[allow(non_upper_case_globals)]
pub const MySqlStoredProcFactory: MySqlStoredProcFactory = StoredProcFactory::new();
/// The MySQL stored-procedure consumer (`DeliveryReactionMode::External`).
pub type MySqlStoredProcReaction = StoredProcReaction<MySql>;

pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(MySqlStoredProcFactory)],
        vec![GraphChangeCodec::schema()],
    )
}
#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
