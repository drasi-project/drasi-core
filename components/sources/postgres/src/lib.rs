// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! PostgreSQL logical-replication source.
//!
//! Two factories stream a pgoutput publication: whole commits
//! (`drasi.postgres/transactions`) and one envelope per row change
//! (`drasi.postgres/changes`). Each owns or borrows one replication slot,
//! pauses at transaction boundaries, reconnects after transport failures,
//! supports managed updates, and drops its managed slots on erasing removal.
//! The factories are [`PostgresTransactionsFactory`] and
//! [`PostgresChangesFactory`]; their paired bootstrap providers live in
//! `drasi-bootstrap-postgres` and are opened by the source's coordinator
//! ([`bootstrap`]).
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
pub mod bootstrap;
mod changes;
mod component;
pub mod config;
mod coordinator;
mod live;
mod management;
mod transactions;
mod worker;

use anyhow::{Context, Result};
use config::{Mode, PostgresSourceConfig};
use drasi_plugin_sdk::contracts::{
    Capability, Claim, ComponentUpdateMode, KindCapabilities, StreamId,
};
use drasi_plugin_sdk::contracts::{OwnedStateEntry, OwnedStateQuery};
use drasi_plugin_sdk::{
    contracts::InstanceDeclaration, lifecycle::Assessment, wire::CreateRequest,
    wire::DeclareRequest, wire::UpdateRequest, ActivationCredentialContext,
    ActivationCredentialEndpoint, Capabilities, Component, ControlSender, CreatedComponent,
    Factory, FactoryMetadata, HostServices, OwnedStateInventory, PluginDefinition,
    PluginSourceBootstrapCoordinator, ServiceBindings, SourceBootstrapCoordination,
    SourceBootstrapProgress, UpdatePlanner,
};
use std::sync::Arc;

pub use component::{
    kinds, PostgresChangesSource, PostgresKind, PostgresSource, PostgresTransactionsSource,
};
pub use drasi_postgres_common::{
    capture::{PostgresTransactionConfig, SlotIdentity, SlotOwnership, SlotScope},
    config::TlsMode,
};

/// The plugin identity: the package name.
pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME");
/// Factory kind of the whole-commit source.
pub const POSTGRES_TRANSACTIONS: &str = "drasi.postgres/transactions";
/// Factory kind of the row-change source.
pub const POSTGRES_CHANGES: &str = "drasi.postgres/changes";

/// Creates [`POSTGRES_TRANSACTIONS`] sources.
pub struct PostgresTransactionsFactory;
/// Creates [`POSTGRES_CHANGES`] sources.
pub struct PostgresChangesFactory;

/// Returns the plugin definition with both factories, linked statically or
/// exported by the dynamic library.
///
/// # Errors
///
/// Returns an error if the SDK refuses the definition.
pub fn plugin() -> Result<PluginDefinition> {
    PluginDefinition::new(
        PLUGIN_ID,
        env!("CARGO_PKG_VERSION"),
        vec![
            Arc::new(PostgresTransactionsFactory),
            Arc::new(PostgresChangesFactory),
        ],
        vec![drasi_plugin_sdk::contracts::GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());

fn metadata(mode: Mode) -> FactoryMetadata {
    let (implementation, ports) = match mode {
        Mode::Transactions => (POSTGRES_TRANSACTIONS, PostgresTransactionsSource::ports()),
        Mode::Changes => (POSTGRES_CHANGES, PostgresChangesSource::ports()),
    };
    FactoryMetadata::source(implementation, &config::definition(mode))
        .with_ports(ports)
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
                ..HostServices::default()
            },
            ..Capabilities::default()
        })
        .with_record_namespace(
            drasi_plugin_sdk::contracts::definition::RecordNamespace::ComponentId,
        )
        .with_kind_capabilities(kind_capabilities(mode))
}

/// The kind's lists ([`declaration`]): a whole-commit source always
/// resumes from its readers' committed progress, so it provides
/// `persistence` and a restartable output and requires `persistence` of its
/// progress; a row source does so when `persistent` or coordinated. Either
/// requires stable component IDs when it owns a managed slot, whose name is
/// derived from its ID.
pub fn kind_capabilities(mode: Mode) -> KindCapabilities {
    let lists =
        KindCapabilities::new().with_may_require(Claim::component(Capability::StableComponentIds));
    let restartable = [
        Claim::component(Capability::Persistence),
        Claim::any_output(Capability::RestartableOutput),
    ];
    let progress = Claim::slot(Capability::Persistence, PROGRESS_DEPENDENCY);
    match mode {
        Mode::Transactions => restartable
            .into_iter()
            .fold(lists, KindCapabilities::with_provides)
            .with_requires(progress),
        Mode::Changes => restartable
            .into_iter()
            .fold(lists, KindCapabilities::with_may_provide)
            .with_may_require(progress),
    }
}

/// Parses and validates a factory request for `mode`.
fn parse(mode: Mode, request: &CreateRequest) -> Result<(PostgresSourceConfig, String)> {
    metadata(mode)
        .configuration
        .validate(&request.configuration)?;
    let mut config = PostgresSourceConfig::from_value(mode, &request.configuration)?;
    let scope = request
        .scope
        .as_ref()
        .context("PostgreSQL sources require graph scope")?;
    config.settings.bind_instance(&scope.instance_id)?;
    Ok((config, scope.graph_id.clone()))
}

/// The managed slots of `scope`'s graph (`slots`, by source prefix) that
/// belong to no live source: each a prefix to drop, with its source when it
/// is a candidate DrasiLib named.
pub(crate) fn orphaned_slots(
    scope: &drasi_postgres_common::capture::SlotScope,
    slots: impl IntoIterator<Item = String>,
    query: &OwnedStateQuery,
) -> Vec<OwnedStateEntry> {
    let prefixes = |owners: &[drasi_plugin_sdk::contracts::ComponentId]| {
        owners
            .iter()
            .map(|owner| (SlotIdentity::derive(scope, owner).prefix, owner.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let live = prefixes(&query.live);
    let candidates = prefixes(&query.candidates);
    slots
        .into_iter()
        .filter(|prefix| !live.contains_key(prefix))
        .map(|prefix| OwnedStateEntry {
            owner: candidates.get(&prefix).cloned(),
            key: prefix,
        })
        .collect()
}

/// The live source's settings and the scope of its graph's managed slots.
fn slot_reach(
    mode: Mode,
    component: &CreateRequest,
) -> Result<(
    PostgresTransactionConfig,
    drasi_postgres_common::capture::SlotScope,
)> {
    let (config, graph) = parse(mode, component)?;
    let scope = config.settings.slot_scope(&graph)?;
    Ok((config.settings, scope))
}

/// Lists the managed slots of the live source's graph that belong to no live
/// source, on the database the live source's settings reach.
async fn list_slots(
    mode: Mode,
    component: &CreateRequest,
    query: &OwnedStateQuery,
) -> Result<Vec<OwnedStateEntry>> {
    let (settings, scope) = slot_reach(mode, component)?;
    let slots = drasi_postgres_common::capture::graph_slots(&settings, &scope).await?;
    Ok(orphaned_slots(&scope, slots.into_keys(), query))
}

/// Drops the slots of one orphaned source of the live source's graph, as
/// its erasing disposal would.
async fn erase_slots(mode: Mode, component: &CreateRequest, entry: &OwnedStateEntry) -> Result<()> {
    let (settings, scope) = slot_reach(mode, component)?;
    anyhow::ensure!(
        SlotIdentity::source_prefix(&scope, &format!("{}_{}", entry.key, "0".repeat(32)))
            .as_deref()
            == Some(entry.key.as_str()),
        "{} is not a managed slot prefix of this graph",
        entry.key
    );
    let dropped = drasi_postgres_common::capture::drop_slots(&settings, &entry.key).await?;
    if !dropped.is_empty() {
        log::info!("Pruned orphaned PostgreSQL slots {}", dropped.join(", "));
    }
    Ok(())
}

fn credential_context(mode: Mode, request: &CreateRequest) -> Result<ActivationCredentialContext> {
    let config = PostgresSourceConfig::from_value(mode, &request.configuration)?;
    ActivationCredentialContext::new(config.settings.host, config.settings.port)
}

fn declare(mode: Mode, request: &DeclareRequest) -> Result<InstanceDeclaration> {
    let config = PostgresSourceConfig::from_value(mode, &request.request.configuration)?;
    Ok(declaration(
        &request.descriptor,
        &config,
        request.bound_persistence(PROGRESS_DEPENDENCY),
    ))
}

/// Returns the declaration of the source `config` configures, whose
/// progress is bound to resources that provide `persistence` when
/// `progress` is `Some(true)`; direct (test) bindings of the same source
/// declare the same.
///
/// Outputs carry only source replay progress, kept in the progress bound to
/// the source, so they claim no producer identity. A source whose cursors
/// must survive a process restart ([`PostgresSourceConfig::recoverable`])
/// requires that progress to be persistent, so the graph refuses wiring it
/// to volatile progress before anything starts; it then provides
/// `persistence`, and its output is restartable: a reader that kept its
/// position resumes exactly after it. A managed slot is named after the
/// graph and the source's ID, so the source requires stable component IDs.
///
/// Relations: the coordination offer its paired providers must use (the
/// source owns their settings), and `startsAfterReaders` when its start
/// waits for its readers: a coordinated source starts from the slot its
/// paired provider hands over, and a row source whose progress is on no
/// persistent store starts once each subscriber has recovered its progress.
pub fn declaration(
    descriptor: &drasi_plugin_sdk::contracts::ComponentDescriptor,
    config: &PostgresSourceConfig,
    progress: Option<bool>,
) -> InstanceDeclaration {
    let recoverable = config.recoverable();
    let mut declaration =
        drasi_plugin_sdk::wire::progress_source_declaration(PROGRESS_DEPENDENCY, recoverable);
    if recoverable {
        declaration = declaration.providing_on_outputs(descriptor, Capability::RestartableOutput);
    }
    if config.settings.slot_ownership == SlotOwnership::Managed {
        declaration = declaration.requiring(Claim::component(Capability::StableComponentIds));
    }
    let mut relations = declaration.relations.clone();
    if let Some(offer) = bootstrap::offer(config.mode, config.coordinated_snapshot) {
        relations = relations.with_coordination(offer);
    }
    if config.coordinated_snapshot || (!recoverable && progress != Some(true)) {
        relations = relations.with_starts_after_readers();
    }
    declaration.with_relations(relations)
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
                Ok(Arc::new(coordinator::Coordinator::new(
                    request, $mode, config, progress,
                )?))
            }
        }
        #[async_trait::async_trait]
        impl OwnedStateInventory for $factory {
            async fn list(
                &self,
                component: &CreateRequest,
                query: &OwnedStateQuery,
            ) -> Result<Vec<OwnedStateEntry>> {
                list_slots($mode, component, query).await
            }
            async fn erase(
                &self,
                component: &CreateRequest,
                entry: &OwnedStateEntry,
            ) -> Result<()> {
                erase_slots($mode, component, entry).await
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
                Some(self)
            }
            fn owned_state_inventory(&self) -> Option<&dyn OwnedStateInventory> {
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

postgres_factory!(PostgresTransactionsFactory, Mode::Transactions);
postgres_factory!(PostgresChangesFactory, Mode::Changes);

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
    let source: Box<dyn drasi_plugin_sdk::PluginSource> = match mode {
        Mode::Transactions => Box::new(PostgresTransactionsSource::new(
            request.id.clone(),
            stream,
            config.settings,
            reader,
            config.coordinated_snapshot,
        )?),
        Mode::Changes => Box::new(PostgresChangesSource::new(
            request.id.clone(),
            stream,
            config.settings,
            reader,
            config.coordinated_snapshot,
            config.persistent,
        )?),
    };
    Ok(Component::Source(source).into())
}

#[cfg(test)]
mod tests {
    mod declaration;

    #[test]
    fn orphaned_slots_are_this_graphs_slots_of_no_live_source() -> Result<()> {
        use drasi_plugin_sdk::contracts::ComponentId;
        let scope = SlotScope::new("instance", "graph");
        let [live, candidate, unknown] = [(); 3].map(|_| ComponentId::generate());
        let prefix = |id: &ComponentId| SlotIdentity::derive(&scope, id).prefix;
        let query = OwnedStateQuery {
            live: vec![live.clone()],
            candidates: vec![candidate.clone()],
        };
        let mut found = orphaned_slots(
            &scope,
            [prefix(&live), prefix(&candidate), prefix(&unknown)],
            &query,
        );
        found.sort();
        let mut expected = vec![
            OwnedStateEntry {
                key: prefix(&candidate),
                owner: Some(candidate.clone()),
            },
            OwnedStateEntry {
                key: prefix(&unknown),
                owner: None,
            },
        ];
        expected.sort();
        assert_eq!(found, expected, "a live source's slots are never listed");
        Ok(())
    }

    #[test]
    fn the_inventory_reaches_only_with_an_instance_scope_and_this_graphs_prefixes() -> Result<()> {
        let request = |scope: Option<drasi_plugin_sdk::wire::Scope>| CreateRequest {
            id: drasi_plugin_sdk::contracts::ComponentId::generate(),
            implementation: metadata(Mode::Transactions).implementation,
            configuration_version: 1,
            configuration: serde_json::json!({
                "database": "db", "user": "u", "publication": "p", "stream": "source/out"
            }),
            scope,
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
        };
        assert!(slot_reach(Mode::Transactions, &request(None)).is_err());
        let (_, scope) = slot_reach(
            Mode::Transactions,
            &request(Some(drasi_plugin_sdk::wire::Scope {
                instance_id: "instance".into(),
                graph_id: "graph".into(),
                generation: 0,
            })),
        )?;
        assert_eq!(scope, SlotScope::new("instance", "graph"));
        let foreign = OwnedStateEntry {
            key: "drasi_0000000000_0000000000000".into(),
            owner: None,
        };
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let error = runtime
            .block_on(erase_slots(
                Mode::Transactions,
                &request(Some(drasi_plugin_sdk::wire::Scope {
                    instance_id: "instance".into(),
                    graph_id: "graph".into(),
                    generation: 0,
                })),
                &foreign,
            ))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("not a managed slot prefix of this graph"),
            "{error:#}"
        );
        assert!(metadata(Mode::Changes).capabilities.owned_state_inventory);
        Ok(())
    }

    use super::*;
    use drasi_plugin_sdk::__host::ExportedPlugin;
    use drasi_plugin_sdk::contracts::{ComponentRole, ImplementationIdentity};

    #[test]
    fn factory_metadata_constructs_without_database_io() -> Result<()> {
        ExportedPlugin::new(plugin()?)?;
        #[cfg(feature = "dynamic-plugin")]
        drasi_plugin_sdk::testing::exported_metadata(drasi_plugin_metadata)?;
        for (name, metadata, ports) in [
            (
                POSTGRES_TRANSACTIONS,
                PostgresTransactionsFactory.metadata(),
                PostgresTransactionsSource::ports(),
            ),
            (
                POSTGRES_CHANGES,
                PostgresChangesFactory.metadata(),
                PostgresChangesSource::ports(),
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
                drasi_plugin_sdk::contracts::PortDirection::Output
            );
            assert_eq!(
                metadata.ports[0].schema(),
                drasi_plugin_sdk::contracts::GraphChangeCodec::schema().descriptor()
            );
            assert!(metadata.configuration.fields["password"].secret);
            assert!(metadata.capabilities.management && metadata.capabilities.erases_owned_state);
            assert!(metadata.capabilities.services.source_progress, "{name}");
        }
        let transaction_id = drasi_plugin_sdk::contracts::ComponentId::generate();
        let transaction = PostgresTransactionsSource::describe(transaction_id.clone())?;
        assert_eq!(transaction.id(), &transaction_id);
        assert_eq!(
            transaction.ports(),
            PostgresTransactionsFactory.metadata().ports.as_slice()
        );
        let changes_id = drasi_plugin_sdk::contracts::ComponentId::generate();
        let changes = PostgresChangesSource::describe(changes_id.clone())?;
        assert_eq!(changes.id(), &changes_id);
        assert_eq!(
            changes.ports(),
            PostgresChangesFactory.metadata().ports.as_slice()
        );
        Ok(())
    }
}
