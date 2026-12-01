// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! PostgreSQL logical-replication source.
//!
//! Two factories stream a pgoutput publication: whole commits
//! (`drasi/postgres-transactions`) and one envelope per row change
//! (`drasi.postgres/changes`). Each owns or borrows one replication slot,
//! pauses at transaction boundaries, reconnects after transport failures,
//! supports managed updates, and drops its managed slots on erasing removal.
//!
//! See `DESIGN.md` and `CONFIGURATION.md` in this crate.
#![warn(unreachable_pub)]

pub mod bootstrap;
mod component;
pub mod config;
mod live;
mod management;
mod rows;
mod whole;
mod worker;

use anyhow::{Context, Result};
use config::{Mode, SourceConfig};
use drasi_contracts::{
    ComponentRole, ComponentUpdateMode, ImplementationIdentity, PortDescriptor, StreamId,
};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::DescribeRequest, ActivationCredentialContext,
    ActivationCredentialEndpoint, Capabilities, Component, ComponentDescription, ConfigDetails,
    ControlSender, CreateRequest, CreatedComponent, Factory, FactoryMetadata, HostServices,
    PluginDefinition, PluginSourceBootstrapCoordinator, ServiceBindings,
    SourceBootstrapCoordination, SourceBootstrapProgress, UpdatePlanner, UpdateRequest,
};
use std::sync::Arc;

pub use component::PostgresTransactionSource;
pub use drasi_postgres_common::{
    config::TlsMode,
    replication::{PostgresTableKey, PostgresTransactionConfig, SlotIdentity, SlotOwnership},
};

pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
pub const POSTGRES_SOURCE: &str = "drasi/postgres-transactions";
pub const POSTGRES_ROWS: &str = "drasi.postgres/changes";

pub struct PostgresSourceFactory;
pub struct PostgresRowsFactory;

pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(PostgresSourceFactory),
            Arc::new(PostgresRowsFactory),
        ],
        vec![drasi_contracts::GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_computation_plugin!(plugin());

fn metadata(mode: Mode) -> FactoryMetadata {
    let (implementation, ports): (&str, Result<Vec<PortDescriptor>>) = match mode {
        Mode::Transactions => (
            POSTGRES_SOURCE,
            PostgresTransactionSource::transaction_ports(),
        ),
        Mode::Rows => (POSTGRES_ROWS, PostgresTransactionSource::row_ports()),
    };
    FactoryMetadata {
        implementation: ImplementationIdentity::try_new(implementation, "1")
            .expect("constant implementation"),
        role: ComponentRole::Source,
        configuration_version: 1,
        configuration: config::definition(mode).schema(),
        ports: ports.expect("constant port descriptor"),
        completion: None,
        capabilities: Capabilities {
            management: true,
            update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Restart],
            erases_owned_state: true,
            // Outputs carry source replay progress, not a producer identity of their
            // own (Host admission, when bound, publishes under its durable identity).
            services: HostServices {
                source_progress: true,
                bootstrap_coordination: true,
                activation_credentials: true,
                ..HostServices::default()
            },
            ..Capabilities::default()
        },
    }
}

/// Parses and validates a factory request for `mode`.
fn parse(mode: Mode, request: &CreateRequest) -> Result<(SourceConfig, String)> {
    metadata(mode)
        .configuration
        .validate(&request.configuration)?;
    let config = SourceConfig::from_value(mode, &request.configuration)?;
    let scope = request
        .scope
        .as_ref()
        .context("PostgreSQL sources require graph scope")?;
    Ok((config, scope.graph_id.clone()))
}

fn credential_context(mode: Mode, request: &CreateRequest) -> Result<ActivationCredentialContext> {
    let config = SourceConfig::from_value(mode, &request.configuration)?;
    let context = ActivationCredentialContext {
        hostname: config.settings.host,
        port: config.settings.port,
    };
    context.validate()?;
    Ok(context)
}

/// The declared description: outputs carry only source replay progress,
/// kept in the progress bound to the source. A mode whose cursors must
/// survive a process restart requires that progress to be durable, so the
/// graph refuses wiring it to volatile progress before anything starts.
fn describe(mode: Mode, request: &DescribeRequest) -> Result<ComponentDescription> {
    let config = SourceConfig::from_value(mode, &request.request.configuration)?;
    let description = description(config.recoverable(), &request.descriptor);
    // The source owns its paired providers' settings: it declares the
    // protocol they must use instead of their configuration repeating its own.
    Ok(match bootstrap::offer(mode, config.coordinated_snapshot) {
        Some(offer) => description.with_coordination(offer),
        None => description,
    })
}

/// The description of a source whose cursors are `recoverable` across a
/// process restart; direct (test) bindings of the same source declare the same.
pub fn description(
    recoverable: bool,
    descriptor: &drasi_contracts::ComponentDescriptor,
) -> ComponentDescription {
    drasi_plugin_sdk::wire::progress_source_description(
        descriptor,
        PROGRESS_DEPENDENCY,
        recoverable,
    )
}

/// The dependency the source's progress is bound to.
pub const PROGRESS_DEPENDENCY: &str = "source_progress";

macro_rules! postgres_factory {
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
                progress: SourceBootstrapProgress,
            ) -> Result<Arc<dyn PluginSourceBootstrapCoordinator>> {
                let (config, _) = parse($mode, request)?;
                Ok(Arc::new(bootstrap::coordinator::Coordinator::new(
                    request, $mode, config, progress,
                )?))
            }
        }
        impl Factory for $factory {
            fn describe(&self, request: &DescribeRequest) -> Result<ComponentDescription> {
                describe($mode, request)
            }
            fn metadata(&self) -> FactoryMetadata {
                metadata($mode)
            }
            fn configuration_details(&self) -> ConfigDetails {
                config::definition($mode).details()
            }
            fn update_planner(&self) -> Option<&dyn UpdatePlanner> {
                Some(self)
            }
            fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
                Some(self)
            }
            fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
                Some(self)
            }
            fn create(
                &self,
                request: &CreateRequest,
                _control: ControlSender,
                services: ServiceBindings,
            ) -> Result<CreatedComponent> {
                create($mode, request, services)
            }
        }
    };
}

postgres_factory!(PostgresSourceFactory, Mode::Transactions);
postgres_factory!(PostgresRowsFactory, Mode::Rows);

/// Constructs a `mode` source from its bound single-owner progress.
fn create(
    mode: Mode,
    request: &CreateRequest,
    services: ServiceBindings,
) -> Result<CreatedComponent> {
    let (config, graph) = parse(mode, request)?;
    let stream = StreamId::try_new(config.stream)?;
    let reader = services
        .source_progress
        .context("PostgreSQL source requires its actual persistent query progress owner")?
        .reader();
    anyhow::ensure!(
        reader.graph_id() == graph,
        "PostgreSQL progress belongs to another graph"
    );
    let source = match mode {
        Mode::Transactions => PostgresTransactionSource::new(
            request.id.clone(),
            stream,
            config.settings,
            reader,
            config.coordinated_snapshot,
        )?,
        Mode::Rows => PostgresTransactionSource::rows(
            request.id.clone(),
            stream,
            config.settings,
            reader,
            config.coordinated_snapshot,
            config.persistent,
        )?,
    };
    Ok(Component::Source(Box::new(source)).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::ExportedPlugin;

    #[test]
    fn factory_metadata_constructs_without_database_io() -> Result<()> {
        ExportedPlugin::new(plugin()?)?;
        #[cfg(feature = "dynamic-plugin")]
        assert!(!drasi_computation_plugin_metadata().is_null());
        for (name, metadata, ports) in [
            (
                POSTGRES_SOURCE,
                PostgresSourceFactory.metadata(),
                PostgresTransactionSource::transaction_ports()?,
            ),
            (
                POSTGRES_ROWS,
                PostgresRowsFactory.metadata(),
                PostgresTransactionSource::row_ports()?,
            ),
        ] {
            assert_eq!(
                metadata.implementation,
                ImplementationIdentity::try_new(name, "1")?
            );
            assert_eq!(metadata.role, ComponentRole::Source);
            assert_eq!(metadata.completion, None);
            assert_eq!(metadata.ports, ports);
            assert_eq!(metadata.ports.len(), 1);
            assert_eq!(metadata.ports[0].id().as_str(), "out");
            assert_eq!(
                metadata.ports[0].direction(),
                drasi_contracts::PortDirection::Output
            );
            assert_eq!(
                metadata.ports[0].schema(),
                drasi_contracts::GraphChangeCodec::schema().descriptor()
            );
            assert!(metadata.configuration.fields["password"].secret);
            assert!(metadata.capabilities.management && metadata.capabilities.erases_owned_state);
            assert!(metadata.capabilities.services.source_progress, "{name}");
        }
        let transaction_id = drasi_contracts::ComponentId::generate();
        let transaction = PostgresTransactionSource::describe(transaction_id.clone())?;
        assert_eq!(transaction.id(), &transaction_id);
        assert_eq!(
            transaction.ports(),
            PostgresSourceFactory.metadata().ports.as_slice()
        );
        let row_id = drasi_contracts::ComponentId::generate();
        let row = PostgresTransactionSource::describe_rows(row_id.clone())?;
        assert_eq!(row.id(), &row_id);
        assert_eq!(row.ports(), PostgresRowsFactory.metadata().ports.as_slice());
        Ok(())
    }
}
