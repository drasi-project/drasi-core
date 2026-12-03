// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQLite source.
//!
//! The source owns its database connection: writes arrive through its REST
//! API (or, for a Rust host that links this crate, through
//! [`SqliteSource::handle`]), run under an authorizer, and are captured by
//! SQLite's pre-update hook in the same transaction. Three factories select
//! the output and recovery model:
//!
//! - `drasi.sqlite/changes`: one graph-change envelope per commit; volatile.
//! - `drasi.sqlite/transactions`: complete source transactions; volatile.
//! - `drasi.sqlite/replay-transactions`: complete transactions in a
//!   source-owned journal in the database file, replayed from the query's
//!   persistent cursor; optionally initialized by a coordinated snapshot.
//!
//! The source pauses at transaction boundaries, stops with Drain or Abort
//! within the host's deadline, supports managed updates, and drops its
//! journal tables on erasing removal. One private factory type serves the
//! three kinds; a journal source's paired providers live in
//! `drasi-bootstrap-sqlite`. See `DESIGN.md` and `CONFIGURATION.md` in this
//! crate.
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
mod component;
pub mod config;
mod coordinator;
mod management;
mod rest;

use anyhow::{Context, Result};
use config::{Mode, SourceConfig};
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, Capabilities, Component,
    ControlSender, CreatedComponent, Factory, FactoryMetadata, HostServices, PluginDefinition,
    PluginSourceBootstrapCoordinator, ServiceBindings, SourceBootstrapCoordination,
    SourceBootstrapProgress, UpdatePlanner,
};
use std::sync::Arc;

pub use component::SqliteSource;
pub use drasi_sqlite_common::{
    capture::{
        SqliteConfig, SqliteHandle, SqliteOutput, SqlitePaused, SqliteReplayConfig, SqliteRow,
        SqliteStopping, SqliteTransactionHandle,
    },
    RestApiConfig, SqliteParam, TableKey,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the volatile graph-change source.
pub const SQLITE_CHANGES: &str = "drasi.sqlite/changes";
/// Factory kind of the volatile source-transaction source.
pub const SQLITE_TRANSACTIONS: &str = "drasi.sqlite/transactions";
/// Factory kind of the journal (replay) source.
pub const SQLITE_REPLAY_TRANSACTIONS: &str = "drasi.sqlite/replay-transactions";

const MODES: [Mode; 3] = [Mode::Changes, Mode::Transactions, Mode::Replay];

struct SqliteSourceFactory(Mode);

/// Returns the plugin definition with the three factories, linked statically
/// or exported by the dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        MODES
            .into_iter()
            .map(|mode| Arc::new(SqliteSourceFactory(mode)) as Arc<dyn Factory>)
            .collect(),
        vec![GraphChangeCodec::schema()],
    )
}

fn implementation(mode: Mode) -> &'static str {
    match mode {
        Mode::Changes => SQLITE_CHANGES,
        Mode::Transactions => SQLITE_TRANSACTIONS,
        Mode::Replay => SQLITE_REPLAY_TRANSACTIONS,
    }
}

/// Returns the factory metadata. The constants it uses are proven valid by
/// `factory_metadata_constructs_without_database_io`.
fn metadata(mode: Mode) -> FactoryMetadata {
    FactoryMetadata::source(implementation(mode), &config::definition(mode))
        .with_ports(SqliteSource::ports(mode.output()))
        .with_capabilities(Capabilities {
            management: true,
            update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Restart],
            // Journal factories drop their journal tables; volatile factories
            // own nothing and implement erase as a documented no-op.
            erases_owned_state: true,
            // Outputs carry source replay progress, not a producer identity of their
            // own (Host admission, when bound, publishes under its durable identity).
            services: HostServices {
                source_progress: mode.journal(),
                bootstrap_coordination: mode.journal(),
                ..HostServices::default()
            },
            // A journal source re-reads its journal for a returning
            // subscriber that its paired provider cannot catch up.
            reread_check: mode.journal(),
            ..Capabilities::default()
        })
}

/// Returns the declared description of a `mode` source: the journal factory
/// requires durable progress; the others keep none.
pub fn describe(
    mode: Mode,
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
) -> drasi_plugin_sdk::contracts::ComponentDescription {
    use drasi_sqlite_common::capture::SqliteProgress;
    let description = drasi_sqlite_common::capture::description(
        match mode {
            Mode::Replay => SqliteProgress::Single,
            Mode::Changes | Mode::Transactions => SqliteProgress::None,
        },
        descriptor,
    );
    if mode.journal() {
        description.with_rereads()
    } else {
        description
    }
}

/// Returns the declared description for one configuration: the progress
/// requirements of [`describe`], the element identities every factory
/// produces (compared with a connected file snapshot), and, for a journal
/// factory with `coordinatedSnapshot: true`, the coordination protocol its
/// paired providers must use. Coordination is then required: the source
/// admits no live write before its coordinated snapshot.
pub fn describe_configuration(
    config: &SourceConfig,
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
) -> Result<drasi_plugin_sdk::contracts::ComponentDescription> {
    let keys: Vec<drasi_sqlite_common::TableKey> = config.settings.table_keys.clone();
    let description = describe(config.mode, descriptor).with_element_identity(
        drasi_sqlite_common::capture::element_identity(&config.settings.tables, &keys)?,
    );
    Ok(if config.mode.journal() && config.coordinated_snapshot {
        description.with_coordination(drasi_plugin_sdk::contracts::BootstrapCoordination {
            protocol: drasi_sqlite_common::capture::coordination_protocol(),
            required: true,
            catch_up: true,
        })
    } else {
        description
    })
}

impl SqliteSourceFactory {
    /// Parses and validates a request for this factory. No I/O.
    fn configuration(&self, request: &CreateRequest) -> Result<SourceConfig> {
        let mut configuration = request.configuration.clone();
        // `path: null` is the in-memory form; check it with its own rule
        // rather than as a type error.
        if let Some(object) = configuration.as_object_mut() {
            if object.get("path").is_some_and(serde_json::Value::is_null) {
                object.remove("path");
            }
        }
        metadata(self.0).configuration.validate(&configuration)?;
        config::definition(self.0)
            .details()
            .validate(&configuration)?;
        SourceConfig::from_value(self.0, &configuration)
    }

    fn graph<'a>(&self, request: &'a CreateRequest) -> Result<&'a str> {
        Ok(&request
            .scope
            .as_ref()
            .context("SQLite journal sources require graph scope")?
            .graph_id)
    }
}

impl UpdatePlanner for SqliteSourceFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        management::assess(self.0, request)
    }
}

impl SourceBootstrapCoordination for SqliteSourceFactory {
    fn create_bootstrap_coordinator(
        &self,
        request: &CreateRequest,
        progress: SourceBootstrapProgress,
    ) -> Result<Arc<dyn PluginSourceBootstrapCoordinator>> {
        let config = self.configuration(request)?;
        anyhow::ensure!(
            config.coordinated_snapshot,
            "SQLite coordinator requires coordinatedSnapshot: true"
        );
        anyhow::ensure!(
            matches!(
                (self.0, &progress),
                (Mode::Replay, SourceBootstrapProgress::Single(_))
            ),
            "SQLite coordinator progress mode does not match its source factory"
        );
        Ok(Arc::new(coordinator::Coordinator::new(
            request, config, progress,
        )?))
    }
}

impl Factory for SqliteSourceFactory {
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        describe_configuration(&self.configuration(&request.request)?, &request.descriptor)
    }
    fn metadata(&self) -> FactoryMetadata {
        metadata(self.0)
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition(self.0)
    }
    fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
        Some(self)
    }
    fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
        self.0
            .journal()
            .then_some(self as &dyn SourceBootstrapCoordination)
    }
    /// Each mode receives the progress its declaration binds: none for the
    /// volatile modes and one owner for replay.
    fn create(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let config = self.configuration(request)?;
        let source = match self.0 {
            Mode::Changes | Mode::Transactions => {
                SqliteSource::build(request.id.clone(), config, component::Progress::None)?
            }
            Mode::Replay => {
                let progress = services.source_progress.context(
                    "SQLite journal factories require persistent source progress from the host",
                )?;
                anyhow::ensure!(
                    !config.coordinated_snapshot,
                    "SQLite coordinated source requires its actual coordinator resource"
                );
                anyhow::ensure!(
                    self.graph(request)? == progress.reader().graph_id(),
                    "SQLite progress belongs to another graph"
                );
                SqliteSource::build(
                    request.id.clone(),
                    config,
                    component::Progress::Single(progress.reader()),
                )?
            }
        };
        Ok(Component::Source(Box::new(source.with_control(control))).into())
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
