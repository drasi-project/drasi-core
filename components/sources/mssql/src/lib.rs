// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SQL Server CDC source (`drasi.source/mssql-changes`).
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
//! `drasi-bootstrap-provider-mssql`. See `DESIGN.md` and `CONFIGURATION.md` in this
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
mod credentials;
mod management;
mod progress;
mod worker;

use anyhow::{Context, Result};
use config::MsSqlSourceConfig;
use drasi_plugin_sdk::contracts::{ComponentUpdateMode, GraphChangeCodec};
use drasi_plugin_sdk::{
    wire::CreateRequest, ActivationCredentialContext, ActivationCredentialEndpoint, Capabilities,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostServices,
    HostSourceProgress, PluginDefinition, ServiceBindings, SourceBootstrapCoordination,
};
use std::sync::Arc;

pub use component::{tiberius_connectors, ConnectorFactory, MsSqlSource};
pub use credentials::CredentialRenewal;
pub use drasi_mssql_common::capture::CdcSettings;

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// The source's factory kind.
pub const MSSQL_CHANGES_KIND: &str = "drasi.source/mssql-changes";

/// Creates [`MSSQL_CHANGES_KIND`] sources.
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

/// Returns the declaration of the source `config` configures, whose
/// progress is bound to resources that provide `persistence` when
/// `source_progress` is `Some(true)`, without its coordination offer.
///
/// Outputs carry only source replay progress, kept in the source's port view
/// (`source_progress`), which confirms the oldest position its subscribers
/// saved, so they claim no producer identity. The source replays from that
/// position and holds a fresh origin until the owner committed it, so it
/// provides `persistence` and a restartable output exactly when the bound
/// owner is persistent: it then resumes after a process restart, otherwise
/// it starts again at `startPosition`. Either binding is accepted. Progress
/// on no persistent store is ready only once each subscriber has recovered
/// its own, so the source then starts after its subscribers. The barrier markers
/// a `barrierTable` holds are named after the source's ID, so they require
/// stable component IDs.
pub fn declaration(
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
    config: &MsSqlSourceConfig,
    source_progress: Option<bool>,
) -> drasi_plugin_sdk::contracts::InstanceDeclaration {
    use drasi_plugin_sdk::contracts::{
        Capability, Claim, ComponentDescription, InstanceDeclaration,
    };
    let mut declaration = InstanceDeclaration::undeclared();
    if source_progress == Some(true) {
        declaration = declaration
            .providing(Claim::component(Capability::Persistence))
            .providing_on_outputs(descriptor, Capability::RestartableOutput);
    } else {
        declaration = declaration
            .with_relations(ComponentDescription::undeclared().with_starts_after_subscribers());
    }
    if config.settings.barrier_table.is_some() {
        declaration = declaration.requiring(Claim::component(Capability::StableComponentIds));
    }
    declaration
}

/// The lists of the source ([`declaration`]).
pub fn kind_capabilities() -> drasi_plugin_sdk::contracts::KindCapabilities {
    use drasi_plugin_sdk::contracts::{Capability, Claim, KindCapabilities};
    KindCapabilities::new()
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_may_provide(Claim::any_output(Capability::RestartableOutput))
        .with_may_require(Claim::component(Capability::StableComponentIds))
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

impl MsSqlChangesFactory {
    /// The live source's settings, its graph and a session on its database,
    /// opened with `connectors` and the configured login.
    async fn marker_reach(
        component: &CreateRequest,
        connectors: &ConnectorFactory,
    ) -> Result<
        Option<(
            drasi_mssql_common::capture::TableName,
            String,
            Box<dyn drasi_mssql_common::capture::session::CdcSession>,
        )>,
    > {
        let config = MsSqlSourceConfig::from_value(&component.configuration)?;
        let graph = component
            .scope
            .as_ref()
            .context("SQL Server source requires graph scope")?
            .graph_id
            .clone();
        let Some(barrier) = config.settings.barrier()? else {
            return Ok(None);
        };
        let authentication = config.settings.literal_authentication();
        let session = connectors(&config.settings, &authentication)
            .connect()
            .await?;
        Ok(Some((barrier, graph, session)))
    }

    /// The barrier markers of removed sources (`query.candidates`) in the
    /// barrier table of the live source `component`, through `connectors`.
    /// A marker's prefix carries no owner DrasiLib can read back, so only
    /// candidates are listed.
    pub async fn list_markers(
        &self,
        component: &CreateRequest,
        query: &drasi_plugin_sdk::contracts::OwnedStateQuery,
        connectors: &ConnectorFactory,
    ) -> Result<Vec<drasi_plugin_sdk::contracts::OwnedStateEntry>> {
        if query.candidates.is_empty() {
            return Ok(Vec::new());
        }
        let Some((barrier, graph, mut session)) = Self::marker_reach(component, connectors).await?
        else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::new();
        for candidate in &query.candidates {
            let prefix =
                drasi_mssql_common::capture::markers::marker_prefix(&graph, candidate.as_str());
            if session.count_markers(&barrier, &prefix).await? > 0 {
                entries.push(drasi_plugin_sdk::contracts::OwnedStateEntry::owned(
                    prefix,
                    candidate.clone(),
                ));
            }
        }
        let _ = session.close().await;
        Ok(entries)
    }

    /// Deletes the markers of one removed source, as its erasing disposal
    /// would.
    pub async fn erase_markers(
        &self,
        component: &CreateRequest,
        entry: &drasi_plugin_sdk::contracts::OwnedStateEntry,
        connectors: &ConnectorFactory,
    ) -> Result<()> {
        let Some((barrier, graph, mut session)) = Self::marker_reach(component, connectors).await?
        else {
            return Ok(());
        };
        let owner = entry
            .owner
            .as_ref()
            .context("a barrier marker entry names its source")?;
        anyhow::ensure!(
            drasi_mssql_common::capture::markers::marker_prefix(&graph, owner.as_str())
                == entry.key,
            "{} is not the marker prefix of {owner}",
            entry.key
        );
        let erased = session.erase_markers(&barrier, &entry.key).await?;
        let _ = session.close().await;
        log::info!(
            "Pruned {erased} barrier marker(s) of removed SQL Server source {owner} from {}",
            barrier.sql()
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl drasi_plugin_sdk::OwnedStateInventory for MsSqlChangesFactory {
    async fn list(
        &self,
        component: &CreateRequest,
        query: &drasi_plugin_sdk::contracts::OwnedStateQuery,
    ) -> Result<Vec<drasi_plugin_sdk::contracts::OwnedStateEntry>> {
        self.list_markers(component, query, &tiberius_connectors())
            .await
    }
    async fn erase(
        &self,
        component: &CreateRequest,
        entry: &drasi_plugin_sdk::contracts::OwnedStateEntry,
    ) -> Result<()> {
        self.erase_markers(component, entry, &tiberius_connectors())
            .await
    }
}

impl Factory for MsSqlChangesFactory {
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let config = MsSqlSourceConfig::from_value(&request.request.configuration)?;
        coordinator::declare(
            request,
            declaration(
                &request.descriptor,
                &config,
                request.bound_persistence("source_progress"),
            ),
        )
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::source(MSSQL_CHANGES_KIND, &config::definition())
            .with_ports(MsSqlSource::ports())
            .with_capabilities(Capabilities {
                management: true,
                update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Restart],
                erases_owned_state: true,
                owned_state_inventory: true,
                // Outputs carry source replay progress, not a producer identity of their
                // own (Host admission, when bound, publishes under its durable identity).
                services: HostServices {
                    source_progress: true,
                    bootstrap_coordination: true,
                    activation_credentials: true,
                    credentials: true,
                    ..HostServices::default()
                },
                ..Capabilities::default()
            })
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
            )
            .with_kind_capabilities(kind_capabilities())
    }
    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::definition()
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
        let mut source = self.create_source(request, &progress, tiberius_connectors())?;
        if let Some(credentials) = services.credentials {
            source = source.with_credential_renewal(Arc::new(credentials));
        }
        Ok(Component::Source(Box::new(source)).into())
    }
    fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
        Some(self)
    }
    fn bootstrap_coordination(&self) -> Option<&dyn SourceBootstrapCoordination> {
        Some(self)
    }
    fn owned_state_inventory(&self) -> Option<&dyn drasi_plugin_sdk::OwnedStateInventory> {
        Some(self)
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
        assert!(metadata.capabilities.services.credentials);
        assert!(MsSqlChangesFactory.activation_credentials().is_some());
        let details = MsSqlChangesFactory.configuration().details();
        details.validate_schema(&metadata.configuration)?;
        Ok(())
    }

    /// The source's progress is its owner's cursor, so it provides
    /// `persistence` and a restartable output exactly when the bound owner
    /// is persistent, and otherwise starts after its subscribers; it accepts
    /// either binding, and outputs carry no producer identity. Owned barrier
    /// markers require stable component IDs. Together the variants make
    /// every claim of the kind's lists.
    #[test]
    fn declaration_follows_the_bound_progress_and_the_barrier_table() -> Result<()> {
        use drasi_plugin_sdk::contracts::{
            check_dependency, Capability, Claim, InstanceClaims, PortId, Site,
        };
        use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};
        let id = drasi_plugin_sdk::contracts::ComponentId::generate();
        let metadata = MsSqlChangesFactory.metadata();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())?;
        let descriptor = metadata.descriptor(id.clone())?;
        let out = PortId::try_new("out")?;
        let persistent = InstanceClaims::new()
            .providing(Claim::component(Capability::Persistence))
            .providing(Claim::output(Capability::RestartableOutput, out.clone()));
        let barrier = Claim::component(Capability::StableComponentIds);
        let mut all = Vec::new();
        for (bound, barrier_table, expected, starts_after_subscribers) in [
            (Some(true), false, persistent.clone(), false),
            (Some(false), false, InstanceClaims::new(), true),
            (None, false, InstanceClaims::new(), true),
            (
                Some(true),
                true,
                persistent.clone().requiring(barrier.clone()),
                false,
            ),
            (
                None,
                true,
                InstanceClaims::new().requiring(barrier.clone()),
                true,
            ),
        ] {
            let mut configuration = serde_json::json!({"stream": "s/out", "database": "d", "user": "u", "password": "p"});
            if barrier_table {
                configuration["barrierTable"] = serde_json::json!("drasi.Barrier");
            }
            let request = DeclareRequest {
                request: drasi_plugin_sdk::testing::create_request(
                    &MsSqlChangesFactory,
                    &id,
                    configuration,
                ),
                descriptor: descriptor.clone(),
                bound: bound
                    .map(|persistent| {
                        let claims = if persistent {
                            vec![Claim::component(Capability::Persistence)]
                        } else {
                            Vec::new()
                        };
                        ("source_progress".to_owned(), claims)
                    })
                    .into_iter()
                    .collect(),
                unresolved: Vec::new(),
            };
            let DeclareResponse::Declared(declared) =
                drasi_plugin_sdk::checked_declaration(&MsSqlChangesFactory, &metadata, &request)?
            else {
                anyhow::bail!("refused");
            };
            let claims = declared.claims().with_laws();
            assert_eq!(claims, expected.with_laws(), "{bound:?} {barrier_table}");
            assert_eq!(
                declared.relations.starts_after_subscribers,
                starts_after_subscribers
            );
            assert!(declared.relations.coordination.is_some());
            assert_eq!(claims.output_identity(&out), None);
            for resource in [vec![Claim::component(Capability::Persistence)], Vec::new()] {
                assert!(check_dependency(&claims, "source_progress", &resource).is_ok());
            }
            all.push(claims);
        }
        let lists = metadata.kind_capabilities.with_laws();
        for claim in lists.provides.iter().chain(&lists.may_provide) {
            let claim = match claim.site {
                Site::AnyOutput => Claim::output(claim.capability, out.clone()),
                _ => claim.clone(),
            };
            assert!(
                all.iter().any(|claims| claims.provides.contains(&claim)),
                "{claim}"
            );
        }
        for claim in lists.requires.iter().chain(&lists.may_require) {
            assert!(
                all.iter().any(|claims| claims.requires.contains(claim)),
                "{claim}"
            );
        }
        Ok(())
    }

    /// A secret's value, written or as a placeholder, never enters a
    /// fingerprint; the factory's own rules refuse at their setting.
    #[test]
    fn secrets_never_change_a_fingerprint_and_refusals_name_their_setting() -> Result<()> {
        use drasi_plugin_sdk::wire::{DeclareRequest, DeclareResponse};
        let id = drasi_plugin_sdk::contracts::ComponentId::generate();
        let metadata = MsSqlChangesFactory.metadata();
        let declare = |extra: serde_json::Value, unresolved: &[&str]| -> Result<DeclareResponse> {
            let mut configuration =
                serde_json::json!({"stream": "s/out", "database": "d", "user": "u"});
            for (key, value) in extra.as_object().into_iter().flatten() {
                configuration[key] = value.clone();
            }
            let request = DeclareRequest {
                request: drasi_plugin_sdk::testing::create_request(
                    &MsSqlChangesFactory,
                    &id,
                    configuration,
                ),
                descriptor: metadata.descriptor(id.clone())?,
                bound: Default::default(),
                unresolved: unresolved.iter().map(|place| (*place).to_owned()).collect(),
            };
            drasi_plugin_sdk::checked_declaration(&MsSqlChangesFactory, &metadata, &request)
        };
        let fingerprints = |password: &str, unresolved: &[&str]| -> Result<_> {
            match declare(serde_json::json!({"password": password}), unresolved)? {
                DeclareResponse::Declared(declared) => Ok(declared.fingerprints),
                DeclareResponse::Refused(refusal) => anyhow::bail!("{refusal}"),
            }
        };
        let one = fingerprints("first", &[])?;
        assert_eq!(one, fingerprints("first", &[])?);
        assert_eq!(one, fingerprints("second", &[])?);
        assert_eq!(one, fingerprints("${secret:sql-password}", &["/password"])?);
        for (extra, field) in [
            (serde_json::json!({"maxRows": 0}), "maxRows"),
            (serde_json::json!({"serverTimeZone": ""}), "serverTimeZone"),
            (
                serde_json::json!({"barrierTable": "dbo.Items", "tables": ["dbo.Items"]}),
                "barrierTable",
            ),
            (
                serde_json::json!({"tables": ["dbo.Items", "dbo.Items"]}),
                "tables",
            ),
        ] {
            let DeclareResponse::Refused(refusal) = declare(extra.clone(), &[])? else {
                anyhow::bail!("{extra} was declared");
            };
            assert_eq!(refusal.field.as_deref(), Some(field), "{extra}: {refusal}");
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
    fn the_sdk_change_matrix_agrees_with_the_classification() -> Result<()> {
        let suite = drasi_plugin_sdk::testing::SourceConformance::new(
            &MsSqlChangesFactory,
            "585da1dd-2d7d-5cec-bcf7-e84ac13a88f8",
        )?;
        let base = serde_json::json!({"stream": "items/out", "database": "app", "user": "drasi", "password": "p"});
        let cases: Vec<_> = management::tests_cases()
            .into_iter()
            .map(|(field, value, boundary)| {
                use drasi_plugin_sdk::contracts::FingerprintChange;
                use drasi_plugin_sdk::lifecycle::UpdateBoundary;
                let mut proposed = base.clone();
                proposed[field] = value;
                // In place changes no fingerprint, a restart only the
                // runtime one, an unsupported change the state one; the
                // derived stream and a secret's value enter none.
                let class = match (field, boundary) {
                    ("stream" | "password", _) | (_, Some(UpdateBoundary::Pause)) => {
                        FingerprintChange::None
                    }
                    (_, Some(UpdateBoundary::Stop)) => FingerprintChange::Runtime,
                    (_, _) => FingerprintChange::State,
                };
                (proposed, Some(class))
            })
            .collect();
        suite.change_matrix(&base, &cases)
    }
}
