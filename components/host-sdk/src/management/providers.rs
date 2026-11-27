// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider recipes: `secretStore`, `identity` and `indexes` name a provider
//! either as a host instance (`"provider": "<name>"`) or as a factory the
//! graph constructs (`"provider": {"kind", "version"?,
//! "configurationVersion", "configuration"}`).

use super::*;
use crate::computation::{
    category_role, role_category, IdentityResource, ProviderCategory, ProviderCreateRequest,
    ProviderEntry, ProviderProxy, ProviderRegistry, ProviderScope, SecretStoreResolver,
};
use drasi_computation_plugin_sdk::IndexProviderRequest;

/// The reserved resolver host instance configuration may reference for
/// environment values (`env:NAME`, `env-json:NAME`).
pub const ENVIRONMENT_RESOLVER: &str = "environment";

/// A provider factory and its configuration. Configuration values use
/// `ConfigurationValue`'s serialized form: `{"Literal": value}` or
/// `{"Reference": {"resource", "key", "secret"}}`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderSelector {
    /// The provider kind (implementation name), such as
    /// `drasi.file/secret-store`.
    pub kind: String,
    /// The implementation version; needed only when several are registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub configuration_version: u32,
    #[serde(default)]
    pub configuration: BTreeMap<Arc<str>, ConfigurationValue>,
}

impl std::fmt::Debug for ProviderSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSelector")
            .field("kind", &self.kind)
            .field("version", &self.version)
            .field("configuration_version", &self.configuration_version)
            .field(
                "configuration",
                &self.configuration.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ProviderSelector {
    pub fn new(kind: impl Into<String>, configuration_version: u32) -> Self {
        Self {
            kind: kind.into(),
            version: None,
            configuration_version,
            configuration: BTreeMap::new(),
        }
    }
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }
    pub fn with_literal(mut self, key: &str, value: impl Into<serde_json::Value>) -> Self {
        self.configuration
            .insert(Arc::from(key), ConfigurationValue::Literal(value.into()));
        self
    }
    pub fn with_reference(
        mut self,
        key: &str,
        resource: &str,
        reference: &str,
        secret: bool,
    ) -> Self {
        self.configuration.insert(
            Arc::from(key),
            ConfigurationValue::Reference {
                resource: ResourceId::try_new(resource).expect("valid resource identifier"),
                key: Arc::from(reference),
                secret,
            },
        );
        self
    }

    /// The registered factory, its category and configuration version.
    pub(super) fn entry<'a>(&self, registry: &'a ProviderRegistry) -> Result<&'a ProviderEntry> {
        let entry = registry.lookup(&self.kind, self.version.as_deref())?;
        anyhow::ensure!(
            entry.metadata().configuration_version == self.configuration_version,
            "provider {} accepts configuration version {}, not {}",
            self.kind,
            entry.metadata().configuration_version,
            self.configuration_version
        );
        Ok(entry)
    }

    /// Pure checks: category rules, the schema against dependency roles and,
    /// for an all-literal configuration, the plugin's own validation.
    pub(super) fn validate(
        &self,
        registry: &ProviderRegistry,
        category: ProviderCategory,
        declarations: &BTreeMap<ResourceId, ResourceRole>,
    ) -> Result<()> {
        let entry = self.entry(registry)?;
        anyhow::ensure!(
            entry.metadata().category == category,
            "provider {} is a {} provider, not {category}",
            self.kind,
            entry.metadata().category
        );
        if category == ProviderCategory::SecretStore {
            environment_only(&self.configuration)?;
        }
        let schema =
            crate::computation::runtime_configuration_schema(&entry.metadata().configuration);
        schema.validate_values(&self.configuration, declarations, &BTreeMap::new())?;
        if let Some(configuration) = literal_configuration(&self.configuration) {
            entry.validate(&self.request(
                entry,
                configuration,
                provider_scope("validation", None, "provider"),
            ))?;
        }
        Ok(())
    }

    fn request(
        &self,
        entry: &ProviderEntry,
        configuration: serde_json::Value,
        scope: ProviderScope,
    ) -> ProviderCreateRequest {
        ProviderCreateRequest {
            implementation: entry.metadata().implementation.clone(),
            configuration_version: self.configuration_version,
            configuration,
            scope,
        }
    }

    /// Resolve the configuration with `resources` and construct the provider.
    pub(super) async fn construct(
        &self,
        registry: &ProviderRegistry,
        category: ProviderCategory,
        scope: ProviderScope,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
        storage_root: Option<std::path::PathBuf>,
    ) -> Result<ProviderInstance> {
        let entry = self.entry(registry)?;
        anyhow::ensure!(
            entry.metadata().category == category,
            "provider {} is a {} provider, not {category}",
            self.kind,
            entry.metadata().category
        );
        if category == ProviderCategory::SecretStore {
            environment_only(&self.configuration)?;
        }
        let schema =
            crate::computation::runtime_configuration_schema(&entry.metadata().configuration);
        let declarations = resources
            .iter()
            .map(|(id, handle)| (id.clone(), handle.role()))
            .collect();
        schema.validate_values(&self.configuration, &declarations, resources)?;
        let configuration = schema
            .resolve_values(&self.configuration, resources)
            .await
            .map_err(|error| {
                let retryable = matches!(
                    error.disposition,
                    drasi_lib::computation::v1::FailureDisposition::Retryable
                );
                crate::computation::classify_provider_error(error.source, retryable)
            })?;
        let configuration = serde_json::Value::Object(
            configuration
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        );
        let request = self.request(entry, configuration, scope);
        let identity = (
            entry.metadata().implementation.clone(),
            entry.metadata().configuration_version,
        );
        let resource = match entry {
            ProviderEntry::Plugin(factory) => {
                let provider = factory.create(request).await?;
                match category {
                    ProviderCategory::SecretStore => {
                        let resource = provider.scope().resource.clone();
                        InstanceResource::SecretStore(Arc::new(SecretStoreResolver::new(
                            provider, resource,
                        )?))
                    }
                    ProviderCategory::Identity => InstanceResource::Identity(provider),
                    ProviderCategory::Indexes => {
                        anyhow::bail!("index providers are in-process only")
                    }
                }
            }
            ProviderEntry::Indexes(factory) => InstanceResource::Indexes {
                provider: factory
                    .create(&IndexProviderRequest {
                        request,
                        storage_root,
                    })
                    .await?,
                volatile: factory.metadata().volatile,
            },
        };
        Ok(ProviderInstance {
            identity: Some(identity),
            resource,
        })
    }
}

pub(super) fn provider_scope(instance: &str, graph: Option<&str>, resource: &str) -> ProviderScope {
    ProviderScope {
        instance: instance.into(),
        graph: graph.map(Into::into),
        resource: resource.into(),
    }
}

/// The configuration object when every value is a literal.
fn literal_configuration(
    configuration: &BTreeMap<Arc<str>, ConfigurationValue>,
) -> Option<serde_json::Value> {
    configuration
        .iter()
        .map(|(key, value)| Some((key.to_string(), value.literal()?)))
        .collect::<Option<serde_json::Map<_, _>>>()
        .map(serde_json::Value::Object)
}

/// A secret store's own configuration may reference only the environment.
fn environment_only(configuration: &BTreeMap<Arc<str>, ConfigurationValue>) -> Result<()> {
    for (field, value) in configuration {
        for (_, key) in value.reference_keys() {
            anyhow::ensure!(
                key.starts_with("env:") || key.starts_with("env-json:"),
                "secret-store configuration field {field} may reference only the environment \
                 (env:NAME or env-json:NAME)"
            );
        }
    }
    Ok(())
}

/// A provider recipe's reference to a host instance or a factory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProviderReference {
    Instance(String),
    Factory(ProviderSelector),
}

/// A constructed provider: a named host instance or a graph-owned resource.
pub(super) struct ProviderInstance {
    pub(super) identity: Option<(ImplementationIdentity, u32)>,
    pub(super) resource: InstanceResource,
}

pub(super) enum InstanceResource {
    SecretStore(Arc<SecretStoreResolver>),
    Identity(Arc<ProviderProxy>),
    Indexes {
        provider: Arc<dyn drasi_core::computation::ComputationIndexProvider>,
        volatile: bool,
    },
}

impl ProviderInstance {
    pub(super) fn category(&self) -> ProviderCategory {
        match &self.resource {
            InstanceResource::SecretStore(_) => ProviderCategory::SecretStore,
            InstanceResource::Identity(_) => ProviderCategory::Identity,
            InstanceResource::Indexes { .. } => ProviderCategory::Indexes,
        }
    }

    pub(super) fn indexes(
        &self,
    ) -> Option<&Arc<dyn drasi_core::computation::ComputationIndexProvider>> {
        match &self.resource {
            InstanceResource::Indexes { provider, .. } => Some(provider),
            _ => None,
        }
    }

    /// Persistent unless the provider or its factory declares otherwise.
    pub(super) fn persistent(&self) -> bool {
        match &self.resource {
            InstanceResource::Indexes { provider, volatile } => {
                !volatile && !provider.is_volatile()
            }
            _ => false,
        }
    }

    /// The resource handle for one binding. `owned` adds the provider's
    /// cleanup: a graph-owned provider closes with its resource, a host
    /// instance stays open for the host.
    pub(super) fn handle(
        &self,
        context: &BTreeMap<String, String>,
        owned: bool,
    ) -> Result<ResourceHandle> {
        let cleanup = |handle: ResourceHandle, provider: &Arc<ProviderProxy>| {
            let handle = handle.with_shared_identity(provider.clone());
            if owned {
                handle.with_cleanup(provider.clone())
            } else {
                handle
            }
        };
        Ok(match &self.resource {
            InstanceResource::SecretStore(resolver) => {
                anyhow::ensure!(context.is_empty(), "a secret store has no identity context");
                cleanup(
                    ResourceHandle::new(
                        ResourceRole::SecretStore,
                        Arc::new(ConfigurationResolverResource(resolver.clone())),
                    ),
                    resolver.provider(),
                )
            }
            InstanceResource::Identity(provider) => cleanup(
                Arc::new(IdentityResource::new(provider.clone(), context.clone())?).resource(),
                provider,
            ),
            InstanceResource::Indexes { provider, .. } => {
                anyhow::ensure!(
                    context.is_empty(),
                    "an index provider has no identity context"
                );
                QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider.clone())
                    .with_shared_identity(provider.clone())
            }
        })
    }
}

/// Environment values for host instance configuration.
pub(super) struct EnvironmentResolver;

fn environment_reference(key: &str) -> Result<(bool, &str)> {
    let (kind, name) = key
        .split_once(':')
        .context("expected env:NAME or env-json:NAME")?;
    let json = match kind {
        "env" => false,
        "env-json" => true,
        _ => anyhow::bail!("the environment resolver resolves only env:NAME and env-json:NAME"),
    };
    anyhow::ensure!(
        !name.is_empty() && !name.chars().any(char::is_control),
        "invalid environment reference"
    );
    Ok((json, name))
}

#[async_trait]
impl ConfigurationResolver for EnvironmentResolver {
    fn validate_reference(&self, key: &str) -> Result<()> {
        environment_reference(key).map(|_| ())
    }
    async fn resolve(&self, key: &str) -> Result<serde_json::Value> {
        self.resolve_optional(key)
            .await?
            .context("environment reference unavailable")
    }
    async fn resolve_optional(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let (json, name) = environment_reference(key)?;
        environment_value(name, json)
    }
}

/// An environment variable's value, `None` when it is unset.
pub(super) fn environment_value(name: &str, json: bool) -> Result<Option<serde_json::Value>> {
    let value = match std::env::var(name) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(error) => return Err(error).context("environment reference unavailable"),
    };
    if json {
        serde_json::from_str(&value)
            .map(Some)
            .context("configuration reference is not valid JSON")
    } else {
        Ok(Some(value.into()))
    }
}

/// The resource handle of the reserved environment resolver.
pub(super) fn environment_handle() -> ResourceHandle {
    ResourceHandle::new(
        ResourceRole::SecretStore,
        Arc::new(ConfigurationResolverResource(Arc::new(EnvironmentResolver))),
    )
}

/// The category a resource declaration requires of its provider recipe.
pub(super) fn recipe_category(
    specification: &ResourceSpecification,
    expected: ProviderCategory,
) -> Result<ProviderCategory> {
    anyhow::ensure!(
        role_category(specification.role) == Some(expected),
        "a {expected} recipe requires a {:?} resource declaration",
        category_role(expected)
    );
    Ok(expected)
}
