// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQL Server stored-procedure reaction (`drasi.reaction/mssql-storedproc`).
//!
//! An external delivery reaction: the host `DeliveryRunner` hands it each
//! operation, which runs in
//! its own SQL Server transaction that executes the rendered procedure call
//! and advances this reaction's destination cursor row, so an operation commits
//! exactly once when the procedure does not commit on its own. Templates are
//! parameter-only: every value is bound as `@P1…@Pn`.
//!
//! TDS encryption is `required` by default. Factory:
//! [`MsSqlStoredProcReactionFactory`](type@MsSqlStoredProcReactionFactory). See `DESIGN.md`
//! and `CONFIGURATION.md` in this crate. The reaction has not yet been
//! qualified against a live SQL Server.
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
mod connection;
pub mod management;

use anyhow::Result;
use drasi_plugin_sdk::contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;
use drasi_storedproc_common::{StoredProcReaction, StoredProcReactionFactory};
use std::sync::Arc;

pub use backend::MsSql;
pub use config::{Encryption, MsSqlStoredProcReactionConfig, ProgressTable};
pub use drasi_mssql_common::client::Authentication;
pub use drasi_mssql_common::storedproc::session::create_table_sql;
pub use drasi_reaction_common::{OperationType, RouteTemplates, TemplateSpec};
pub use drasi_storedproc_common::{owner, RenderError};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction's factory kind.
pub const MSSQL_STOREDPROC_KIND: &str = "drasi.reaction/mssql-storedproc";

/// The factory type of [`MSSQL_STOREDPROC_KIND`].
pub type MsSqlStoredProcReactionFactory = StoredProcReactionFactory<MsSql>;
/// The factory value, used like a unit struct.
#[allow(non_upper_case_globals)]
pub const MsSqlStoredProcReactionFactory: MsSqlStoredProcReactionFactory =
    StoredProcReactionFactory::new();
/// The SQL Server stored-procedure reaction
/// (`DeliveryReactionMode::External`).
pub type MsSqlStoredProcReaction = StoredProcReaction<MsSql>;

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
        vec![Arc::new(MsSqlStoredProcReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
