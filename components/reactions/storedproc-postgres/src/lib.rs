// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! PostgreSQL stored-procedure reaction (`drasi.reaction/postgres-storedproc`).
//!
//! An external delivery reaction: the host `DeliveryRunner` hands it each
//! operation, whose procedure call commits in one PostgreSQL transaction
//! together with this reaction's destination cursor row, so a retried
//! operation whose earlier attempt committed is recognised and not repeated.
//! TLS is verified (`sslMode: require`) unless `sslMode: disable` is chosen;
//! `prefer` is refused. Factory:
//! [`PostgresStoredProcReactionFactory`](type@PostgresStoredProcReactionFactory). See
//! `DESIGN.md` and `CONFIGURATION.md` in this crate.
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

pub use backend::Postgres;
pub use config::{CommandRoute, CommandSpec, PostgresStoredProcReactionConfig, TlsMode};
pub use connection::{ConnectError, APPLICATION_NAME};
pub use drasi_postgres_common::storedproc::session::{
    create_table_sql, disposition_of_code, qualified, Disposition, ProgressTable,
    ProgressTableError, DEFAULT_MAX_STREAMS, DEFAULT_PROGRESS_TABLE, PROGRESS_FORMAT_VERSION,
};
pub use drasi_storedproc_common::{owner, RenderError};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The reaction's factory kind.
pub const POSTGRES_STOREDPROC_KIND: &str = "drasi.reaction/postgres-storedproc";

/// The factory type of [`POSTGRES_STOREDPROC_KIND`].
pub type PostgresStoredProcReactionFactory = StoredProcReactionFactory<Postgres>;
/// The factory value, used like a unit struct.
#[allow(non_upper_case_globals)]
pub const PostgresStoredProcReactionFactory: PostgresStoredProcReactionFactory =
    StoredProcReactionFactory::new();
/// The PostgreSQL stored-procedure reaction (`DeliveryReactionMode::External`).
pub type PostgresStoredProcReaction = StoredProcReaction<Postgres>;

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
        vec![Arc::new(PostgresStoredProcReactionFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
