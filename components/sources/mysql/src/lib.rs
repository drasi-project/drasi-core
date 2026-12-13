// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! MySQL binlog sources.
//!
//! Four factories stream MySQL row-based binary logs: untracked row changes
//! ([`MySqlChangesFactory`], `drasi.mysql/changes`) and transactions
//! ([`MySqlUntrackedTransactionsFactory`],
//! `drasi.mysql/untracked-transactions`), whole transactions with
//! query-owned progress ([`MySqlTransactionsFactory`],
//! `drasi.mysql/transactions`), and positional (`@N`) rows
//! ([`MySqlPositionalChangesFactory`], `drasi.mysql/positional-changes`).
//! Every factory takes one flat camelCase configuration (shared with the
//! MySQL bootstrap providers in `drasi-bootstrap-mysql`), pauses at
//! transaction boundaries, reconnects after transport failures, supports
//! managed updates, and declares an idempotent no-op erase because it owns
//! no server-side state.
//!
//! See `DESIGN.md` and `CONFIGURATION.md` in this crate.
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
pub mod coordinator;
mod management;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use config::{Mode, MySqlSourceConfig};
use drasi_mysql_common::capture::MySqlBinlogCapture;
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec, StreamId};
use drasi_plugin_sdk::{
    contracts::InstanceDeclaration, lifecycle::Assessment, wire::CreateRequest,
    wire::DeclareRequest, wire::UpdateRequest, ActivationCredentialContext,
    ActivationCredentialEndpoint, Capabilities, Component, ControlSender, CreatedComponent,
    Factory, FactoryMetadata, HostServices, PluginDefinition, ServiceBindings,
    SourceBootstrapCoordination, UpdatePlanner,
};
use std::sync::Arc;

pub use component::MySqlSource;
pub use drasi_mysql_common::capture::{
    MySqlOutput, MySqlProgress, MySqlRetention, MySqlSourceSettings, ServerVerification, StartFrom,
    TlsMode,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the untracked row-change source.
pub const MYSQL_CHANGES: &str = "drasi.mysql/changes";
/// Factory kind of the untracked whole-transaction source.
pub const MYSQL_UNTRACKED_TRANSACTIONS: &str = "drasi.mysql/untracked-transactions";
/// Factory kind of the whole-transaction source with query-owned progress.
pub const MYSQL_TRANSACTIONS: &str = "drasi.mysql/transactions";
/// Factory kind of the untracked positional (`@N`) row source.
pub const MYSQL_POSITIONAL_CHANGES: &str = "drasi.mysql/positional-changes";

/// Creates [`MYSQL_CHANGES`] sources.
pub struct MySqlChangesFactory;
/// Creates [`MYSQL_UNTRACKED_TRANSACTIONS`] sources.
pub struct MySqlUntrackedTransactionsFactory;
/// Creates [`MYSQL_TRANSACTIONS`] sources.
pub struct MySqlTransactionsFactory;
/// Creates [`MYSQL_POSITIONAL_CHANGES`] sources.
pub struct MySqlPositionalChangesFactory;

/// Returns the plugin definition with the four factories, linked statically
/// or exported by the dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(MySqlChangesFactory),
            Arc::new(MySqlUntrackedTransactionsFactory),
            Arc::new(MySqlTransactionsFactory),
            Arc::new(MySqlPositionalChangesFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

fn metadata(mode: Mode) -> FactoryMetadata {
    FactoryMetadata::source(mode.implementation(), &config::definition(mode))
        .with_ports(MySqlBinlogCapture::ports(mode.output()))
        .with_capabilities(Capabilities {
            management: true,
            update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Restart],
            erases_owned_state: true,
            // Outputs carry source replay progress, not a producer identity of their
            // own (Host admission, when bound, publishes under its durable identity).
            services: HostServices {
                source_progress: progress(mode) == MySqlProgress::Single,
                bootstrap_coordination: coordinator::protocol(mode).is_some(),
                activation_credentials: true,
                ..HostServices::default()
            },
            ..Capabilities::default()
        })
        .with_record_namespace(
            drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
        )
        .with_kind_capabilities(drasi_mysql_common::capture::kind_capabilities(progress(
            mode,
        )))
}

/// Parses and validates a factory request for `mode`.
fn parse(mode: Mode, request: &CreateRequest) -> Result<MySqlSourceConfig> {
    metadata(mode)
        .configuration
        .validate(&request.configuration)?;
    MySqlSourceConfig::from_value(mode, &request.configuration)
}

fn credential_context(mode: Mode, request: &CreateRequest) -> Result<ActivationCredentialContext> {
    let config = MySqlSourceConfig::from_value(mode, &request.configuration)?;
    ActivationCredentialContext::new(config.settings.host, config.settings.port)
}

/// Returns the declaration, with the coordination offer of a mode that pairs
/// with a bootstrap provider: outputs carry only source replay progress, kept
/// in the progress bound to the source. A replaying mode requires
/// `persistence` of that progress, so the graph refuses wiring it to volatile
/// progress before anything starts, and its output is restartable.
fn declare(mode: Mode, request: &DeclareRequest) -> Result<InstanceDeclaration> {
    parse(mode, &request.request)?;
    coordinator::declare(mode, request, declaration(mode, &request.descriptor))
}

/// Returns the declaration of a `mode` source with `descriptor`, without
/// its coordination offer.
pub fn declaration(
    mode: Mode,
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
) -> InstanceDeclaration {
    drasi_mysql_common::capture::declaration(progress(mode), descriptor)
}

/// Returns where a `mode` source keeps its replay progress.
pub fn progress(mode: Mode) -> MySqlProgress {
    match mode {
        Mode::Changes | Mode::UntrackedTransactions | Mode::PositionalChanges => {
            MySqlProgress::None
        }
        Mode::Transactions => MySqlProgress::Single,
    }
}

fn component(config: MySqlSourceConfig, source: MySqlBinlogCapture) -> CreatedComponent {
    Component::Source(Box::new(MySqlSource {
        config,
        source,
        activation: None,
    }))
    .into()
}

/// Creates an untracked source (`changes`, `untracked-transactions`,
/// `positional-changes`).
fn create_untracked(mode: Mode, request: &CreateRequest) -> Result<CreatedComponent> {
    let config = parse(mode, request)?;
    let mut source = MySqlBinlogCapture::new(
        request.id.clone(),
        StreamId::try_new(config.stream.clone())?,
        config.engine_config(&request.id)?,
        None,
    )?;
    if mode.positional() {
        source = source.with_positional_metadata()?;
    }
    Ok(component(config, source))
}

macro_rules! mysql_factory {
    ($factory:ty, $mode:expr) => {
        impl UpdatePlanner for $factory {
            fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
                management::assess($mode, request)
            }
        }
        impl ActivationCredentialEndpoint for $factory {
            fn activation_credential_context(
                &self,
                request: &CreateRequest,
            ) -> Result<ActivationCredentialContext> {
                credential_context($mode, request)
            }
        }
        impl SourceBootstrapCoordination for $factory {
            fn create_bootstrap_coordinator(
                &self,
                request: &CreateRequest,
                progress: drasi_plugin_sdk::SourceBootstrapProgress,
            ) -> Result<Arc<dyn drasi_plugin_sdk::PluginSourceBootstrapCoordinator>> {
                Ok(Arc::new(coordinator::Coordinator::new(
                    request,
                    parse($mode, request)?,
                    progress,
                )?))
            }
        }
        impl Factory for $factory {
            fn declare(&self, request: &DeclareRequest) -> Result<InstanceDeclaration> {
                declare($mode, request)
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
            fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
                Some(self)
            }
            fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
                coordinator::protocol($mode).map(|_| self as &dyn SourceBootstrapCoordination)
            }
            fn create(
                &self,
                request: &CreateRequest,
                _: ControlSender,
                services: ServiceBindings,
            ) -> Result<CreatedComponent> {
                create($mode, request, services)
            }
        }
    };
}

mysql_factory!(MySqlChangesFactory, Mode::Changes);
mysql_factory!(
    MySqlUntrackedTransactionsFactory,
    Mode::UntrackedTransactions
);
mysql_factory!(MySqlPositionalChangesFactory, Mode::PositionalChanges);
mysql_factory!(MySqlTransactionsFactory, Mode::Transactions);

/// Constructs a `mode` source from the progress its declaration binds.
fn create(
    mode: Mode,
    request: &CreateRequest,
    services: ServiceBindings,
) -> Result<CreatedComponent> {
    match mode {
        Mode::Changes | Mode::UntrackedTransactions | Mode::PositionalChanges => {
            create_untracked(mode, request)
        }
        Mode::Transactions => create_transactions(
            request,
            services
                .source_progress
                .context("MySQL transactions require their actual query progress owner")?,
        ),
    }
}

fn create_transactions(
    request: &CreateRequest,
    progress: drasi_plugin_sdk::HostSourceProgress,
) -> Result<CreatedComponent> {
    let config = parse(Mode::Transactions, request)?;
    let scope = request
        .scope
        .as_ref()
        .context("MySQL transactions require graph scope")?;
    let reader = progress.reader();
    anyhow::ensure!(
        reader.graph_id() == scope.graph_id,
        "MySQL progress belongs to another graph"
    );
    let stream = StreamId::try_new(config.stream.clone())?;
    let engine = config.engine_config(&request.id)?;
    let source = if config.settings.start_from == StartFrom::Snapshot {
        MySqlBinlogCapture::with_published_bootstrap(request.id.clone(), stream, engine, reader)?
    } else {
        MySqlBinlogCapture::new(request.id.clone(), stream, engine, Some(reader))?
    };
    Ok(component(config, source))
}
