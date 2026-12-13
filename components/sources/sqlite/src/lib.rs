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
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
mod component;
pub mod config;
mod coordinator;
mod management;
mod rest;

use anyhow::{Context, Result};
use config::{Mode, SqliteSourceConfig};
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

/// Creates [`SQLITE_CHANGES`] sources.
pub struct SqliteChangesFactory;
/// Creates [`SQLITE_TRANSACTIONS`] sources.
pub struct SqliteTransactionsFactory;
/// Creates [`SQLITE_REPLAY_TRANSACTIONS`] sources.
pub struct SqliteReplayTransactionsFactory;

/// Returns the factory of `mode`.
fn factory(mode: Mode) -> Arc<dyn Factory> {
    match mode {
        Mode::Changes => Arc::new(SqliteChangesFactory),
        Mode::Transactions => Arc::new(SqliteTransactionsFactory),
        Mode::Replay => Arc::new(SqliteReplayTransactionsFactory),
    }
}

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
        MODES.into_iter().map(factory).collect(),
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
            // A journal factory lists journals of removed sources for pruning.
            owned_state_inventory: mode.journal(),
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
        .with_record_namespace(
            drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
        )
        .with_kind_capabilities(if mode.journal() {
            drasi_sqlite_common::capture::kind_capabilities()
        } else {
            drasi_plugin_sdk::contracts::KindCapabilities::new()
        })
}

/// Returns the declaration of a `mode` source with `descriptor`: the
/// journal factory requires persistent progress and stable component IDs,
/// and its output is restartable; the others keep no progress.
pub fn declaration(
    mode: Mode,
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
) -> drasi_plugin_sdk::contracts::InstanceDeclaration {
    use drasi_sqlite_common::capture::SqliteProgress;
    let declaration = drasi_sqlite_common::capture::declaration(
        match mode {
            Mode::Replay => SqliteProgress::Single,
            Mode::Changes | Mode::Transactions => SqliteProgress::None,
        },
        descriptor,
    );
    if mode.journal() {
        let relations = declaration.relations.clone().with_rereads();
        declaration.with_relations(relations)
    } else {
        declaration
    }
}

/// Returns the declaration for one configuration of a source with
/// `descriptor`: the progress claims of [`declaration`], the element
/// identities every factory produces (compared with a connected file
/// snapshot), and, for a journal factory with `coordinatedSnapshot: true`,
/// the coordination protocol its paired providers must use. Coordination is
/// then required: the source admits no live write before its coordinated
/// snapshot, which its paired providers hand over, so it starts only after
/// its readers have started (`startsAfterReaders`).
pub fn configuration_declaration(
    config: &SqliteSourceConfig,
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
) -> Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
    let keys: Vec<drasi_sqlite_common::TableKey> = config.settings.table_keys.clone();
    let declaration = declaration(config.mode, descriptor);
    let mut relations = declaration.relations.clone().with_element_identity(
        drasi_sqlite_common::capture::element_identity(&config.settings.tables, &keys)?,
    );
    if config.mode.journal() && config.coordinated_snapshot {
        relations = relations
            .with_coordination(drasi_plugin_sdk::contracts::BootstrapCoordination {
                protocol: drasi_sqlite_common::capture::coordination_protocol(),
                required: true,
                catch_up: true,
            })
            .with_starts_after_readers();
    }
    Ok(declaration.with_relations(relations))
}

/// Parses and validates a `mode` request. No I/O.
fn parse(mode: Mode, request: &CreateRequest) -> Result<SqliteSourceConfig> {
    let mut configuration = request.configuration.clone();
    // `path: null` is the in-memory form; check it with its own rule
    // rather than as a type error.
    if let Some(object) = configuration.as_object_mut() {
        if object.get("path").is_some_and(serde_json::Value::is_null) {
            object.remove("path");
        }
    }
    metadata(mode).configuration.validate(&configuration)?;
    config::definition(mode)
        .details()
        .validate(&configuration)?;
    SqliteSourceConfig::from_value(mode, &configuration)
}

fn graph(request: &CreateRequest) -> Result<&str> {
    Ok(&request
        .scope
        .as_ref()
        .context("SQLite journal sources require graph scope")?
        .graph_id)
}

fn create_bootstrap_coordinator(
    mode: Mode,
    request: &CreateRequest,
    progress: SourceBootstrapProgress,
) -> Result<Arc<dyn PluginSourceBootstrapCoordinator>> {
    let config = parse(mode, request)?;
    anyhow::ensure!(
        config.coordinated_snapshot,
        "SQLite coordinator requires coordinatedSnapshot: true"
    );
    anyhow::ensure!(
        matches!(
            (mode, &progress),
            (Mode::Replay, SourceBootstrapProgress::Single(_))
        ),
        "SQLite coordinator progress mode does not match its source factory"
    );
    Ok(Arc::new(coordinator::Coordinator::new(
        request, config, progress,
    )?))
}

/// Constructs a `mode` source. Each mode receives the progress its
/// declaration binds: none for the volatile modes and one owner for replay.
fn create(
    mode: Mode,
    request: &CreateRequest,
    control: ControlSender,
    services: ServiceBindings,
) -> Result<CreatedComponent> {
    let config = parse(mode, request)?;
    let source = match mode {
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
                graph(request)? == progress.reader().graph_id(),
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

/// The journal in the live source's database file when it belongs to no
/// live source: one entry, keyed by the source its binding names.
async fn list_journal(
    mode: Mode,
    component: &CreateRequest,
    query: &drasi_plugin_sdk::contracts::OwnedStateQuery,
) -> Result<Vec<drasi_plugin_sdk::contracts::OwnedStateEntry>> {
    let config = parse(mode, component)?;
    let Some(path) = config.settings.path.clone() else {
        return Ok(Vec::new());
    };
    let timeout =
        std::time::Duration::from_millis(config.settings.max_transaction_duration_ms.get());
    let owner = tokio::task::spawn_blocking(move || {
        drasi_sqlite_common::capture::journal::journal_owner(&path, timeout)
    })
    .await??;
    Ok(owner
        .filter(|owner| !query.live.iter().any(|live| live.as_str() == owner))
        .map(|owner| drasi_plugin_sdk::contracts::OwnedStateEntry {
            owner: drasi_plugin_sdk::contracts::ComponentId::try_new(owner.as_str()).ok(),
            key: owner,
        })
        .into_iter()
        .collect())
}

/// Drops the journal of the orphaned source `entry` names from the live
/// source's database file, as that source's erasing disposal would.
async fn erase_journal(
    mode: Mode,
    component: &CreateRequest,
    entry: &drasi_plugin_sdk::contracts::OwnedStateEntry,
) -> Result<()> {
    let config = parse(mode, component)?;
    let path = config
        .settings
        .path
        .clone()
        .context("SQLite journal source has no database file")?;
    let source = drasi_plugin_sdk::contracts::ComponentId::try_new(entry.key.as_str())?;
    let timeout =
        std::time::Duration::from_millis(config.settings.max_transaction_duration_ms.get());
    tokio::task::spawn_blocking(move || {
        drasi_sqlite_common::capture::journal::erase_owned(&path, &source, timeout)
    })
    .await??;
    Ok(())
}

macro_rules! sqlite_factory {
    ($factory:ty, $mode:expr) => {
        impl UpdatePlanner for $factory {
            fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
                management::assess($mode, request)
            }
        }
        impl SourceBootstrapCoordination for $factory {
            fn create_bootstrap_coordinator(
                &self,
                request: &CreateRequest,
                progress: SourceBootstrapProgress,
            ) -> Result<Arc<dyn PluginSourceBootstrapCoordinator>> {
                create_bootstrap_coordinator($mode, request, progress)
            }
        }
        #[async_trait::async_trait]
        impl drasi_plugin_sdk::OwnedStateInventory for $factory {
            async fn list(
                &self,
                component: &CreateRequest,
                query: &drasi_plugin_sdk::contracts::OwnedStateQuery,
            ) -> Result<Vec<drasi_plugin_sdk::contracts::OwnedStateEntry>> {
                list_journal($mode, component, query).await
            }
            async fn erase(
                &self,
                component: &CreateRequest,
                entry: &drasi_plugin_sdk::contracts::OwnedStateEntry,
            ) -> Result<()> {
                erase_journal($mode, component, entry).await
            }
        }
        impl Factory for $factory {
            fn declare(
                &self,
                request: &drasi_plugin_sdk::wire::DeclareRequest,
            ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
                configuration_declaration(&parse($mode, &request.request)?, &request.descriptor)
            }
            fn metadata(&self) -> FactoryMetadata {
                metadata($mode)
            }
            fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
                config::definition($mode)
            }
            fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
                Some(self)
            }
            fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
                $mode
                    .journal()
                    .then_some(self as &dyn SourceBootstrapCoordination)
            }
            fn owned_state_inventory(&self) -> Option<&dyn drasi_plugin_sdk::OwnedStateInventory> {
                $mode
                    .journal()
                    .then_some(self as &dyn drasi_plugin_sdk::OwnedStateInventory)
            }
            fn create(
                &self,
                request: &CreateRequest,
                control: ControlSender,
                services: ServiceBindings,
            ) -> Result<CreatedComponent> {
                create($mode, request, control, services)
            }
        }
    };
}

sqlite_factory!(SqliteChangesFactory, Mode::Changes);
sqlite_factory!(SqliteTransactionsFactory, Mode::Transactions);
sqlite_factory!(SqliteReplayTransactionsFactory, Mode::Replay);

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests;
