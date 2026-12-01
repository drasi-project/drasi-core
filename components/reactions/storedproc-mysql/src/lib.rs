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

mod backend;
pub mod config;
pub mod management;
#[cfg(test)]
mod tests;

use anyhow::Result;
use drasi_contracts::GraphChangeCodec;
use drasi_plugin_sdk::PluginDefinition;
use drasi_storedproc_common::{StoredProcFactory, StoredProcSink};
use std::sync::Arc;

pub use backend::{endpoint, MySql};
pub use config::MySqlStoredProcConfig;
pub use drasi_reaction_common::{QueryConfig, TemplateSpec};
pub use drasi_storedproc_common::{owner, RenderError};

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const MYSQL_STOREDPROC: &str = "drasi.mysql/storedproc";

/// Factory for `drasi.mysql/storedproc`.
pub type MySqlStoredProcFactory = StoredProcFactory<MySql>;
/// The factory value, used like a unit struct.
#[allow(non_upper_case_globals)]
pub const MySqlStoredProcFactory: MySqlStoredProcFactory = StoredProcFactory::new();
/// The MySQL stored-procedure consumer (`ConsumerMode::External`).
pub type MySqlStoredProcSink = StoredProcSink<MySql>;

pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(MySqlStoredProcFactory)],
        vec![GraphChangeCodec::schema()],
    )
}
#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_computation_plugin!(plugin());

#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod lifecycle_ctx {
    use drasi_plugin_sdk::lifecycle::{
        CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
        StartContext, StateIntent, StopContext, StopMode,
    };

    pub(crate) fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }
    pub(crate) fn initialize() -> InitializeContext {
        InitializeContext::new(scope())
    }
    pub(crate) fn start() -> StartContext {
        StartContext::new(scope(), None)
    }
    pub(crate) fn start_with(credentials: drasi_plugin_sdk::Credentials) -> StartContext {
        StartContext::new(scope(), Some(credentials))
    }
    pub(crate) fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }
    pub(crate) fn erase() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
            .expect("valid dispose context")
    }
}
