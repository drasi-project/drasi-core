// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Resource recipes for integrated DrasiLib management. Library loading and
//! factory registration use PluginRegistry; no second component registry exists.

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_lib::{computation::v1::*, management::ManagementResourceResolver};
use serde::{Deserialize, Serialize};

mod durability;
mod native;
mod providers;
mod references;
mod time_merge;
pub use durability::SourceDurability;
pub use native::{ConsumerProgressConfig, NativeOutputSelector, NativeOutputSnapshotsConfig};
use providers::{InstanceResource, ProviderInstance};
pub use providers::{ProviderReference, ProviderSelector, ENVIRONMENT_RESOLVER};
pub use references::ConfigurationReferences;
pub use time_merge::SourceTimeMergeStorageConfig;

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
    NativeConsumer(NativeConsumerConfig),
    NativeOutputSnapshots(NativeOutputSnapshotsConfig),
    ConsumerProgress(ConsumerProgressConfig),
    Middleware,
    QueryMiddleware,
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
            factories
                .envelope_codec(NonZeroUsize::new(64 * 1024 * 1024).expect("constant size"))?,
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
    providers: crate::computation::ProviderRegistry,
    instances: BTreeMap<String, ProviderInstance>,
    storage_root: Option<std::path::PathBuf>,
}

/// Durable consumer settings; the actual provider is a declared graph dependency.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeConsumerConfig {
    pub failure_scope: drasi_core::interface::FailureMode,
    pub max_streams: NonZeroUsize,
    pub receipts_per_stream: NonZeroUsize,
}
impl NativeConsumerConfig {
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
            "native consumer requires a graph-owned index-backend declaration"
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
            .context("missing native consumer indexes")?;
        let provider = dependency.get::<QueryIndexProviderResource>()?.0.clone();
        anyhow::ensure!(
            provider.transaction_group().is_none(),
            "native consumer requires its own progress transaction, not a producer's shared group"
        );
        Ok(ResourceHandle::new(
            ResourceRole::IndexBackend,
            Arc::new(crate::computation::NativeConsumerResource {
                provider: native::consumer_provider(instance, graph, provider),
                options: self.options(),
            }),
        ))
    }
}

impl NativeConsumerConfig {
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
            "native consumer requires exactly one index-provider dependency"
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
            factories: registry.computation_factory_registry()?,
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
        if category != crate::computation::ProviderCategory::SecretStore {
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
        provider: Arc<dyn drasi_core::computation::ComputationIndexProvider>,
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
        provider: Arc<dyn drasi_core::computation::ComputationIndexProvider>,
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
        provider: Arc<dyn drasi_core::computation::ComputationIndexProvider>,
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
    pub fn index_provider(
        &self,
        name: &str,
    ) -> Option<&Arc<dyn drasi_core::computation::ComputationIndexProvider>> {
        self.instances.get(name).and_then(ProviderInstance::indexes)
    }

    /// Pure validation of a provider recipe against the declaration.
    fn validate_provider(
        &self,
        specification: &ResourceSpecification,
        category: crate::computation::ProviderCategory,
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
        category: crate::computation::ProviderCategory,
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
                Recipe::NativeConsumer(config) => {
                    config.validate_dependencies(resource, &dependencies)?
                }
                Recipe::NativeOutputSnapshots(config) => {
                    config.validate(resource, &dependencies)?
                }
                Recipe::ConsumerProgress(config) => config.validate(resource, &dependencies)?,
                Recipe::SourceProgress { indexes, .. } => {
                    validate_source_progress(resource, &indexes, &dependencies)?
                }
                Recipe::SecretStore { provider } => self.validate_provider(
                    resource,
                    crate::computation::ProviderCategory::SecretStore,
                    &provider,
                    &dependencies,
                )?,
                Recipe::Identity { provider, context } => {
                    self.validate_provider(
                        resource,
                        crate::computation::ProviderCategory::Identity,
                        &provider,
                        &dependencies,
                    )?;
                    drasi_computation_plugin_sdk::CredentialRequest {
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
                        crate::computation::ProviderCategory::Indexes,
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
                | Recipe::NativeConsumer(_)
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
        drasi_lib::management::validate_recovery_resource_changes(previous, desired, protected)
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
        if let Recipe::NativeConsumer(config) = recipe {
            return config.resolve(instance, graph, specification, dependencies);
        }
        if let Recipe::SourceTimeMergeStorage(config) = recipe {
            return config.resolve(instance, graph, specification, dependencies);
        }
        if let Recipe::NativeOutputSnapshots(config) = recipe {
            return config.resolve(specification, dependencies);
        }
        if let Recipe::ConsumerProgress(config) = recipe {
            return config.resolve(graph, specification, dependencies);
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
                        crate::computation::ProviderCategory::SecretStore,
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
                        crate::computation::ProviderCategory::Identity,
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
                        crate::computation::ProviderCategory::Indexes,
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
            Recipe::MemoryIndexes => {
                drasi_lib::computation::v1::QueryIndexProviderResource::handle(
                    ResourceRole::IndexBackend,
                    Arc::new(drasi_core::computation::InMemoryComputationProvider),
                )
            }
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
            Recipe::NativeConsumer(_) => unreachable!("native consumer resolved with dependencies"),
            Recipe::SourceTimeMergeStorage(_) => {
                unreachable!("time merge storage resolved with dependencies")
            }
            Recipe::NativeOutputSnapshots(_) => {
                unreachable!("native output snapshots resolved separately")
            }
            Recipe::ConsumerProgress(_) => {
                unreachable!("consumer progress resolved with dependencies")
            }
            Recipe::SourceProgress { .. } => {
                unreachable!("source progress resolved with dependencies")
            }
            Recipe::Middleware => ResourceHandle::new(
                ResourceRole::Middleware,
                Arc::new(MiddlewareRegistryResource(self.middleware.clone())),
            ),
            Recipe::QueryMiddleware => ResourceHandle::new(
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
                            NonZeroUsize::new(64 * 1024 * 1024).expect("constant size"),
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
mod tests {
    use super::*;
    use serde_json::json;

    fn component_id(value: u128) -> ComponentId {
        ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
    }

    #[test]
    fn persistent_recipes_stay_protected_without_live_handles_and_fast_recipes_remain_editable(
    ) -> Result<()> {
        let resolver = HostManagementResources::new(
            &crate::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        let definition = QosChannelDefinition {
            stream: StreamId::try_new("source/out")?,
            capacity: NonZeroUsize::new(4).expect("capacity"),
            durable: false,
            retention: RetentionPolicy::Backpressure,
            subscribers: BTreeMap::from([("sink".into(), SubscriptionStart::Earliest)]),
        };
        let query = component_id(46);
        for (recipe, role, protected) in [
            (
                json!({"kind":"memoryIndexes"}),
                ResourceRole::IndexBackend,
                false,
            ),
            (
                json!({"kind":"indexes","provider":"unavailable"}),
                ResourceRole::IndexBackend,
                true,
            ),
            (
                json!({"kind":"sharedStorage","provider":"unavailable","component":query.as_str()}),
                ResourceRole::IndexBackend,
                true,
            ),
            (
                json!({"kind":"qos","definition":definition}),
                ResourceRole::StateStore,
                false,
            ),
            (
                json!({"kind":"qos","definition":definition,"provider":"unavailable"}),
                ResourceRole::StateStore,
                true,
            ),
        ] {
            let mut previous = drasi_lib::management::DesiredInstance::default().topology;
            let id = ResourceId::try_new("resource")?;
            previous.resources.push(ResourceSpecification {
                id: id.clone(),
                role,
                ownership: ResourceOwnership::Graph,
                binding: "resource".into(),
            });
            previous.resource_configurations.insert(id, recipe);
            resolver.validate_transition(&previous, &previous)?;
            let result = resolver.validate_transition(
                &previous,
                &drasi_lib::management::DesiredInstance::default().topology,
            );
            if protected {
                assert!(result
                    .expect_err("retirement required")
                    .is::<drasi_lib::management::RecoveryTransitionRequired>());
            } else {
                result?;
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shared_recipes_require_actual_group_and_preserve_isolated_journal_identity(
    ) -> Result<()> {
        let directory = tempfile::tempdir()?;
        let resolver = HostManagementResources::new(
            &crate::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_index_provider(
            "disk",
            Arc::new(
                drasi_index_rocksdb::computation::RocksDbComputationProvider::new(
                    directory.path(),
                    drasi_index_rocksdb::RocksIndexOptions::new(
                        false,
                        false,
                        drasi_index_rocksdb::RocksDbMemoryBudget::from_total_budget_bytes(
                            32 << 20,
                        )?,
                    ),
                ),
            ),
        )?;
        let group = ResourceSpecification {
            id: ResourceId::try_new("group")?,
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Graph,
            binding: "group".into(),
        };
        let journal = ResourceSpecification {
            id: ResourceId::try_new("journal")?,
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: "journal".into(),
        };
        let query = component_id(46);
        let group_recipe =
            json!({"kind":"sharedStorage","provider":"disk","component":query.as_str()});
        let definition = QosChannelDefinition {
            stream: StreamId::try_new("query/out")?,
            capacity: NonZeroUsize::new(4).expect("capacity"),
            durable: true,
            retention: RetentionPolicy::Backpressure,
            subscribers: BTreeMap::from([("consumer".into(), SubscriptionStart::Earliest)]),
        };
        let recipe = json!({"kind":"sharedQos","definition":definition,
            "recovery":{"kind":"replay","failureScope":drasi_core::interface::FailureMode::ProcessRestart,"receiptCapacity":8}});
        assert!(resolver
            .resolve("first", "graph", &journal, &recipe)
            .await
            .is_err());
        let first = resolver
            .resolve("first", "graph", &group, &group_recipe)
            .await?;
        let second = resolver
            .resolve("second", "graph", &group, &group_recipe)
            .await?;
        let handle = resolver
            .resolve_with_dependencies(
                "first",
                "graph",
                &journal,
                &recipe,
                &BTreeMap::from([(group.id.clone(), first.clone())]),
            )
            .await?;
        let channel = handle.get::<QosChannel>()?;
        let identity = channel.output_journal_identity();
        assert!(identity.is_some());
        let pipe = definition
            .pipe(journal.id.clone(), "consumer")
            .with_shared_storage(group.id.clone());
        pipe.validate_resources(&BTreeMap::from([
            (group.id.clone(), first.clone()),
            (journal.id.clone(), handle.clone()),
        ]))?;
        assert!(pipe
            .validate_resources(&BTreeMap::from([
                (group.id.clone(), second.clone()),
                (journal.id.clone(), handle)
            ]))
            .is_err());
        let other = resolver
            .resolve_with_dependencies(
                "second",
                "graph",
                &journal,
                &recipe,
                &BTreeMap::from([(group.id.clone(), second.clone())]),
            )
            .await?
            .get::<QosChannel>()?;
        assert_ne!(other.output_journal_identity(), identity);
        channel.shutdown().await?;
        other.shutdown().await?;
        for handle in [first, second] {
            handle
                .get::<QueryIndexProviderResource>()?
                .0
                .transaction_group()
                .context("shared group")?
                .shutdown()
                .await?;
        }
        let reopened = resolver
            .resolve("first", "graph", &group, &group_recipe)
            .await?;
        let restored = resolver
            .resolve_with_dependencies(
                "first",
                "graph",
                &journal,
                &recipe,
                &BTreeMap::from([(group.id.clone(), reopened.clone())]),
            )
            .await?
            .get::<QosChannel>()?;
        assert_eq!(restored.output_journal_identity(), identity);
        restored.shutdown().await?;
        reopened
            .get::<QueryIndexProviderResource>()?
            .0
            .transaction_group()
            .context("shared group")?
            .shutdown()
            .await?;
        Ok(())
    }

    #[test]
    fn recovery_recipes_bind_actual_scope_and_reject_identity_overrides() -> Result<()> {
        let source = component_id(77);
        let recipe = json!({
            "kind":"admission", "component":source.as_str(),
            "failureScope":drasi_core::interface::FailureMode::ProcessRestart,
            "maxProducers":2, "receiptsPerProducer":4
        });
        let config: QosRecoveryConfig = serde_json::from_value(recipe.clone())?;
        assert_eq!(serde_json::to_value(&config)?, recipe);
        let QosRecoveryOptions::Admission(options) =
            config.options("actual-instance", "actual-graph")
        else {
            anyhow::bail!("admission options");
        };
        assert_eq!(options.construction_scope, "actual-instance");
        assert_eq!(options.graph_id, "actual-graph");
        for field in ["constructionScope", "graphId", "persistent", "identity"] {
            let mut forged = recipe.clone();
            forged[field] = json!("forged");
            assert!(serde_json::from_value::<QosRecoveryConfig>(forged).is_err());
        }
        let mut oversized = options;
        oversized.max_producers = NonZeroUsize::new(1025).expect("invalid bound");
        let definition = QosChannelDefinition {
            stream: StreamId::try_new("source/out")?,
            capacity: NonZeroUsize::new(4).expect("capacity"),
            durable: true,
            retention: RetentionPolicy::Backpressure,
            subscribers: BTreeMap::from([("consumer".into(), SubscriptionStart::Earliest)]),
        };
        assert!(QosRecoveryOptions::Admission(oversized)
            .validate(&definition)
            .is_err());
        let mut volatile = definition;
        volatile.durable = false;
        assert!(config
            .options("actual-instance", "actual-graph")
            .validate(&volatile)
            .is_err());
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn managed_admission_recipes_restore_receipts_and_isolate_instance_identity() -> Result<()>
    {
        use drasi_core::models::{ElementMetadata, ElementReference, SourceChange};
        let directory = tempfile::tempdir()?;
        let resolver = HostManagementResources::new(
            &crate::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?
        .with_index_provider(
            "disk",
            Arc::new(
                drasi_index_rocksdb::computation::RocksDbComputationProvider::new(
                    directory.path(),
                    drasi_index_rocksdb::RocksIndexOptions::new(
                        false,
                        false,
                        drasi_index_rocksdb::RocksDbMemoryBudget::from_total_budget_bytes(
                            32 << 20,
                        )?,
                    ),
                ),
            ),
        )?;
        let specification = ResourceSpecification {
            id: ResourceId::try_new("channel")?,
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: "channel".into(),
        };
        let definition = QosChannelDefinition {
            stream: StreamId::try_new("source/out")?,
            capacity: NonZeroUsize::new(4).expect("capacity"),
            durable: true,
            retention: RetentionPolicy::Backpressure,
            subscribers: BTreeMap::from([("consumer".into(), SubscriptionStart::Earliest)]),
        };
        let mut recipe = json!({
            "kind":"qos", "definition":definition, "provider":"disk",
            "recovery":{"kind":"admission","component":component_id(77).as_str(),
                "failureScope":drasi_core::interface::FailureMode::ProcessRestart,
                "maxProducers":2,"receiptsPerProducer":4}
        });
        let event = GraphChangeCodec::encode_change(
            SourceChange::Delete {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", "one"),
                    labels: Arc::from([Arc::from("Node")]),
                    effective_from: 1,
                },
            },
            definition.stream.clone(),
            1,
            None,
        )?;
        let mut sessions = Vec::new();
        for instance in ["first", "second"] {
            let handle = resolver
                .resolve(instance, "graph", &specification, &recipe)
                .await?;
            let channel = handle.get::<QosChannel>()?;
            let session = channel
                .register_producer(ComponentId::try_new(
                    "aa374518-1a30-514a-9685-e7af374100c4",
                )?)
                .await?;
            channel.admit(&session, 1, &event).await?;
            let mut connection = definition
                .pipe(specification.id.clone(), "consumer")
                .create_with_resources(&BTreeMap::from([(specification.id.clone(), handle)]))?;
            let mut receiver = connection.pipe.take_receiver()?;
            let delivery = receiver.receive().await?.expect("admitted data");
            let progress = GraphProducerProgress::from_envelope(delivery.envelope())?
                .expect("producer identity");
            assert_eq!(progress.identity().construction_scope(), instance);
            assert_eq!(progress.identity().graph_id(), "graph");
            sessions.push(session);
            connection.control.cancel();
            channel.shutdown().await?;
        }
        assert_ne!(sessions[0].incarnation, sessions[1].incarnation);
        let handle = resolver
            .resolve("first", "graph", &specification, &recipe)
            .await?;
        let channel = handle.get::<QosChannel>()?;
        assert!(channel.admission_receipt(&sessions[0], 1).await?.is_some());
        assert!(channel.admission_receipt(&sessions[1], 1).await.is_err());
        assert_eq!(channel.progress().await?.accepted, 1);
        assert_eq!(channel.progress().await?.processed["consumer"], 0);
        channel.shutdown().await?;
        recipe.as_object_mut().expect("recipe").remove("recovery");
        assert!(resolver
            .resolve("first", "graph", &specification, &recipe)
            .await
            .is_err());
        Ok(())
    }

    /// Progress resources take their durability from the query's actual
    /// index resource, never from the recipe: a durable PostgreSQL or SQLite
    /// source can be wired only to progress whose query stores its
    /// checkpoints durably.
    #[tokio::test(flavor = "current_thread")]
    async fn progress_recipes_create_distinct_owners_with_their_index_durability() -> Result<()> {
        use drasi_computation_contracts::ResourceCapabilities;
        let resolver = HostManagementResources::new(
            &crate::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        let checkpoint = |id: &str| -> Result<ResourceSpecification> {
            Ok(ResourceSpecification {
                id: ResourceId::try_new(id)?,
                role: ResourceRole::Checkpoint,
                ownership: ResourceOwnership::Graph,
                binding: id.into(),
            })
        };
        let indexes = |capabilities| {
            ResourceHandle::new(
                ResourceRole::IndexBackend,
                Arc::new(drasi_lib::computation::v1::QueryIndexProviderResource(
                    Arc::new(drasi_core::computation::InMemoryComputationProvider),
                )),
            )
            .with_capabilities(capabilities)
        };
        let durable_indexes = ResourceId::try_new("durable-indexes")?;
        let volatile_indexes = ResourceId::try_new("volatile-indexes")?;
        let index_deps =
            |id: &ResourceId, capabilities| BTreeMap::from([(id.clone(), indexes(capabilities))]);
        let specification = checkpoint("progress")?;
        let query = component_id(46);
        let recipe = |indexes: &ResourceId| json!({"kind":"sourceProgress","component":query.as_str(),"indexes":indexes.as_str()});
        let durable_deps = index_deps(&durable_indexes, ResourceCapabilities::DURABLE);
        let volatile_deps = index_deps(&volatile_indexes, ResourceCapabilities::VOLATILE);
        let first = resolver
            .resolve_with_dependencies(
                "first",
                "instance",
                &specification,
                &recipe(&durable_indexes),
                &durable_deps,
            )
            .await?;
        let second = resolver
            .resolve_with_dependencies(
                "second",
                "instance",
                &specification,
                &recipe(&volatile_indexes),
                &volatile_deps,
            )
            .await?;
        assert_eq!(first.capabilities(), ResourceCapabilities::DURABLE);
        assert_eq!(second.capabilities(), ResourceCapabilities::VOLATILE);
        let first_owner = first.get::<QuerySourceProgressResource>()?;
        let second_owner = second.get::<QuerySourceProgressResource>()?;
        assert_eq!(first_owner.0.graph_id(), "instance");
        assert_eq!(first_owner.0.query_id(), &query);
        assert!(!Arc::ptr_eq(&first_owner.0, &second_owner.0));

        // Durability claims, forged state and a missing or wrong index
        // dependency are all refused.
        for forged in [
            json!({"kind":"sourceProgress","component":"","indexes":"durable-indexes"}),
            json!({"kind":"sourceProgress","component":query.as_str()}),
            json!({"kind":"sourceProgress","component":query.as_str(),"indexes":"durable-indexes","persistent":true}),
            json!({"kind":"sourceProgress","component":query.as_str(),"indexes":"durable-indexes","ready":true}),
            json!({"kind":"sourceProgress","component":query.as_str(),"indexes":"durable-indexes","checkpoints":{}}),
            recipe(&volatile_indexes),
        ] {
            assert!(resolver
                .resolve_with_dependencies(
                    "first",
                    "instance",
                    &specification,
                    &forged,
                    &durable_deps
                )
                .await
                .is_err());
        }
        assert!(resolver
            .resolve(
                "first",
                "instance",
                &specification,
                &recipe(&durable_indexes)
            )
            .await
            .is_err());
        let wrong_role = ResourceSpecification {
            role: ResourceRole::StateStore,
            ..specification.clone()
        };
        assert!(resolver
            .resolve_with_dependencies(
                "first",
                "instance",
                &wrong_role,
                &recipe(&durable_indexes),
                &durable_deps,
            )
            .await
            .is_err());

        // A consumer-progress set is durable only when every member is.
        let other = component_id(47);
        let other_durable = resolver
            .resolve_with_dependencies(
                "first",
                "instance",
                &checkpoint("other-progress")?,
                &json!({"kind":"sourceProgress","component":other.as_str(),"indexes":"durable-indexes"}),
                &durable_deps,
            )
            .await?;
        let set = |members: [(&ComponentId, &str, &ResourceHandle); 2]| {
            let recipe = json!({
                "kind":"consumerProgress",
                "producer": component_id(48).as_str(),
                "consumers": members
                    .iter()
                    .map(|(component, resource, _)| (component.as_str().to_string(), json!(resource)))
                    .collect::<serde_json::Map<_, _>>(),
            });
            let dependencies = members
                .iter()
                .map(|(_, resource, handle)| {
                    Ok((ResourceId::try_new(*resource)?, (*handle).clone()))
                })
                .collect::<Result<BTreeMap<_, _>>>();
            (recipe, dependencies)
        };
        let set_specification = checkpoint("consumers")?;
        let (recipe, dependencies) = set([
            (&query, "progress", &first),
            (&other, "other-progress", &other_durable),
        ]);
        let durable_set = resolver
            .resolve_with_dependencies(
                "first",
                "instance",
                &set_specification,
                &recipe,
                &dependencies?,
            )
            .await?;
        assert_eq!(durable_set.capabilities(), ResourceCapabilities::DURABLE);
        let (recipe, dependencies) = set([
            (&query, "progress", &second),
            (&other, "other-progress", &other_durable),
        ]);
        let mixed_set = resolver
            .resolve_with_dependencies(
                "first",
                "instance",
                &set_specification,
                &recipe,
                &dependencies?,
            )
            .await?;
        assert_eq!(mixed_set.capabilities(), ResourceCapabilities::VOLATILE);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn query_catalog_recipe_reconstructs_a_typed_catalog() -> Result<()> {
        let resolver = HostManagementResources::new(
            &crate::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        let specification = ResourceSpecification {
            id: ResourceId::try_new("results")?,
            role: ResourceRole::QueryCatalog,
            ownership: ResourceOwnership::Graph,
            binding: "results".into(),
        };
        let handle = resolver
            .resolve(
                "first",
                "instance",
                &specification,
                &json!({"kind":"queryCatalog"}),
            )
            .await?;
        handle.get::<QueryResultsCatalog>()?;
        assert!(resolver
            .resolve(
                "first",
                "instance",
                &specification,
                &json!({"kind":"queryCatalog","graph":"other"}),
            )
            .await
            .is_err());
        Ok(())
    }
}
