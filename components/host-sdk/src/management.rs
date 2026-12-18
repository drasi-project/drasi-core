// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Resource entries for integrated DrasiLib management. [`HostManagementResources`]
//! resolves the shared [`ResourceEntry`] kinds into live resources. Library
//! loading and factory registration use PluginRegistry; no second component
//! registry exists.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::resources::QosRecovery;
use drasi_lib::{
    graph::*,
    management::{ManagementResourceResolver, UnsupportedResourceEntry},
};

mod memory;
mod plugin_services;
mod providers;
mod references;
mod time_merge;
pub use drasi_contracts::resources::{
    DeliveryReaction as DeliveryReactionConfig, OutputSnapshotSelector,
    OutputSnapshots as OutputSnapshotsConfig, ProviderReference, ProviderSelector,
    QosRecovery as QosRecoveryConfig, SharedQos as SharedQosConfig,
    SourceTimeMergeStorage as SourceTimeMergeStorageConfig,
};
use providers::ProviderInstance;
pub use providers::{ApplicationProvider, ENVIRONMENT_RESOLVER};
pub use references::ConfigurationReferences;
pub use time_merge::{source_time_merge_storage, HOST_SOURCE_TIME_MERGE_STORAGE};

/// The dependency roles of `dependencies`.
fn dependency_roles(
    dependencies: &BTreeMap<ResourceId, ResourceHandle>,
) -> BTreeMap<ResourceId, ResourcePurpose> {
    dependencies
        .iter()
        .map(|(id, handle)| (id.clone(), handle.purpose()))
        .collect()
}

/// A `sharedQos` entry's replay options, checked against its declaration.
fn validate_shared_qos(
    config: &SharedQosConfig,
    specification: &ResourceSpecification,
) -> Result<ReplayOptions> {
    anyhow::ensure!(
        specification.purpose == ResourcePurpose::State
            && specification.ownership == ResourceOwnership::Graph,
        "shared QoS requires a graph-owned declaration of state kept in a store (purpose State)"
    );
    let QosRecovery::Replay { receipt_capacity } = &config.recovery else {
        anyhow::bail!("shared QoS requires output replay, not client admission");
    };
    let replay = ReplayOptions {
        receipt_capacity: *receipt_capacity,
    };
    QosRecoveryOptions::Replay(replay.clone())
        .validate(&QosChannelDefinition::from(&config.channel))?;
    Ok(replay)
}

/// A journal constructed from the actual declared group, never another open
/// of its backing storage. The graph retains that group until journal cleanup
/// ends.
async fn resolve_shared_qos(
    config: &SharedQosConfig,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    factories: &FactoryRegistry,
) -> Result<ResourceHandle> {
    let replay = validate_shared_qos(config, specification)?;
    anyhow::ensure!(
        dependencies.len() == 1,
        "shared QoS requires exactly its declared storage group"
    );
    let resource = dependencies
        .values()
        .next()
        .context("shared QoS storage dependency is unavailable")?;
    anyhow::ensure!(
        resource.purpose() == ResourcePurpose::StateStore,
        "shared QoS storage dependency has the wrong role"
    );
    let provider = resource.get::<QueryStateStoreResource>()?;
    let group = provider
        .0
        .transaction_group()
        .context("shared QoS requires an actual shared transaction group")?;
    Ok(QosChannel::shared(
        QosChannelDefinition::from(&config.channel),
        group,
        specification.id.as_str(),
        factories.envelope_codec(config.channel.entry_byte_limit())?,
        replay,
    )
    .await?
    .resource())
}

/// Delivery runner options of a `deliveryReaction` entry: its ledger
/// survives a process restart.
fn delivery_options(config: &DeliveryReactionConfig) -> DeliveryOptions {
    DeliveryOptions {
        scope: RecoveryScope::Failure(drasi_core::interface::FailureMode::ProcessRestart),
        max_streams: config.max_streams,
        receipts_per_stream: config.receipts_per_stream,
    }
}

/// A `deliveryReaction` entry needs a graph-owned state-store declaration
/// and exactly one state-store dependency.
fn validate_delivery_reaction(
    config: &DeliveryReactionConfig,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourcePurpose>,
) -> Result<()> {
    anyhow::ensure!(
        specification.purpose == ResourcePurpose::StateStore
            && specification.ownership == ResourceOwnership::Graph,
        "delivery reaction requires a graph-owned state-store declaration"
    );
    delivery_options(config).validate()?;
    anyhow::ensure!(
        dependencies.len() == 1
            && dependencies
                .values()
                .all(|purpose| *purpose == ResourcePurpose::StateStore),
        "delivery reaction requires exactly one state-store dependency"
    );
    Ok(())
}

/// Delivery tracking over the entry's declared provider dependency, with
/// what that store provides.
fn resolve_delivery_reaction(
    config: &DeliveryReactionConfig,
    instance: &str,
    graph: &str,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<ResourceHandle> {
    validate_delivery_reaction(config, specification, &dependency_roles(dependencies))?;
    let dependency = dependencies
        .values()
        .next()
        .context("missing delivery reaction state store")?;
    let provider = dependency.get::<QueryStateStoreResource>()?.0.clone();
    anyhow::ensure!(
        provider.transaction_group().is_none(),
        "delivery reaction requires its own progress transaction, not a producer's shared group"
    );
    // The tracking keeps its progress in the store, so it provides what the
    // store provides.
    let claims = dependency.claims().to_vec();
    Ok(ResourceHandle::new(
        ResourcePurpose::StateStore,
        Arc::new(drasi_lib::graph::DeliveryReactionResource {
            provider: plugin_services::delivery_reaction_provider(instance, graph, provider),
            options: delivery_options(config),
        }),
    )
    .with_claims(claims))
}

/// An entry built over its component's store: a declaration of `role` whose
/// only dependency is that store, of purpose `StateStore`.
fn validate_store_entry(
    kind: &str,
    purpose: ResourcePurpose,
    specification: &ResourceSpecification,
    dependencies: &BTreeMap<ResourceId, ResourcePurpose>,
) -> Result<()> {
    anyhow::ensure!(
        specification.purpose == purpose,
        "a `{kind}` entry requires a {purpose:?} resource declaration"
    );
    anyhow::ensure!(
        dependencies.len() == 1
            && dependencies
                .values()
                .all(|purpose| *purpose == ResourcePurpose::StateStore),
        "a `{kind}` entry requires exactly one state store dependency"
    );
    Ok(())
}

/// The store handle of an entry built over its component's store.
fn store_dependency<'a>(
    kind: &str,
    purpose: ResourcePurpose,
    specification: &ResourceSpecification,
    dependencies: &'a BTreeMap<ResourceId, ResourceHandle>,
) -> Result<&'a ResourceHandle> {
    validate_store_entry(
        kind,
        purpose,
        specification,
        &dependency_roles(dependencies),
    )?;
    dependencies
        .values()
        .next()
        .with_context(|| format!("the `{kind}` store dependency is unavailable"))
}

/// A journal (`qos` or `retainedHistory`) is stored in a named host index
/// provider or in its single store dependency when durable, and has no
/// storage when volatile.
fn validate_journal_storage(
    kind: &str,
    durable: bool,
    named: bool,
    dependencies: &BTreeMap<ResourceId, ResourcePurpose>,
) -> Result<()> {
    if !durable {
        anyhow::ensure!(
            !named && dependencies.is_empty(),
            "a volatile `{kind}` entry must not declare durable storage"
        );
    } else if named {
        anyhow::ensure!(
            dependencies.is_empty(),
            "a `{kind}` entry stored in a host state store takes no resource dependencies"
        );
    } else {
        anyhow::ensure!(
            dependencies.len() == 1
                && dependencies
                    .values()
                    .all(|purpose| *purpose == ResourcePurpose::StateStore),
            "a durable `{kind}` entry requires a host state store or exactly one state store dependency"
        );
    }
    Ok(())
}

/// The state store of a journal's single store dependency. A durable journal
/// is kept in the store's indexes, so the store must provide `indexedState`.
fn store_provider(
    dependencies: &BTreeMap<ResourceId, ResourceHandle>,
) -> Result<Arc<dyn drasi_core::graph::StateStore>> {
    let store = dependencies
        .values()
        .next()
        .context("the journal's store dependency is unavailable")?;
    require_indexed_state(store.claims())?;
    Ok(store.get::<QueryStateStoreResource>()?.0.clone())
}

fn require_indexed_state(claims: &[drasi_lib::graph::Claim]) -> Result<()> {
    anyhow::ensure!(
        claims
            .iter()
            .any(|claim| claim.capability == drasi_lib::graph::Capability::IndexedState),
        "indexed storage requires `indexedState` of its store [M1.h], which does not provide it"
    );
    Ok(())
}

fn retention_policy(retention: drasi_contracts::resources::QosRetention) -> RetentionPolicy {
    match retention {
        drasi_contracts::resources::QosRetention::Backpressure => RetentionPolicy::Backpressure,
        drasi_contracts::resources::QosRetention::PruneOldest => RetentionPolicy::PruneOldest,
    }
}

/// A registry of the source middleware kinds this build links: every kind
/// `drasi-middleware` is compiled with. Cargo unifies features across the
/// build, so a program that links the query plugin with its default
/// `middleware-*` features gets the same kinds as the plugin's own
/// `default_middleware_registry`. Middleware factories cannot cross the
/// plugin ABI, so a dynamically loaded plugin's kinds are not included.
pub fn linked_middleware_registry() -> Arc<drasi_core::middleware::MiddlewareTypeRegistry> {
    let mut registry = drasi_core::middleware::MiddlewareTypeRegistry::new();
    for factory in drasi_middleware::source_middleware_factories() {
        registry.register(factory);
    }
    Arc::new(registry)
}

/// Standard host-owned resource entries, including provider entries resolved
/// from the plugin registry's provider factories. Supply a custom
/// ManagementResourceResolver for other entry kinds; backend implementation
/// dependencies do not belong in drasi-lib.
///
/// Named host instances of providers (secret stores, identity providers and
/// state stores) are constructed eagerly by [`Self::with_provider_instance`]
/// or supplied built by [`Self::with_application_provider`], and share one
/// namespace; entries name them as `"provider": "<name>"`.
pub struct HostManagementResources {
    middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    transactional: Arc<TransactionalContinuousModelRegistry>,
    factories: FactoryRegistry,
    providers: crate::plugins::ProviderRegistry,
    instances: BTreeMap<String, ProviderInstance>,
    storage_root: Option<std::path::PathBuf>,
}

impl HostManagementResources {
    pub fn new(
        registry: &crate::PluginRegistry,
        middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> Result<Self> {
        Ok(Self {
            transactional: registry.transactional_continuous_model_registry(middleware.clone())?,
            middleware,
            factories: registry.factory_registry()?,
            providers: registry.provider_registry()?,
            instances: BTreeMap::new(),
            storage_root: None,
        })
    }

    /// The directory under which file-backed state stores store data:
    /// `<root>/<instance name>` for a host instance and
    /// `<root>/<instance>/<graph>/<resource>` for a graph-owned provider.
    pub fn with_storage_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.storage_root = Some(root.into());
        self
    }

    fn check_instance_name(&self, name: &str) -> Result<()> {
        ResourceId::try_new(name)?;
        anyhow::ensure!(
            name != ENVIRONMENT_RESOLVER && !self.instances.contains_key(name),
            "duplicate provider instance {name}"
        );
        Ok(())
    }

    /// Construct the named host instance of a registered provider now. Its
    /// configuration may reference the reserved `environment` resolver
    /// (`env:NAME`, `env-json:NAME`) and, unless it is itself a secret store,
    /// secret stores registered earlier by name.
    pub async fn with_provider_instance(
        mut self,
        name: impl Into<String>,
        selector: ProviderSelector,
    ) -> Result<Self> {
        let name = name.into();
        self.check_instance_name(&name)?;
        let id = ResourceId::try_new(name.clone())?;
        let entry = providers::selector_entry(&selector, &self.providers)?;
        let role = entry.metadata().role;
        let mut resources = BTreeMap::from([(
            ResourceId::try_new(ENVIRONMENT_RESOLVER)?,
            providers::environment_handle(),
        )]);
        if role != crate::plugins::ResourceRole::SecretStore {
            for (other, instance) in &self.instances {
                if instance.role() == crate::plugins::ResourceRole::SecretStore {
                    resources.insert(
                        ResourceId::try_new(other.clone())?,
                        instance.handle(&BTreeMap::new(), false)?,
                    );
                }
            }
        }
        let storage_root = self.storage_root.as_ref().map(|root| root.join(&name));
        let instance = providers::construct(
            &selector,
            &self.providers,
            role,
            providers::provider_scope("host", None, id.as_str()),
            &resources,
            storage_root,
        )
        .await
        .with_context(|| format!("provider instance {name}"))?;
        self.instances.insert(name, instance);
        Ok(self)
    }

    /// Register a provider object the program built itself under `name`: the
    /// object of a store, secret store or identity provider declared
    /// `kind: application`. A `stateStore`, `secretStore` or `identityProvider`
    /// entry whose provider names it resolves to this object, which the host
    /// keeps owning: the graph never closes it.
    pub fn with_application_provider(
        mut self,
        name: impl Into<String>,
        provider: ApplicationProvider,
    ) -> Result<Self> {
        let name = name.into();
        self.check_instance_name(&name)?;
        let instance = ProviderInstance::application(provider)?;
        self.instances.insert(name, instance);
        Ok(self)
    }

    /// Register an external index implementation for durable QoS journal entries.
    pub fn with_state_store(
        self,
        name: impl Into<String>,
        provider: Arc<dyn drasi_core::graph::StateStore>,
    ) -> Result<Self> {
        self.register_indexes(name.into(), provider, None)
    }

    /// Register the actual implementation/configuration identity used by a host
    /// index entry. A `stateStore` entry can pin `implementation` and
    /// `configurationVersion`; mismatches fail resource construction without
    /// discarding the accepted declaration. Unversioned registrations remain
    /// supported but cannot satisfy a version-pinned entry.
    pub fn with_versioned_state_store(
        self,
        name: impl Into<String>,
        implementation: ImplementationIdentity,
        configuration_version: u32,
        provider: Arc<dyn drasi_core::graph::StateStore>,
    ) -> Result<Self> {
        implementation.validate()?;
        anyhow::ensure!(
            configuration_version > 0,
            "invalid state store configuration version"
        );
        self.register_indexes(
            name.into(),
            provider,
            Some((implementation, configuration_version)),
        )
    }

    fn register_indexes(
        mut self,
        name: String,
        provider: Arc<dyn drasi_core::graph::StateStore>,
        identity: Option<(ImplementationIdentity, u32)>,
    ) -> Result<Self> {
        self.check_instance_name(&name)
            .context("duplicate managed state store")?;
        self.instances
            .insert(name, ProviderInstance::of_state_store(identity, provider));
        Ok(self)
    }

    /// A named host state store, registered directly or constructed from
    /// a state store plugin by [`with_provider_instance`](Self::with_provider_instance).
    ///
    /// A host passes it to `DrasiLibBuilder::with_state_store` so DrasiLib
    /// queries can select it by name as their state store.
    pub fn state_store(&self, name: &str) -> Option<&Arc<dyn drasi_core::graph::StateStore>> {
        self.instances.get(name).and_then(ProviderInstance::indexes)
    }

    /// Pure validation of a provider entry against the declaration.
    fn validate_provider(
        &self,
        specification: &ResourceSpecification,
        role: crate::plugins::ResourceRole,
        provider: &ProviderReference,
        dependencies: &BTreeMap<ResourceId, ResourcePurpose>,
    ) -> Result<()> {
        providers::recipe_role(specification, role)?;
        match provider {
            ProviderReference::Instance(name) => {
                let instance = self
                    .instances
                    .get(name)
                    .with_context(|| format!("provider instance {name} is not registered"))?;
                anyhow::ensure!(
                    instance.role() == role,
                    "provider instance {name} is a {}, not a {}",
                    instance.role().words(),
                    role.words()
                );
                anyhow::ensure!(
                    dependencies.is_empty(),
                    "a host provider instance takes no resource dependencies"
                );
                Ok(())
            }
            ProviderReference::Factory(selector) => {
                anyhow::ensure!(
                    specification.ownership == ResourceOwnership::Graph,
                    "a provider factory entry requires a graph-owned declaration"
                );
                providers::validate_selector(selector, &self.providers, role, dependencies)
            }
        }
    }

    /// Resolve a provider entry: a host instance without cleanup, or a
    /// graph-owned provider closed with its resource.
    async fn resolve_provider(
        &self,
        scope: (&str, &str),
        specification: &ResourceSpecification,
        role: crate::plugins::ResourceRole,
        provider: &ProviderReference,
        context: &BTreeMap<String, String>,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        self.construct_provider(
            scope,
            specification,
            role,
            provider,
            context,
            dependencies,
            true,
        )
        .await
    }

    /// As [`Self::resolve_provider`]; a graph-owned provider's files go under
    /// the host's storage root only when `storage_root` is set.
    #[allow(clippy::too_many_arguments)]
    async fn construct_provider(
        &self,
        (instance, graph): (&str, &str),
        specification: &ResourceSpecification,
        role: crate::plugins::ResourceRole,
        provider: &ProviderReference,
        context: &BTreeMap<String, String>,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
        storage_root: bool,
    ) -> Result<ResourceHandle> {
        self.validate_provider(
            specification,
            role,
            provider,
            &dependency_roles(dependencies),
        )?;
        match provider {
            ProviderReference::Instance(name) => self
                .instances
                .get(name)
                .context("provider instance is not registered")?
                .handle(context, false),
            ProviderReference::Factory(selector) => {
                let storage_root =
                    self.storage_root
                        .as_ref()
                        .filter(|_| storage_root)
                        .map(|root| {
                            root.join(instance)
                                .join(graph)
                                .join(specification.id.as_str())
                        });
                providers::construct(
                    selector,
                    &self.providers,
                    role,
                    providers::provider_scope(instance, Some(graph), specification.id.as_str()),
                    dependencies,
                    storage_root,
                )
                .await?
                .handle(context, true)
            }
        }
    }

    /// Resolve an `indexes` entry.
    async fn resolve_indexes(
        &self,
        scope: (&str, &str),
        specification: &ResourceSpecification,
        entry: (
            &ProviderReference,
            Option<&ImplementationIdentity>,
            Option<u32>,
        ),
        own_location: bool,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        let (provider, implementation, configuration_version) = entry;
        let name = match provider {
            ProviderReference::Factory(_) => {
                anyhow::ensure!(
                    implementation.is_none() && configuration_version.is_none(),
                    "state store pins apply only to a host provider instance"
                );
                let handle = self
                    .construct_provider(
                        scope,
                        specification,
                        crate::plugins::ResourceRole::StateStore,
                        provider,
                        &BTreeMap::new(),
                        dependencies,
                        !own_location,
                    )
                    .await?;
                // A temporary store is removed at shutdown: whatever its
                // provider provides, it does not provide `persistence`.
                return Ok(if own_location {
                    let claims: Vec<_> = handle
                        .claims()
                        .iter()
                        .filter(|claim| {
                            claim.capability != drasi_lib::graph::Capability::Persistence
                        })
                        .cloned()
                        .collect();
                    handle.with_claims(claims)
                } else {
                    handle
                });
            }
            ProviderReference::Instance(name) => name,
        };
        anyhow::ensure!(
            dependencies.is_empty(),
            "a host provider instance takes no resource dependencies"
        );
        let instance = self
            .instances
            .get(name)
            .filter(|instance| instance.indexes().is_some())
            .context("managed state store is not registered")?;
        match (implementation, configuration_version) {
            (None, None) => {}
            (Some(implementation), Some(version)) if version > 0 => {
                anyhow::ensure!(
                    instance
                        .identity
                        .as_ref()
                        .is_some_and(|(actual, actual_version)| {
                            actual.name == implementation.name
                                && actual.version == implementation.version
                                && *actual_version == version
                        }),
                    "managed state store implementation or configuration version mismatch"
                );
            }
            _ => anyhow::bail!(
                "a version-pinned state store requires implementation and a positive configurationVersion"
            ),
        }
        instance.handle(&BTreeMap::new(), false)
    }

    /// Resolve a `qos` entry.
    async fn resolve_qos(
        &self,
        (instance, graph): (&str, &str),
        specification: &ResourceSpecification,
        channel: &drasi_contracts::resources::QosChannelSettings,
        provider: Option<&str>,
        recovery: Option<&QosRecovery>,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        anyhow::ensure!(
            specification.purpose == ResourcePurpose::State,
            "QoS entries require a declaration of state kept in a store (purpose State)"
        );
        anyhow::ensure!(
            specification.ownership == ResourceOwnership::Graph,
            "host-created QoS resources require graph ownership"
        );
        let definition = QosChannelDefinition::from(channel);
        let recovery = recovery
            .map(|recovery| QosRecoveryOptions::from_entry(recovery, instance, graph))
            .unwrap_or_default();
        recovery.validate(&definition)?;
        validate_journal_storage(
            "qos",
            definition.durable,
            provider.is_some(),
            &dependency_roles(dependencies),
        )?;
        let channel = if definition.durable {
            let indexes = match provider {
                Some(name) => self
                    .state_store(name)
                    .context("durable QoS requires a registered state store")?
                    .clone(),
                None => store_provider(dependencies)?,
            };
            anyhow::ensure!(
                !indexes.durability().is_volatile(),
                "durable QoS cannot use a volatile state store"
            );
            let scope = format!("qos/{}/{instance}/{graph}", instance.len());
            let component =
                drasi_lib::management::resource_owner_id(instance, graph, &specification.id)?;
            let indexes = indexes.create_indexes(&scope, &component).await?;
            QosChannel::persistent_with_recovery(
                definition,
                indexes,
                self.factories.envelope_codec(channel.entry_byte_limit())?,
                specification.id.as_str(),
                recovery,
            )
            .await?
        } else {
            QosChannel::volatile(definition)?
        };
        Ok(channel.resource())
    }

    /// Resolve a `retainedHistory` entry: an indexed journal in its store when
    /// durable, else a history in memory.
    async fn resolve_retained_history(
        &self,
        (instance, graph): (&str, &str),
        specification: &ResourceSpecification,
        (capacity, retention, durable): (std::num::NonZeroUsize, RetentionPolicy, bool),
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        anyhow::ensure!(
            specification.purpose == ResourcePurpose::State
                && specification.ownership == ResourceOwnership::Graph,
            "retained history requires a graph-owned declaration of state kept in a store (purpose State)"
        );
        validate_journal_storage(
            "retainedHistory",
            durable,
            false,
            &dependency_roles(dependencies),
        )?;
        let store: Arc<dyn RetainedEnvelopeStore> = if durable {
            let provider = store_provider(dependencies)?;
            anyhow::ensure!(
                !provider.durability().is_volatile(),
                "durable retained history cannot use a volatile state store"
            );
            let scope = format!("retained/{}/{instance}/{graph}", instance.len());
            let component =
                drasi_lib::management::resource_owner_id(instance, graph, &specification.id)?;
            let indexes = provider.create_indexes(&scope, &component).await?;
            Arc::new(IndexedEnvelopeStore::try_new(
                indexes,
                Arc::new(
                    self.factories
                        .envelope_codec(drasi_contracts::resources::DEFAULT_MAX_ENTRY_BYTES)?,
                ),
                specification.id.as_str(),
                capacity,
                retention,
            )?)
        } else {
            Arc::new(MemoryEnvelopeStore::new(capacity, retention))
        };
        let resource = Arc::new(RetainedStoreResource(store));
        Ok(ResourceHandle::new(ResourcePurpose::State, resource.clone()).with_cleanup(resource))
    }

    /// Resolve a `sharedStorage` entry.
    async fn resolve_shared_storage(
        &self,
        (instance, graph): (&str, &str),
        specification: &ResourceSpecification,
        provider: &str,
        component: &ComponentId,
    ) -> Result<ResourceHandle> {
        anyhow::ensure!(
            specification.purpose == ResourcePurpose::StateStore
                && specification.ownership == ResourceOwnership::Graph,
            "shared storage requires a graph-owned state-store declaration"
        );
        let registered = self
            .instances
            .get(provider)
            .filter(|registered| registered.indexes().is_some())
            .context("shared storage state store is not registered")?;
        require_indexed_state(&registered.claims)?;
        let provider = registered
            .indexes()
            .context("shared storage state store is not registered")?;
        let scope = format!("shared/{}/{instance}/{graph}", instance.len());
        let indexes = provider.create_indexes(&scope, component).await?;
        Ok(SharedStorageGroup::new(graph, component.clone(), indexes)?.resource())
    }

    /// Whether a previous entry can retain processing obligations, so its
    /// recovery domain is protected until retirement.
    fn persistent(&self, entry: &ResourceEntry) -> bool {
        match entry {
            ResourceEntry::StateStore {
                temporary: true, ..
            } => false,
            ResourceEntry::StateStore {
                provider: ProviderReference::Instance(provider),
                ..
            } => self
                .instances
                .get(provider)
                .is_none_or(ProviderInstance::may_retain_data),
            ResourceEntry::StateStore {
                provider: ProviderReference::Factory(selector),
                ..
            } => providers::selector_entry(selector, &self.providers).map_or(true, |entry| {
                let lists = &entry.metadata().kind_capabilities;
                lists
                    .provides
                    .iter()
                    .chain(&lists.may_provide)
                    .any(|claim| claim.capability == drasi_lib::graph::Capability::Persistence)
            }),
            ResourceEntry::SharedStorage { .. }
            | ResourceEntry::SharedQos(_)
            | ResourceEntry::DeliveryReaction(_)
            | ResourceEntry::SourceTimeMergeStorage(_) => true,
            ResourceEntry::Qos {
                channel, recovery, ..
            } => channel.durable || recovery.is_some(),
            ResourceEntry::RetainedHistory { durable, .. } => *durable,
            _ => false,
        }
    }
}

/// The provider of a `temporary` store: a provider factory that marks its
/// location setting (`x-drasi-location`), which DrasiLib fills with a private
/// directory when it constructs the store. `filled` requires that location;
/// otherwise a placeholder stands in for it, for validation before
/// construction.
fn temporary_provider(
    provider: &ProviderReference,
    registry: &crate::plugins::ProviderRegistry,
    filled: bool,
) -> Result<ProviderReference> {
    let ProviderReference::Factory(selector) = provider else {
        anyhow::bail!("a temporary store is built by a provider factory, not a host instance");
    };
    let entry = providers::selector_entry(selector, registry)?;
    let location = entry
        .metadata()
        .configuration
        .fields
        .iter()
        .find(|(_, field)| field.location)
        .map(|(name, _)| name.as_str())
        .with_context(|| {
            format!(
                "provider {} marks no location setting (x-drasi-location), so its store cannot be temporary",
                selector.kind
            )
        })?;
    let mut selector = selector.clone();
    match selector.configuration.get(location) {
        Some(drasi_lib::graph::ConfigurationValue::Literal(serde_json::Value::String(path)))
            if !path.is_empty() => {}
        _ if filled => anyhow::bail!(
            "the location `{location}` of a temporary store is filled by DrasiLib from the instance's temporary directory, and this entry has none"
        ),
        _ => {
            selector.configuration.insert(
                Arc::from(location),
                drasi_lib::graph::ConfigurationValue::Literal(serde_json::Value::from(".")),
            );
        }
    }
    Ok(ProviderReference::Factory(selector))
}

/// The `configuration` entry's resolver: environment values. A program that
/// binds this resolver itself may add literal secrets with
/// [`Self::with_secret`]; the stored `configuration` entry never carries one,
/// so secrets from a store come from a `secretStore` resource.
pub struct HostConfigurationResolver {
    local: BTreeMap<String, String>,
}

impl HostConfigurationResolver {
    pub fn new() -> Self {
        Self {
            local: BTreeMap::new(),
        }
    }

    /// Add a local secret to a resolver the program binds itself.
    pub fn with_secret(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.local.insert(name.into(), value.into());
        self
    }
}

impl Default for HostConfigurationResolver {
    fn default() -> Self {
        Self::new()
    }
}

/// A `sourceProgress` entry is a Checkpoint resource whose only dependency
/// is the owning query's index resource.
fn validate_source_progress(
    specification: &ResourceSpecification,
    indexes: &ResourceId,
    dependencies: &BTreeMap<ResourceId, ResourcePurpose>,
) -> Result<()> {
    anyhow::ensure!(
        specification.purpose == ResourcePurpose::Checkpoint,
        "source progress requires a Checkpoint resource declaration"
    );
    anyhow::ensure!(
        dependencies.len() == 1
            && dependencies.get(indexes) == Some(&ResourcePurpose::StateStore),
        "source progress must declare exactly its query's state store resource `{indexes}` as its dependency"
    );
    Ok(())
}

fn reference(key: &str) -> Result<(&str, &str)> {
    let (kind, name) = key
        .split_once(':')
        .context("expected env:NAME, env-json:NAME, secret:NAME or secret-json:NAME")?;
    anyhow::ensure!(
        matches!(kind, "env" | "env-json" | "secret" | "secret-json")
            && !name.is_empty()
            && !name.chars().any(char::is_control),
        "invalid configuration reference"
    );
    Ok((kind, name))
}

#[async_trait]
impl ConfigurationResolver for HostConfigurationResolver {
    fn validate_reference(&self, key: &str) -> Result<()> {
        reference(key).map(|_| ())
    }
    async fn resolve(&self, key: &str) -> Result<serde_json::Value> {
        let (kind, name) = reference(key)?;
        if kind.starts_with("env") {
            return self
                .resolve_optional(key)
                .await?
                .context("environment reference unavailable");
        }
        let value = self.local.get(name).cloned().with_context(|| {
            format!(
                "secret {name} is not available from the configuration resolver; resolve \
                 stored secrets through a secretStore resource"
            )
        })?;
        if kind.ends_with("-json") {
            serde_json::from_str(&value).context("configuration reference is not valid JSON")
        } else {
            Ok(value.into())
        }
    }
    /// Only environment values may be unset; secrets are always required.
    async fn resolve_optional(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let (kind, name) = reference(key)?;
        if kind.starts_with("env") {
            providers::environment_value(name, kind.ends_with("-json"))
        } else {
            self.resolve(key).await.map(Some)
        }
    }
}

/// The class of the change from one provider entry to another: that of
/// the fingerprints of a provider factory's configuration
/// (`ProviderFactoryMetadata::fingerprints`, over the values as stored, a
/// reference as written and a secret as a placeholder). An entry that names
/// another provider, factory, version or configuration version, another
/// host instance or other pins, or changes whether a store is temporary, is
/// a state change; an identity provider's changed `context` is a runtime
/// change.
fn provider_change(
    registry: &crate::plugins::ProviderRegistry,
    before: &ResourceEntry,
    after: &ResourceEntry,
) -> Result<drasi_lib::graph::FingerprintChange> {
    use drasi_lib::graph::FingerprintChange;
    let (before_provider, after_provider, floor) = match (before, after) {
        (
            ResourceEntry::SecretStore { provider: before },
            ResourceEntry::SecretStore { provider: after },
        ) => (before, after, FingerprintChange::None),
        (
            ResourceEntry::IdentityProvider {
                provider: before,
                context: before_context,
            },
            ResourceEntry::IdentityProvider {
                provider: after,
                context: after_context,
            },
        ) => (
            before,
            after,
            if before_context == after_context {
                FingerprintChange::None
            } else {
                FingerprintChange::Runtime
            },
        ),
        (
            ResourceEntry::StateStore {
                provider: before,
                implementation: before_implementation,
                configuration_version: before_version,
                temporary: before_temporary,
            },
            ResourceEntry::StateStore {
                provider: after,
                implementation: after_implementation,
                configuration_version: after_version,
                temporary: after_temporary,
            },
        ) => {
            if (before_implementation, before_version, before_temporary)
                != (after_implementation, after_version, after_temporary)
            {
                return Ok(FingerprintChange::State);
            }
            (before, after, FingerprintChange::None)
        }
        _ => return Ok(FingerprintChange::State),
    };
    let change = match (before_provider, after_provider) {
        (ProviderReference::Instance(before), ProviderReference::Instance(after))
            if before == after =>
        {
            FingerprintChange::None
        }
        (ProviderReference::Factory(before), ProviderReference::Factory(after))
            if (&before.kind, &before.version, before.configuration_version)
                == (&after.kind, &after.version, after.configuration_version) =>
        {
            let metadata = providers::selector_entry(after, registry)?.metadata();
            let fingerprints = |selector: &ProviderSelector| {
                let (values, unresolved) =
                    drasi_lib::graph::stored_configuration(&selector.configuration);
                let values = serde_json::Value::Object(
                    values
                        .into_iter()
                        .map(|(name, value)| (name.to_string(), value))
                        .collect(),
                );
                metadata.fingerprints(&values, &unresolved)
            };
            fingerprints(after).change_from(&fingerprints(before))
        }
        _ => FingerprintChange::State,
    };
    Ok(change.max(floor))
}

#[async_trait]
impl ManagementResourceResolver for HostManagementResources {
    /// The instances that hold a state store, with what each provides:
    /// application providers (`with_application_provider`) and provider
    /// instances the host built.
    fn application_stores(
        &self,
    ) -> std::collections::BTreeMap<String, Vec<drasi_lib::graph::Claim>> {
        self.instances
            .iter()
            .filter(|(_, instance)| instance.indexes().is_some())
            .map(|(name, instance)| (name.clone(), instance.claims.clone()))
            .collect()
    }

    /// A changed state store, secret store or identity provider entry is
    /// planned from the change of its fingerprints
    /// ([`drasi_lib::graph::resource_update_plan`], [`provider_change`]): it
    /// is built again and its users keep their state, unless a state store's
    /// state changed, which discards their data. The allow-list of current
    /// output readers holds no recoverable state, so a changed entry
    /// recreates it and its users keep their state.
    fn plan_update(
        &self,
        resource: &ResourceId,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> Result<ComponentUpdatePlan> {
        let entry = desired
            .resource_configurations
            .get(resource)
            .context("managed resource entry is unavailable")?;
        let before = previous.resource_configurations.get(resource);
        let keeps_data = match entry {
            ResourceEntry::OutputSnapshots(_) => {
                return Ok(ComponentUpdatePlan {
                    mode: ComponentUpdateMode::Recreate,
                    data: ComponentUpdateData::Preserve,
                })
            }
            ResourceEntry::SecretStore { .. } | ResourceEntry::IdentityProvider { .. } => false,
            ResourceEntry::StateStore { .. } => true,
            _ => anyhow::bail!("resource {resource} owner does not support live entry updates"),
        };
        let change = match before {
            Some(before) => provider_change(&self.providers, before, entry)?,
            None => drasi_lib::graph::FingerprintChange::None,
        };
        Ok(drasi_lib::graph::resource_update_plan(change, keeps_data))
    }

    /// Checks the resources built from entries. A resource without an entry
    /// is handed over already built by a process-local batch (a builder or
    /// `add_continuous_model` query's input queue, scheduling and
    /// middleware, or `create_components`): this resolver neither builds
    /// nor protects it.
    fn validate_transition(
        &self,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> Result<()> {
        for resource in &desired.resources {
            let Some(entry) = desired.resource_configurations.get(&resource.id) else {
                continue;
            };
            let dependencies = desired
                .resource_dependencies
                .get(&resource.id)
                .cloned()
                .unwrap_or_default();
            match entry {
                ResourceEntry::DeliveryReaction(config) => {
                    validate_delivery_reaction(config, resource, &dependencies)?
                }
                ResourceEntry::OutputSnapshots(config) => {
                    plugin_services::validate_output_snapshots(config, resource, &dependencies)?
                }
                ResourceEntry::SourceProgress { state_store, .. } => {
                    validate_source_progress(resource, state_store, &dependencies)?
                }
                ResourceEntry::Processing { .. } => validate_store_entry(
                    entry.kind_name(),
                    ResourcePurpose::State,
                    resource,
                    &dependencies,
                )?,
                ResourceEntry::SecretStore { provider } => self.validate_provider(
                    resource,
                    crate::plugins::ResourceRole::SecretStore,
                    provider,
                    &dependencies,
                )?,
                ResourceEntry::IdentityProvider { provider, context } => {
                    self.validate_provider(
                        resource,
                        crate::plugins::ResourceRole::IdentityProvider,
                        provider,
                        &dependencies,
                    )?;
                    drasi_plugin_sdk::CredentialRequest {
                        properties: context.clone(),
                    }
                    .validate()?;
                }
                ResourceEntry::StateStore {
                    provider,
                    implementation,
                    configuration_version,
                    temporary,
                } => {
                    let temporary_provider = temporary
                        .then(|| temporary_provider(provider, &self.providers, false))
                        .transpose()?;
                    let provider = temporary_provider.as_ref().unwrap_or(provider);
                    if let ProviderReference::Factory(_) = provider {
                        anyhow::ensure!(
                            implementation.is_none() && configuration_version.is_none(),
                            "state store pins apply only to a host provider instance"
                        );
                        self.validate_provider(
                            resource,
                            crate::plugins::ResourceRole::StateStore,
                            provider,
                            &dependencies,
                        )?
                    }
                }
                ResourceEntry::SourceTimeMergeStorage(config) => {
                    time_merge::validate(config, resource, &dependencies)?;
                    time_merge::validate_owner(config, &resource.id, desired)?;
                }
                ResourceEntry::Qos {
                    channel, provider, ..
                } => validate_journal_storage(
                    entry.kind_name(),
                    channel.durable,
                    provider.is_some(),
                    &dependencies,
                )?,
                ResourceEntry::RetainedHistory { durable, .. } => {
                    validate_journal_storage(entry.kind_name(), *durable, false, &dependencies)?
                }
                _ => {}
            }
        }
        let mut protected = Vec::new();
        for resource in &previous.resources {
            let Some(entry) = previous.resource_configurations.get(&resource.id) else {
                continue;
            };
            if self.persistent(entry) {
                protected.push(resource.id.clone());
            }
        }
        Ok(drasi_lib::management::validate_recovery_resource_changes(
            previous, desired, protected,
        )?)
    }

    async fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> Result<ResourceHandle> {
        self.resolve_with_dependencies(instance, graph, specification, entry, &BTreeMap::new())
            .await
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        let no_dependencies = || {
            anyhow::ensure!(
                dependencies.is_empty(),
                "a `{}` entry does not accept resource dependencies",
                entry.kind_name()
            );
            Ok(())
        };
        let resource = match entry {
            ResourceEntry::SharedQos(config) => {
                resolve_shared_qos(config, specification, dependencies, &self.factories).await?
            }
            ResourceEntry::DeliveryReaction(config) => {
                resolve_delivery_reaction(config, instance, graph, specification, dependencies)?
            }
            ResourceEntry::SourceTimeMergeStorage(config) => {
                time_merge::resolve(config, instance, graph, specification, dependencies)?
            }
            ResourceEntry::OutputSnapshots(config) => {
                plugin_services::resolve_output_snapshots(config, specification, dependencies)?
            }
            ResourceEntry::SourceProgress {
                component,
                state_store,
            } => {
                validate_source_progress(
                    specification,
                    state_store,
                    &dependency_roles(dependencies),
                )?;
                let claims = dependencies
                    .get(state_store)
                    .context("source progress state store dependency is unavailable")?
                    .claims()
                    .to_vec();
                ResourceHandle::new(
                    ResourcePurpose::Checkpoint,
                    Arc::new(QuerySourceProgressResource(Arc::new(
                        QuerySourceProgress::new(graph, component.clone())?,
                    ))),
                )
                .with_claims(claims)
            }
            ResourceEntry::Processing { publication } => {
                let store = store_dependency(
                    entry.kind_name(),
                    ResourcePurpose::State,
                    specification,
                    dependencies,
                )?;
                let provider = store.get::<QueryStateStoreResource>()?.0.clone();
                ResourceHandle::new(
                    ResourcePurpose::State,
                    Arc::new(
                        crate::plugins::PluginProcessingResource::new(provider)
                            .with_publication(*publication),
                    ),
                )
                .with_claims(store.claims().to_vec())
            }
            ResourceEntry::SecretStore { provider } => {
                self.resolve_provider(
                    (instance, graph),
                    specification,
                    crate::plugins::ResourceRole::SecretStore,
                    provider,
                    &BTreeMap::new(),
                    dependencies,
                )
                .await?
            }
            ResourceEntry::IdentityProvider { provider, context } => {
                self.resolve_provider(
                    (instance, graph),
                    specification,
                    crate::plugins::ResourceRole::IdentityProvider,
                    provider,
                    context,
                    dependencies,
                )
                .await?
            }
            ResourceEntry::StateStore {
                provider,
                implementation,
                configuration_version,
                temporary,
            } => {
                let temporary_provider = temporary
                    .then(|| temporary_provider(provider, &self.providers, true))
                    .transpose()?;
                // A temporary store's location is DrasiLib's own directory,
                // not one under the host's storage root.
                let own_location = temporary_provider.is_some();
                let provider = temporary_provider.as_ref().unwrap_or(provider);
                self.resolve_indexes(
                    (instance, graph),
                    specification,
                    (provider, implementation.as_ref(), *configuration_version),
                    own_location,
                    dependencies,
                )
                .await?
            }
            ResourceEntry::MemoryStateStore { enable_archive } => {
                no_dependencies()?;
                drasi_lib::graph::QueryStateStoreResource::handle(
                    ResourcePurpose::StateStore,
                    memory::provider(*enable_archive),
                )
            }
            ResourceEntry::SharedStorage {
                provider,
                component,
            } => {
                no_dependencies()?;
                self.resolve_shared_storage((instance, graph), specification, provider, component)
                    .await?
            }
            ResourceEntry::Middleware {} => {
                no_dependencies()?;
                ResourceHandle::new(
                    ResourcePurpose::Middleware,
                    Arc::new(QueryMiddlewareResource(self.middleware.clone())),
                )
            }
            ResourceEntry::TransactionalContinuousModels {} => {
                no_dependencies()?;
                ResourceHandle::new(
                    ResourcePurpose::Component,
                    Arc::new(TransactionalContinuousModelRegistryResource(
                        self.transactional.clone(),
                    )),
                )
            }
            ResourceEntry::Qos {
                channel,
                provider,
                recovery,
            } => {
                self.resolve_qos(
                    (instance, graph),
                    specification,
                    channel,
                    provider.as_deref(),
                    recovery.as_ref(),
                    dependencies,
                )
                .await?
            }
            ResourceEntry::RetainedHistory {
                capacity,
                retention,
                durable,
            } => {
                self.resolve_retained_history(
                    (instance, graph),
                    specification,
                    (*capacity, retention_policy(*retention), *durable),
                    dependencies,
                )
                .await?
            }
            ResourceEntry::Configuration {} => {
                no_dependencies()?;
                ResourceHandle::new(
                    ResourcePurpose::SecretStore,
                    Arc::new(ConfigurationResolverResource(Arc::new(
                        HostConfigurationResolver::new(),
                    ))),
                )
            }
            ResourceEntry::Inspection {}
            | ResourceEntry::ConfigurationJournal {}
            | ResourceEntry::Scheduling { .. }
            | ResourceEntry::Custom { .. } => {
                return Err(UnsupportedResourceEntry::new(entry).into())
            }
        };
        anyhow::ensure!(
            resource.purpose() == specification.purpose,
            "resource entry role differs from declaration"
        );
        Ok(resource)
    }
}

#[cfg(test)]
mod tests;
