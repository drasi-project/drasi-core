// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Resource recipes for integrated DrasiLib management. Library loading and
//! factory registration use PluginRegistry; no second component registry exists.

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_lib::{graph::*, management::ManagementResourceResolver};
use serde::{Deserialize, Serialize};

mod durability;
mod plugin_services;
mod providers;
mod references;
mod time_merge;
pub use durability::SourceDurability;
pub use plugin_services::{OutputSnapshotSelector, OutputSnapshotsConfig};
use providers::{InstanceResource, ProviderInstance};
pub use providers::{ProviderReference, ProviderSelector, ENVIRONMENT_RESOLVER};
pub use references::ConfigurationReferences;
pub use time_merge::{SourceTimeMergeStorageConfig, HOST_SOURCE_TIME_MERGE_STORAGE};

fn managed_resource_component_id(
    instance: &str,
    graph: &str,
    resource: &ResourceId,
) -> Result<ComponentId> {
    let owner = ComponentId::try_new("4970a5d6-45f1-5a0f-906f-3f164bccdc71")?;
    Ok(ComponentId::derive_owned(
        &owner,
        &format!(
            "{}:{instance}:{}:{graph}:{}",
            instance.len(),
            graph.len(),
            resource.as_str()
        ),
    )?)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Recipe {
    MemoryIndexes,
    QueryCatalog {},
    SourceProgress {
        component: ComponentId,
        /// The owning query's index resource. The query commits its
        /// checkpoints there, so the progress resource declares exactly the
        /// durability that resource declares.
        indexes: ResourceId,
    },
    /// Index storage from a host instance (optionally pinned to its
    /// implementation and configuration version) or a graph-owned provider.
    Indexes {
        provider: ProviderReference,
        #[serde(default)]
        implementation: Option<ImplementationIdentity>,
        #[serde(default, rename = "configurationVersion")]
        configuration_version: Option<u32>,
    },
    /// A secret store bound as a configuration resolver for `secret:NAME`
    /// and `secret-json:NAME` references.
    SecretStore {
        provider: ProviderReference,
    },
    /// An identity provider. `context` is fixed by the operator and
    /// overrides properties components supply.
    Identity {
        provider: ProviderReference,
        #[serde(default)]
        context: BTreeMap<String, String>,
    },
    SharedStorage {
        provider: String,
        component: ComponentId,
    },
    SharedQos(SharedQosConfig),
    SourceTimeMergeStorage(SourceTimeMergeStorageConfig),
    DeliveryReaction(DeliveryReactionConfig),
    OutputSnapshots(OutputSnapshotsConfig),
    Middleware,
    TransactionalTransformers,
    Qos {
        definition: QosChannelDefinition,
        provider: Option<String>,
        recovery: Option<QosRecoveryConfig>,
    },
    Configuration {
        #[serde(default)]
        secrets: BTreeMap<String, String>,
    },
}

/// Host configuration cannot supply a different construction scope or graph.
/// These identities come from the actual owning instance during resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum QosRecoveryConfig {
    Admission {
        component: ComponentId,
        failure_scope: drasi_core::interface::FailureMode,
        max_producers: NonZeroUsize,
        receipts_per_producer: NonZeroUsize,
    },
    Replay {
        failure_scope: drasi_core::interface::FailureMode,
        receipt_capacity: NonZeroUsize,
    },
}

impl QosRecoveryConfig {
    pub fn options(&self, instance: &str, graph: &str) -> QosRecoveryOptions {
        match self {
            Self::Admission {
                component,
                failure_scope,
                max_producers,
                receipts_per_producer,
            } => QosRecoveryOptions::Admission(AdmissionOptions {
                construction_scope: instance.into(),
                graph_id: graph.into(),
                component_id: component.clone(),
                failure_scope: *failure_scope,
                max_producers: *max_producers,
                receipts_per_producer: *receipts_per_producer,
            }),
            Self::Replay {
                failure_scope,
                receipt_capacity,
            } => QosRecoveryOptions::Replay(ReplayOptions {
                failure_scope: *failure_scope,
                receipt_capacity: *receipt_capacity,
            }),
        }
    }
}

/// A journal constructed from the actual declared group, never another open of
/// its backing storage. The graph retains that group until journal cleanup ends.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedQosConfig {
    pub definition: QosChannelDefinition,
    pub recovery: QosRecoveryConfig,
}

impl SharedQosConfig {
    pub fn validate(&self, specification: &ResourceSpecification) -> Result<ReplayOptions> {
        anyhow::ensure!(
            specification.role == ResourceRole::StateStore
                && specification.ownership == ResourceOwnership::Graph,
            "shared QoS requires a graph-owned state-store declaration"
        );
        let QosRecoveryConfig::Replay {
            failure_scope,
            receipt_capacity,
        } = &self.recovery
        else {
            anyhow::bail!("shared QoS requires output replay, not client admission");
        };
        let replay = ReplayOptions {
            failure_scope: *failure_scope,
            receipt_capacity: *receipt_capacity,
        };
        QosRecoveryOptions::Replay(replay.clone()).validate(&self.definition)?;
        Ok(replay)
    }

    pub async fn resolve(
        &self,
        specification: &ResourceSpecification,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
        factories: &FactoryRegistry,
    ) -> Result<ResourceHandle> {
        let replay = self.validate(specification)?;
        anyhow::ensure!(
            dependencies.len() == 1,
            "shared QoS requires exactly its declared storage group"
        );
        let resource = dependencies
            .values()
            .next()
            .context("shared QoS storage dependency is unavailable")?;
        anyhow::ensure!(
            resource.role() == ResourceRole::IndexBackend,
            "shared QoS storage dependency has the wrong role"
        );
        let provider = resource.get::<QueryIndexProviderResource>()?;
        let group = provider
            .0
            .transaction_group()
            .context("shared QoS requires an actual shared transaction group")?;
        Ok(QosChannel::shared(
            self.definition.clone(),
            group,
            specification.id.as_str(),
            factories.envelope_codec(
                const { NonZeroUsize::new(64 * 1024 * 1024).expect("constant size") },
            )?,
            replay,
        )
        .await?
        .resource())
    }
}

/// Standard host-owned recipes, including provider recipes resolved from
/// the plugin registry's provider factories. Supply a custom
/// ManagementResourceResolver for other recipe kinds; backend implementation
/// dependencies do not belong in drasi-lib.
///
/// Named host instances of providers (secret stores, identity providers and
/// index providers) are constructed eagerly by [`Self::with_provider_instance`]
/// and share one namespace; recipes name them as `"provider": "<name>"`.
pub struct HostManagementResources {
    middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    transactional: Arc<TransactionalTransformerRegistry>,
    factories: FactoryRegistry,
    providers: crate::plugins::ProviderRegistry,
    instances: BTreeMap<String, ProviderInstance>,
    storage_root: Option<std::path::PathBuf>,
}

/// Delivery reaction settings; the actual provider is a declared graph dependency.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryReactionConfig {
    pub failure_scope: drasi_core::interface::FailureMode,
    pub max_streams: NonZeroUsize,
    pub receipts_per_stream: NonZeroUsize,
}
impl DeliveryReactionConfig {
    pub fn options(&self) -> DeliveryOptions {
        DeliveryOptions {
            scope: RecoveryScope::Failure(self.failure_scope),
            max_streams: self.max_streams,
            receipts_per_stream: self.receipts_per_stream,
        }
    }
    pub fn validate(&self, specification: &ResourceSpecification) -> Result<()> {
        anyhow::ensure!(
            specification.role == ResourceRole::IndexBackend
                && specification.ownership == ResourceOwnership::Graph,
            "delivery reaction requires a graph-owned index-backend declaration"
        );
        self.options().validate()
    }
    pub fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        self.validate_dependencies(
            specification,
            &dependencies
                .iter()
                .map(|(id, handle)| (id.clone(), handle.role()))
                .collect(),
        )?;
        let dependency = dependencies
            .values()
            .next()
            .context("missing delivery reaction indexes")?;
        let provider = dependency.get::<QueryIndexProviderResource>()?.0.clone();
        anyhow::ensure!(
            provider.transaction_group().is_none(),
            "delivery reaction requires its own progress transaction, not a producer's shared group"
        );
        Ok(ResourceHandle::new(
            ResourceRole::IndexBackend,
            Arc::new(drasi_lib::graph::DeliveryReactionResource {
                provider: plugin_services::delivery_reaction_provider(instance, graph, provider),
                options: self.options(),
            }),
        ))
    }
}

impl DeliveryReactionConfig {
    pub fn validate_dependencies(
        &self,
        specification: &ResourceSpecification,
        dependencies: &BTreeMap<ResourceId, ResourceRole>,
    ) -> Result<()> {
        self.validate(specification)?;
        anyhow::ensure!(
            dependencies.len() == 1
                && dependencies
                    .values()
                    .all(|role| *role == ResourceRole::IndexBackend),
            "delivery reaction requires exactly one index-provider dependency"
        );
        Ok(())
    }
}

impl HostManagementResources {
    pub fn new(
        registry: &crate::PluginRegistry,
        middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> Result<Self> {
        Ok(Self {
            transactional: registry.transactional_transformer_registry(middleware.clone())?,
            middleware,
            factories: registry.factory_registry()?,
            providers: registry.provider_registry()?,
            instances: BTreeMap::new(),
            storage_root: None,
        })
    }

    /// The directory under which file-backed index providers store data:
    /// `<root>/<instance name>` for a host instance and
    /// `<root>/<instance>/<graph>/<resource>` for a graph-owned provider.
    pub fn with_storage_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.storage_root = Some(root.into());
        self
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
        let id = ResourceId::try_new(name.clone())?;
        anyhow::ensure!(
            name != ENVIRONMENT_RESOLVER && !self.instances.contains_key(&name),
            "duplicate provider instance {name}"
        );
        let entry = selector.entry(&self.providers)?;
        let category = entry.metadata().category;
        let mut resources = BTreeMap::from([(
            ResourceId::try_new(ENVIRONMENT_RESOLVER)?,
            providers::environment_handle(),
        )]);
        if category != crate::plugins::ProviderCategory::SecretStore {
            for (other, instance) in &self.instances {
                if let InstanceResource::SecretStore(_) = &instance.resource {
                    resources.insert(
                        ResourceId::try_new(other.clone())?,
                        instance.handle(&BTreeMap::new(), false)?,
                    );
                }
            }
        }
        let storage_root = self.storage_root.as_ref().map(|root| root.join(&name));
        let instance = selector
            .construct(
                &self.providers,
                category,
                providers::provider_scope("host", None, id.as_str()),
                &resources,
                storage_root,
            )
            .await
            .with_context(|| format!("provider instance {name}"))?;
        self.instances.insert(name, instance);
        Ok(self)
    }

    /// Register an external index implementation for durable QoS journal recipes.
    pub fn with_index_provider(
        self,
        name: impl Into<String>,
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
    ) -> Result<Self> {
        self.register_indexes(name.into(), provider, None)
    }

    /// Register the actual implementation/configuration identity used by a host
    /// index recipe. An `indexes` recipe can pin `implementation` and
    /// `configurationVersion`; mismatches fail resource construction without
    /// discarding the accepted declaration. Unversioned registrations remain
    /// supported but cannot satisfy a version-pinned recipe.
    pub fn with_versioned_index_provider(
        self,
        name: impl Into<String>,
        implementation: ImplementationIdentity,
        configuration_version: u32,
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
    ) -> Result<Self> {
        implementation.validate()?;
        anyhow::ensure!(
            configuration_version > 0,
            "invalid index configuration version"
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
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
        identity: Option<(ImplementationIdentity, u32)>,
    ) -> Result<Self> {
        ResourceId::try_new(name.clone())?;
        anyhow::ensure!(
            name != ENVIRONMENT_RESOLVER && !self.instances.contains_key(&name),
            "duplicate managed index provider"
        );
        self.instances.insert(
            name,
            ProviderInstance {
                identity,
                resource: InstanceResource::Indexes {
                    provider,
                    volatile: false,
                },
            },
        );
        Ok(self)
    }

    /// A named host index provider, registered directly or constructed from
    /// an index provider plugin by [`with_provider_instance`](Self::with_provider_instance).
    ///
    /// A host passes it to `DrasiLibBuilder::with_index_provider` so DrasiLib
    /// queries can select it by name as their storage backend.
    pub fn index_provider(&self, name: &str) -> Option<&Arc<dyn drasi_core::graph::IndexProvider>> {
        self.instances.get(name).and_then(ProviderInstance::indexes)
    }

    /// Pure validation of a provider recipe against the declaration.
    fn validate_provider(
        &self,
        specification: &ResourceSpecification,
        category: crate::plugins::ProviderCategory,
        provider: &ProviderReference,
        dependencies: &BTreeMap<ResourceId, ResourceRole>,
    ) -> Result<()> {
        providers::recipe_category(specification, category)?;
        match provider {
            ProviderReference::Instance(name) => {
                let instance = self
                    .instances
                    .get(name)
                    .with_context(|| format!("provider instance {name} is not registered"))?;
                anyhow::ensure!(
                    instance.category() == category,
                    "provider instance {name} is a {} provider, not {category}",
                    instance.category()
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
                    "a provider factory recipe requires a graph-owned declaration"
                );
                selector.validate(&self.providers, category, dependencies)
            }
        }
    }

    /// Resolve a provider recipe: a host instance without cleanup, or a
    /// graph-owned provider closed with its resource.
    async fn resolve_provider(
        &self,
        (instance, graph): (&str, &str),
        specification: &ResourceSpecification,
        category: crate::plugins::ProviderCategory,
        provider: &ProviderReference,
        context: &BTreeMap<String, String>,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        self.validate_provider(
            specification,
            category,
            provider,
            &dependencies
                .iter()
                .map(|(id, handle)| (id.clone(), handle.role()))
                .collect(),
        )?;
        match provider {
            ProviderReference::Instance(name) => self
                .instances
                .get(name)
                .context("provider instance is not registered")?
                .handle(context, false),
            ProviderReference::Factory(selector) => {
                let storage_root = self.storage_root.as_ref().map(|root| {
                    root.join(instance)
                        .join(graph)
                        .join(specification.id.as_str())
                });
                selector
                    .construct(
                        &self.providers,
                        category,
                        providers::provider_scope(instance, Some(graph), specification.id.as_str()),
                        dependencies,
                        storage_root,
                    )
                    .await?
                    .handle(context, true)
            }
        }
    }
}

/// The `configuration` recipe: environment values and the recipe's own
/// literal `secrets`. Secrets from a store come from a `secretStore`
/// resource, never from this resolver.
pub struct HostConfigurationResolver {
    local: BTreeMap<String, String>,
}

impl HostConfigurationResolver {
    pub fn new() -> Self {
        Self {
            local: BTreeMap::new(),
        }
    }

    /// Add a local secret, as the `configuration` recipe's `secrets` map does.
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

/// A `sourceProgress` recipe is a Checkpoint resource whose only dependency
/// is the owning query's index resource.
fn validate_source_progress(
    specification: &ResourceSpecification,
    indexes: &ResourceId,
    dependencies: &BTreeMap<ResourceId, ResourceRole>,
) -> Result<()> {
    anyhow::ensure!(
        specification.role == ResourceRole::Checkpoint,
        "source progress requires a Checkpoint resource declaration"
    );
    anyhow::ensure!(
        dependencies.len() == 1
            && dependencies.get(indexes) == Some(&ResourceRole::IndexBackend),
        "source progress must declare exactly its query's IndexBackend resource `{indexes}` as its dependency"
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
                "secret {name} is not in the configuration recipe; resolve stored secrets \
                 through a secretStore resource"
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

#[async_trait]
impl ManagementResourceResolver for HostManagementResources {
    /// Secret-store and identity providers hold no recoverable state, so a
    /// changed recipe recreates the resource and its users keep their state.
    fn plan_update(
        &self,
        resource: &ResourceId,
        _previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> Result<ComponentUpdatePlan> {
        let configuration = desired
            .resource_configurations
            .get(resource)
            .context("managed resource recipe is unavailable")?;
        match serde_json::from_value(configuration.clone())? {
            Recipe::SecretStore { .. } | Recipe::Identity { .. } => Ok(ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data: ComponentUpdateData::Preserve,
            }),
            _ => anyhow::bail!("resource {resource} owner does not support live recipe updates"),
        }
    }

    fn validate_transition(
        &self,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> Result<()> {
        for resource in &desired.resources {
            let configuration = desired
                .resource_configurations
                .get(&resource.id)
                .context("managed resource recipe is unavailable")?;
            let dependencies = desired
                .resource_dependencies
                .get(&resource.id)
                .cloned()
                .unwrap_or_default();
            match serde_json::from_value(configuration.clone())? {
                Recipe::DeliveryReaction(config) => {
                    config.validate_dependencies(resource, &dependencies)?
                }
                Recipe::OutputSnapshots(config) => config.validate(resource, &dependencies)?,
                Recipe::SourceProgress { indexes, .. } => {
                    validate_source_progress(resource, &indexes, &dependencies)?
                }
                Recipe::SecretStore { provider } => self.validate_provider(
                    resource,
                    crate::plugins::ProviderCategory::SecretStore,
                    &provider,
                    &dependencies,
                )?,
                Recipe::Identity { provider, context } => {
                    self.validate_provider(
                        resource,
                        crate::plugins::ProviderCategory::Identity,
                        &provider,
                        &dependencies,
                    )?;
                    drasi_plugin_sdk::CredentialRequest {
                        properties: context,
                    }
                    .validate()?;
                }
                Recipe::Indexes {
                    provider: provider @ ProviderReference::Factory(_),
                    implementation,
                    configuration_version,
                } => {
                    anyhow::ensure!(
                        implementation.is_none() && configuration_version.is_none(),
                        "indexes pins apply only to a host provider instance"
                    );
                    self.validate_provider(
                        resource,
                        crate::plugins::ProviderCategory::Index,
                        &provider,
                        &dependencies,
                    )?
                }
                Recipe::SourceTimeMergeStorage(config) => {
                    config.validate(resource, &dependencies)?;
                    config.validate_owner(&resource.id, desired)?;
                }
                _ => {}
            }
        }
        let mut protected = Vec::new();
        for resource in &previous.resources {
            let configuration = previous
                .resource_configurations
                .get(&resource.id)
                .context("managed resource recipe is unavailable")?;
            let recipe: Recipe = serde_json::from_value(configuration.clone())?;
            let persistent = match recipe {
                Recipe::Indexes {
                    provider: ProviderReference::Instance(provider),
                    ..
                } => self
                    .instances
                    .get(&provider)
                    .is_none_or(ProviderInstance::persistent),
                Recipe::Indexes {
                    provider: ProviderReference::Factory(selector),
                    ..
                } => selector
                    .entry(&self.providers)
                    .map_or(true, |entry| !entry.metadata().volatile),
                Recipe::SharedStorage { .. }
                | Recipe::SharedQos(_)
                | Recipe::DeliveryReaction(_)
                | Recipe::SourceTimeMergeStorage(_) => true,
                Recipe::Qos {
                    provider, recovery, ..
                } => provider.is_some() || recovery.is_some(),
                _ => false,
            };
            if persistent {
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
        configuration: &serde_json::Value,
    ) -> Result<ResourceHandle> {
        self.resolve_with_dependencies(
            instance,
            graph,
            specification,
            configuration,
            &BTreeMap::new(),
        )
        .await
    }

    // INVARIANT: graph-owned indexes resolved separately; provider recipes resolved separately;
    // shared QoS resolved with dependencies; delivery reaction resolved with dependencies; time merge
    // storage resolved with dependencies; output snapshots resolved separately; source progress
    // resolved with dependencies
    #[allow(clippy::unreachable)]
    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        configuration: &serde_json::Value,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        let recipe: Recipe = serde_json::from_value(configuration.clone())
            .context("unsupported host resource recipe")?;
        if let Recipe::SharedQos(config) = recipe {
            return config
                .resolve(specification, dependencies, &self.factories)
                .await;
        }
        if let Recipe::DeliveryReaction(config) = recipe {
            return config.resolve(instance, graph, specification, dependencies);
        }
        if let Recipe::SourceTimeMergeStorage(config) = recipe {
            return config.resolve(instance, graph, specification, dependencies);
        }
        if let Recipe::OutputSnapshots(config) = recipe {
            return config.resolve(specification, dependencies);
        }
        if let Recipe::SourceProgress { component, indexes } = recipe {
            validate_source_progress(
                specification,
                &indexes,
                &dependencies
                    .iter()
                    .map(|(id, handle)| (id.clone(), handle.role()))
                    .collect(),
            )?;
            let capabilities = dependencies
                .get(&indexes)
                .context("source progress index dependency is unavailable")?
                .capabilities();
            return Ok(ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(Arc::new(
                    QuerySourceProgress::new(graph, component)?,
                ))),
            )
            .with_capabilities(capabilities));
        }
        match &recipe {
            Recipe::SecretStore { provider } => {
                return self
                    .resolve_provider(
                        (instance, graph),
                        specification,
                        crate::plugins::ProviderCategory::SecretStore,
                        provider,
                        &BTreeMap::new(),
                        dependencies,
                    )
                    .await;
            }
            Recipe::Identity { provider, context } => {
                return self
                    .resolve_provider(
                        (instance, graph),
                        specification,
                        crate::plugins::ProviderCategory::Identity,
                        provider,
                        context,
                        dependencies,
                    )
                    .await;
            }
            Recipe::Indexes {
                provider: provider @ ProviderReference::Factory(_),
                implementation,
                configuration_version,
            } => {
                anyhow::ensure!(
                    implementation.is_none() && configuration_version.is_none(),
                    "indexes pins apply only to a host provider instance"
                );
                return self
                    .resolve_provider(
                        (instance, graph),
                        specification,
                        crate::plugins::ProviderCategory::Index,
                        provider,
                        &BTreeMap::new(),
                        dependencies,
                    )
                    .await;
            }
            _ => {}
        }
        anyhow::ensure!(
            dependencies.is_empty(),
            "this host recipe does not accept resource dependencies"
        );
        let resource = match recipe {
            Recipe::MemoryIndexes => drasi_lib::graph::QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                Arc::new(drasi_core::graph::InMemoryIndexProvider),
            ),
            Recipe::QueryCatalog {} => ResourceHandle::new(
                ResourceRole::QueryCatalog,
                Arc::new(QueryResultsCatalog::new(graph)?),
            ),
            Recipe::Indexes {
                provider: ProviderReference::Instance(provider),
                implementation,
                configuration_version,
            } => {
                let entry = self
                    .instances
                    .get(&provider)
                    .filter(|entry| entry.indexes().is_some())
                    .context("managed index provider is not registered")?;
                match (implementation, configuration_version) {
                    (None, None) => {}
                    (Some(implementation), Some(version)) if version > 0 => {
                        anyhow::ensure!(
                            entry.identity.as_ref().is_some_and(|(actual, actual_version)| {
                                actual.name == implementation.name
                                    && actual.version == implementation.version
                                    && *actual_version == version
                            }),
                            "managed index provider implementation or configuration version mismatch"
                        );
                    }
                    _ => anyhow::bail!(
                        "version-pinned indexes require implementation and a positive configurationVersion"
                    ),
                }
                entry.handle(&BTreeMap::new(), false)?
            }
            Recipe::Indexes { .. } => unreachable!("graph-owned indexes resolved separately"),
            Recipe::SecretStore { .. } | Recipe::Identity { .. } => {
                unreachable!("provider recipes resolved separately")
            }
            Recipe::SharedStorage {
                provider,
                component,
            } => {
                anyhow::ensure!(
                    specification.role == ResourceRole::IndexBackend
                        && specification.ownership == ResourceOwnership::Graph,
                    "shared storage requires a graph-owned index-backend declaration"
                );
                let provider = self
                    .index_provider(&provider)
                    .context("shared storage index provider is not registered")?;
                let scope = format!("shared/{}/{instance}/{graph}", instance.len());
                let indexes = provider.create_indexes(&scope, &component).await?;
                SharedStorageGroup::new(graph, component, indexes)?.resource()
            }
            Recipe::SharedQos(_) => unreachable!("shared QoS resolved with dependencies"),
            Recipe::DeliveryReaction(_) => {
                unreachable!("delivery reaction resolved with dependencies")
            }
            Recipe::SourceTimeMergeStorage(_) => {
                unreachable!("time merge storage resolved with dependencies")
            }
            Recipe::OutputSnapshots(_) => {
                unreachable!("output snapshots resolved separately")
            }
            Recipe::SourceProgress { .. } => {
                unreachable!("source progress resolved with dependencies")
            }
            Recipe::Middleware => ResourceHandle::new(
                ResourceRole::Middleware,
                Arc::new(QueryMiddlewareResource(self.middleware.clone())),
            ),
            Recipe::TransactionalTransformers => ResourceHandle::new(
                ResourceRole::Component,
                Arc::new(TransactionalTransformerRegistryResource(
                    self.transactional.clone(),
                )),
            ),
            Recipe::Qos {
                definition,
                provider,
                recovery,
            } => {
                anyhow::ensure!(
                    specification.role == ResourceRole::StateStore,
                    "QoS recipes require the state-store resource role"
                );
                anyhow::ensure!(
                    specification.ownership == ResourceOwnership::Graph,
                    "host-created QoS resources require graph ownership"
                );
                let recovery = recovery
                    .map(|recovery| recovery.options(instance, graph))
                    .unwrap_or_default();
                recovery.validate(&definition)?;
                let channel = if definition.durable {
                    let provider = provider
                        .as_ref()
                        .and_then(|name| self.index_provider(name))
                        .context("durable QoS requires a registered index provider")?;
                    anyhow::ensure!(
                        !provider.is_volatile(),
                        "durable QoS cannot use volatile indexes"
                    );
                    let scope = format!("qos/{}/{instance}/{graph}", instance.len());
                    let component =
                        managed_resource_component_id(instance, graph, &specification.id)?;
                    let indexes = provider.create_indexes(&scope, &component).await?;
                    QosChannel::persistent_with_recovery(
                        definition,
                        indexes,
                        self.factories.envelope_codec(
                            const { NonZeroUsize::new(64 * 1024 * 1024).expect("constant size") },
                        )?,
                        specification.id.as_str(),
                        recovery,
                    )
                    .await?
                } else {
                    anyhow::ensure!(
                        provider.is_none(),
                        "volatile QoS must not declare durable storage"
                    );
                    QosChannel::volatile(definition)?
                };
                channel.resource()
            }
            Recipe::Configuration { secrets } => ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(
                    HostConfigurationResolver { local: secrets },
                ))),
            ),
        };
        anyhow::ensure!(
            resource.role() == specification.role,
            "resource recipe role differs from declaration"
        );
        Ok(resource)
    }
}

#[cfg(test)]
mod tests;
