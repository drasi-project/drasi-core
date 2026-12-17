// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! MySQL stored-procedure reaction (`drasi.reaction/mysql-storedproc`, factory
//! [`MySqlStoredProcReactionFactory`](type@MySqlStoredProcReactionFactory)).
//!
//! An external delivery reaction: the host `DeliveryRunner` hands it each
//! operation. Each operation of an
//! input runs one rendered `CALL` with positional `?` parameters inside its
//! own MySQL transaction, which also advances this component's row in a
//! destination cursor table. The effect and its receipt commit together, so
//! a retried or replayed operation is not applied twice unless the procedure
//! ends the transaction itself. TLS is verified (`sslMode: require`) unless
//! `sslMode: disable` is chosen; `prefer` is refused. See `DESIGN.md` and
//! `CONFIGURATION.md` in this crate.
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
mod backend;
pub mod config;
pub mod management;
#[cfg(test)]
mod tests;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;
use drasi_storedproc_common::{StoredProcReaction, StoredProcReactionFactory};
use std::sync::Arc;

pub use backend::{endpoint, MySql};
pub use config::MySqlStoredProcReactionConfig;
pub use drasi_reaction_common::{RouteTemplates, TemplateSpec};
pub use drasi_storedproc_common::{owner, RenderError};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction's factory kind.
pub const MYSQL_STOREDPROC_KIND: &str = "drasi.reaction/mysql-storedproc";

/// The factory type of [`MYSQL_STOREDPROC_KIND`].
pub type MySqlStoredProcReactionFactory = StoredProcReactionFactory<MySql>;
/// The factory value, used like a unit struct.
#[allow(non_upper_case_globals)]
pub const MySqlStoredProcReactionFactory: MySqlStoredProcReactionFactory =
    StoredProcReactionFactory::new();
/// The MySQL stored-procedure reaction (`DeliveryReactionMode::External`).
pub type MySqlStoredProcReaction = StoredProcReaction<MySql>;

/// Returns the plugin definition, linked statically or exported by the
/// dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(MySqlStoredProcReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}
#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
