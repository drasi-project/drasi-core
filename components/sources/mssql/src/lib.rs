// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQL Server CDC source (`drasi.mssql/changes`).
//!
//! One worker per activation polls the selected tables' CDC change tables
//! over one reused connection, in bounded pages, and emits one envelope per
//! row change, replaying from the oldest position its subscribers saved (its
//! port view, `source_progress`) under its CDC ordering rule. Any number of
//! subscribers may come and go; with a `barrierTable`, a returning one
//! catches up from the change tables on its own session through the paired
//! provider. It pauses at page boundaries, abandons a blocked query on stop,
//! reconnects after transport failures, fails with typed errors on schema or
//! retention problems, supports managed updates, and deletes its own
//! orphaned snapshot markers on erasing removal.
//!
//! Factory: [`MsSqlChangesFactory`]; the paired bootstrap providers live in
//! `drasi-bootstrap-mssql`. See `DESIGN.md` and `CONFIGURATION.md` in this
//! crate. The source has not yet been qualified against a live SQL Server.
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
mod progress;
mod worker;

use anyhow::{Context, Result};
use config::MsSqlSourceConfig;
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    lifecycle::Assessment, wire::CreateRequest, wire::UpdateRequest, ActivationCredentialContext,
    ActivationCredentialEndpoint, Capabilities, Component, ControlSender, CreatedComponent,
    Factory, FactoryMetadata, HostServices, HostSourceProgress, PluginDefinition, ServiceBindings,
    SourceBootstrapCoordination, UpdatePlanner,
};
use std::sync::Arc;

pub use component::{tiberius_connectors, ConnectorFactory, MsSqlSource};
pub use drasi_mssql_common::capture::CdcSettings;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The source's factory kind.
pub const MSSQL_CHANGES: &str = "drasi.mssql/changes";

/// Creates [`MSSQL_CHANGES`] sources.
pub struct MsSqlChangesFactory;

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
        vec![Arc::new(MsSqlChangesFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

/// Returns the declared description. Outputs carry only source replay
/// progress, kept in the source's port view (`source_progress`), which
/// confirms the oldest position its subscribers saved. The source replays
/// from that position and holds a
/// fresh origin until the owner committed it, so its progress is exactly as
/// durable as the bound owner declares: a durable owner gives a source that
/// resumes after a process restart, a volatile owner one that starts again
/// at `startPosition`. Either binding is accepted.
pub fn description(
    source_progress: Option<drasi_plugin_sdk::contracts::ResourceDurability>,
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
) -> drasi_plugin_sdk::contracts::ComponentDescription {
    use drasi_plugin_sdk::contracts::{
        ComponentDescription, DependencyRequirement, DurabilityRequirement, OutputDescription,
        ProgressPersistence, ResourceDurability,
    };
    let progress = match source_progress {
        Some(ResourceDurability::Durable) => ProgressPersistence::Durable,
        Some(ResourceDurability::Volatile) => ProgressPersistence::Volatile,
        Some(ResourceDurability::Undeclared) | None => ProgressPersistence::Undeclared,
    };
    ComponentDescription::new(progress)
        .with_outputs(descriptor, OutputDescription::UNTRACKED)
        .with_dependency(
            "source_progress",
            DependencyRequirement {
                durability: DurabilityRequirement::Any,
            },
        )
}

impl MsSqlChangesFactory {
    /// Creates the source with `connectors` (tests inject an in-memory
    /// database; the factory uses Tiberius).
    pub fn create_source(
        &self,
        request: &CreateRequest,
        progress: &HostSourceProgress,
        connectors: ConnectorFactory,
    ) -> Result<MsSqlSource> {
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        let config = MsSqlSourceConfig::from_value(&request.configuration)?;
        let scope = request
            .scope
            .as_ref()
            .context("SQL Server source requires graph scope")?;
        let reader = progress.reader();
        anyhow::ensure!(
            reader.graph_id() == scope.graph_id,
            "SQL Server progress belongs to another graph"
        );
        MsSqlSource::new(
            request.id.clone(),
            config,
            reader,
            request.activation_credentials_bound,
            connectors,
        )
    }
}

impl Factory for MsSqlChangesFactory {
    fn describe(
        &self,
        request: &drasi_plugin_sdk::wire::DescribeRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::ComponentDescription> {
        coordinator::declare(
            request,
            description(
                request.bound_durability("source_progress"),
                &request.descriptor,
            ),
        )
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(MSSQL_CHANGES, &config::definition())
            .with_ports(MsSqlSource::ports())
            .with_capabilities(Capabilities {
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
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
    }
    fn validate(&self, request: &drasi_plugin_sdk::wire::ValidateRequest) -> Result<()> {
        MsSqlSourceConfig::from_value(&request.request.configuration).map(drop)
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let progress = services
            .source_progress
            .context("SQL Server source requires its actual progress owner")?;
        Ok(Component::Source(Box::new(self.create_source(
            request,
            &progress,
            tiberius_connectors(),
        )?))
        .into())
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
}

impl UpdatePlanner for MsSqlChangesFactory {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        management::assess(request)
    }
}

impl ActivationCredentialEndpoint for MsSqlChangesFactory {
    fn activation_credential_context(
        &self,
        request: &CreateRequest,
    ) -> Result<ActivationCredentialContext> {
        let config = MsSqlSourceConfig::from_value(&request.configuration)?;
        ActivationCredentialContext::new(config.settings.host, config.settings.port)
    }
}

impl SourceBootstrapCoordination for MsSqlChangesFactory {
    fn create_bootstrap_coordinator(
        &self,
        request: &CreateRequest,
        progress: drasi_plugin_sdk::SourceBootstrapProgress,
    ) -> Result<Arc<dyn drasi_plugin_sdk::PluginSourceBootstrapCoordinator>> {
        self.metadata()
            .configuration
            .validate(&request.configuration)?;
        Ok(Arc::new(coordinator::Coordinator::new(
            request,
            MsSqlSourceConfig::from_value(&request.configuration)?,
            progress,
        )?))
    }
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::ComponentRole;

    #[test]
    fn factory_metadata_constructs_without_database_io() -> Result<()> {
        drasi_plugin_sdk::__host::ExportedPlugin::new(plugin()?)?;
        #[cfg(feature = "dynamic-plugin")]
        drasi_plugin_sdk::testing::exported_metadata(drasi_plugin_metadata)?;
        let metadata = MsSqlChangesFactory.metadata();
        assert_eq!(metadata.role, ComponentRole::Source);
        assert_eq!(metadata.completion, None);
        assert_eq!(metadata.ports, MsSqlSource::ports());
        assert_eq!(metadata.ports.len(), 1);
        assert_eq!(metadata.ports[0].id().as_str(), "out");
        assert_eq!(
            metadata.ports[0].schema(),
            GraphChangeCodec::schema().descriptor()
        );
        assert!(metadata.capabilities.management && metadata.capabilities.erases_owned_state);
        assert!(metadata.configuration.fields["password"].secret);
        assert!(!metadata.configuration.fields.contains_key("settings"));
        assert!(metadata.capabilities.services.source_progress);
        assert!(metadata.capabilities.services.activation_credentials);
        assert!(MsSqlChangesFactory.activation_credentials().is_some());
        let details = MsSqlChangesFactory.configuration().details();
        details.validate_schema(&metadata.configuration)?;
        Ok(())
    }

    /// The source's progress is its owner's cursor, so it declares exactly
    /// the durability the bound owner declares and accepts either binding;
    /// outputs carry no producer identity.
    #[test]
    fn description_follows_the_bound_source_progress_durability() -> Result<()> {
        use drasi_plugin_sdk::contracts::{
            check_dependency, ComponentDescriptor, OutputDescription, PortId, ProgressPersistence,
            ResourceCapabilities, ResourceDurability,
        };
        let id = drasi_plugin_sdk::contracts::ComponentId::generate();
        let request = drasi_plugin_sdk::testing::create_request(
            &MsSqlChangesFactory,
            &id,
            serde_json::json!({"stream": "s/out", "database": "d", "user": "u", "password": "p"}),
        );
        let descriptor = ComponentDescriptor::try_new(id, MsSqlSource::ports())?;
        for (bound, expected) in [
            (
                Some(ResourceDurability::Durable),
                ProgressPersistence::Durable,
            ),
            (
                Some(ResourceDurability::Volatile),
                ProgressPersistence::Volatile,
            ),
            (
                Some(ResourceDurability::Undeclared),
                ProgressPersistence::Undeclared,
            ),
            (None, ProgressPersistence::Undeclared),
        ] {
            let declared =
                MsSqlChangesFactory.describe(&drasi_plugin_sdk::wire::DescribeRequest {
                    request: request.clone(),
                    descriptor: descriptor.clone(),
                    dependencies: bound
                        .map(|durability| {
                            (
                                "source_progress".to_owned(),
                                vec![ResourceCapabilities { durability }],
                            )
                        })
                        .into_iter()
                        .collect(),
                })?;
            assert_eq!(declared.component.progress, expected, "{bound:?}");
            assert_eq!(
                declared.output(&PortId::try_new("out")?),
                OutputDescription::UNTRACKED
            );
            declared
                .validate(&descriptor)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            for capabilities in [
                ResourceCapabilities::DURABLE,
                ResourceCapabilities::VOLATILE,
            ] {
                assert!(check_dependency(&declared, "source_progress", capabilities).is_ok());
            }
        }
        Ok(())
    }

    #[test]
    fn activation_context_names_the_configured_endpoint() -> Result<()> {
        let request = drasi_plugin_sdk::testing::create_request(
            &MsSqlChangesFactory,
            &drasi_plugin_sdk::contracts::ComponentId::generate(),
            serde_json::json!({"stream": "s/out", "host": "sql.corp", "port": 14330, "database": "d"}),
        );
        let context = MsSqlChangesFactory.activation_credential_context(&request)?;
        assert_eq!(
            (context.hostname.as_str(), context.port),
            ("sql.corp", 14330)
        );
        Ok(())
    }

    #[test]
    fn the_sdk_assessment_matrix_agrees_with_the_classification() -> Result<()> {
        let suite = drasi_plugin_sdk::testing::SourceConformance::new(
            &MsSqlChangesFactory,
            "585da1dd-2d7d-5cec-bcf7-e84ac13a88f8",
        )?;
        let base = serde_json::json!({"stream": "items/out", "database": "app", "user": "drasi", "password": "p"});
        let cases: Vec<_> = management::tests_cases()
            .into_iter()
            .map(|(field, value, boundary)| {
                let mut proposed = base.clone();
                proposed[field] = value;
                (proposed, boundary)
            })
            .collect();
        suite.assess_matrix(&base, &cases)
    }
}
