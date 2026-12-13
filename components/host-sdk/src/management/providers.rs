// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Provider entries: `secretStore`, `identity` and `indexes` name a provider
//! either as a host instance (`"provider": "<name>"`) or as a factory the
//! graph constructs ([`ProviderSelector`]).

use super::*;
use crate::plugins::{
    category_role, role_category, IdentityResource, ProviderCategory, ProviderCreateRequest,
    ProviderEntry, ProviderProxy, ProviderRegistry, ProviderScope, SecretStoreResolver,
};
use drasi_plugin_sdk::IndexProviderRequest;

/// The reserved resolver host instance configuration may reference for
/// environment values (`env:NAME`, `env-json:NAME`).
pub const ENVIRONMENT_RESOLVER: &str = "environment";

/// The registered factory a selector names, with its configuration version.
pub(super) fn selector_entry<'a>(
    selector: &ProviderSelector,
    registry: &'a ProviderRegistry,
) -> Result<&'a ProviderEntry> {
    let entry = registry.lookup(&selector.kind, selector.version.as_deref())?;
    anyhow::ensure!(
        entry.metadata().configuration_version == selector.configuration_version,
        "provider {} accepts configuration version {}, not {}",
        selector.kind,
        entry.metadata().configuration_version,
        selector.configuration_version
    );
    Ok(entry)
}

/// Pure checks: category rules, the schema against dependency roles and,
/// for an all-literal configuration, the plugin's own validation.
pub(super) fn validate_selector(
    selector: &ProviderSelector,
    registry: &ProviderRegistry,
    category: ProviderCategory,
    declarations: &BTreeMap<ResourceId, ResourceRole>,
) -> Result<()> {
    let entry = selector_entry(selector, registry)?;
    anyhow::ensure!(
        entry.metadata().category == category,
        "provider {} is a {} provider, not {category}",
        selector.kind,
        entry.metadata().category
    );
    if category == ProviderCategory::SecretStore {
        environment_only(&selector.configuration)?;
    }
    let schema = crate::plugins::runtime_configuration_schema(&entry.metadata().configuration);
    schema.validate_values(&selector.configuration, declarations, &BTreeMap::new())?;
    if let Some(configuration) = literal_configuration(&selector.configuration) {
        entry.validate(&request(
            selector,
            entry,
            configuration,
            provider_scope("validation", None, "provider"),
        ))?;
    }
    Ok(())
}

fn request(
    selector: &ProviderSelector,
    entry: &ProviderEntry,
    configuration: serde_json::Value,
    scope: ProviderScope,
) -> ProviderCreateRequest {
    ProviderCreateRequest {
        implementation: entry.metadata().implementation.clone(),
        configuration_version: selector.configuration_version,
        configuration,
        scope,
    }
}

/// Resolve the selector's configuration with `resources` and construct the
/// provider.
pub(super) async fn construct(
    selector: &ProviderSelector,
    registry: &ProviderRegistry,
    category: ProviderCategory,
    scope: ProviderScope,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
    storage_root: Option<std::path::PathBuf>,
) -> Result<ProviderInstance> {
    let entry = selector_entry(selector, registry)?;
    anyhow::ensure!(
        entry.metadata().category == category,
        "provider {} is a {} provider, not {category}",
        selector.kind,
        entry.metadata().category
    );
    if category == ProviderCategory::SecretStore {
        environment_only(&selector.configuration)?;
    }
    let schema = crate::plugins::runtime_configuration_schema(&entry.metadata().configuration);
    let declarations = resources
        .iter()
        .map(|(id, handle)| (id.clone(), handle.role()))
        .collect();
    schema.validate_values(&selector.configuration, &declarations, resources)?;
    let configuration = schema
        .resolve_values(&selector.configuration, resources)
        .await
        .map_err(|error| {
            let retryable = matches!(
                error.disposition,
                drasi_lib::graph::FailureDisposition::Retryable
            );
            crate::plugins::classify_provider_error(error.source, retryable)
        })?;
    let configuration = serde_json::Value::Object(
        configuration
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    );
    let request = request(selector, entry, configuration, scope);
    let identity = (
        entry.metadata().implementation.clone(),
        entry.metadata().configuration_version,
    );
    let (resource, provided) = match entry {
        ProviderEntry::Plugin(factory) => {
            let provider = factory.create(request).await?;
            let resource = match category {
                ProviderCategory::SecretStore => {
                    let resource = provider.scope().resource.clone();
                    InstanceResource::SecretStore(Arc::new(SecretStoreResolver::new(
                        provider, resource,
                    )?))
                }
                ProviderCategory::Identity => InstanceResource::Identity(provider),
                ProviderCategory::Index => {
                    anyhow::bail!("index providers are in-process only")
                }
            };
            (resource, Vec::new())
        }
        ProviderEntry::Indexes(factory) => {
            let provider = factory
                .create(&IndexProviderRequest {
                    request,
                    storage_root,
                })
                .await?;
            let provided = drasi_lib::graph::index_provider_claims(provider.as_ref());
            (InstanceResource::Indexes(provider), provided)
        }
    };
    Ok(ProviderInstance {
        identity: Some(identity),
        resource,
        claims: provider_claims(entry.metadata(), provided)?,
    })
}

/// What a provider built by a factory provides, at itself: everything its
/// kind always provides, and what it `provided` for its configuration (a
/// store's `persistence`), within its kind's lists.
fn provider_claims(
    metadata: &drasi_plugin_sdk::ProviderFactoryMetadata,
    provided: Vec<drasi_lib::graph::Claim>,
) -> Result<Vec<drasi_lib::graph::Claim>> {
    let mut provides: Vec<_> = metadata
        .kind_capabilities
        .provides
        .iter()
        .cloned()
        .chain(provided)
        .collect();
    provides.sort();
    provides.dedup();
    let claims = drasi_lib::graph::InstanceClaims {
        provides,
        requires: Vec::new(),
    };
    metadata
        .kind_capabilities
        .admits(&claims, &metadata.kind_sites())
        .with_context(|| {
            format!(
                "provider kind {} claims a capability outside its lists",
                metadata.implementation.name
            )
        })?;
    Ok(claims.provides)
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

/// A provider object a program built itself, registered under a name with
/// [`HostManagementResources::with_application_provider`]: the object of a
/// store, secret store or identity provider declared `kind: application`.
pub enum ApplicationProvider {
    /// A store's index provider.
    Indexes(Arc<dyn drasi_core::graph::IndexProvider>),
    /// A secret store, resolving `secret:NAME` and `secret-json:NAME` keys.
    SecretStore(Arc<dyn ConfigurationResolver>),
    /// An identity provider.
    Identity(Arc<ProviderProxy>),
}

/// A constructed provider: a named host instance or a graph-owned resource.
pub(super) struct ProviderInstance {
    pub(super) identity: Option<(ImplementationIdentity, u32)>,
    pub(super) resource: InstanceResource,
    /// What the provider provides, at itself: a secret store `secrets`, an
    /// identity provider `identity`, a store `persistence` when its data
    /// survives a process restart. Every binding of it carries them.
    pub(super) claims: Vec<drasi_lib::graph::Claim>,
}

pub(super) enum InstanceResource {
    SecretStore(Arc<SecretStoreResolver>),
    /// A secret store the program built; the host keeps owning it.
    ApplicationSecretStore(Arc<dyn ConfigurationResolver>),
    Identity(Arc<ProviderProxy>),
    Indexes(Arc<dyn drasi_core::graph::IndexProvider>),
}

impl ProviderInstance {
    /// The host instance of an index provider the host built itself, which
    /// provides what its declared durability supports.
    pub(super) fn of_indexes(
        identity: Option<(ImplementationIdentity, u32)>,
        provider: Arc<dyn drasi_core::graph::IndexProvider>,
    ) -> Self {
        Self {
            identity,
            claims: drasi_lib::graph::index_provider_claims(provider.as_ref()),
            resource: InstanceResource::Indexes(provider),
        }
    }

    /// The host instance of an application-built provider, which provides
    /// what its category provides (a store: what its declared durability
    /// supports).
    pub(super) fn application(provider: ApplicationProvider) -> Result<Self> {
        use drasi_lib::graph::{Capability, Claim};
        let (resource, claims) = match provider {
            ApplicationProvider::Indexes(provider) => return Ok(Self::of_indexes(None, provider)),
            ApplicationProvider::SecretStore(resolver) => (
                InstanceResource::ApplicationSecretStore(resolver),
                vec![Claim::component(Capability::Secrets)],
            ),
            ApplicationProvider::Identity(provider) => {
                anyhow::ensure!(
                    provider.category() == ProviderCategory::Identity,
                    "an application identity provider must be an identity provider"
                );
                (
                    InstanceResource::Identity(provider),
                    vec![Claim::component(Capability::Identity)],
                )
            }
        };
        Ok(Self {
            identity: None,
            resource,
            claims,
        })
    }

    pub(super) fn category(&self) -> ProviderCategory {
        match &self.resource {
            InstanceResource::SecretStore(_) | InstanceResource::ApplicationSecretStore(_) => {
                ProviderCategory::SecretStore
            }
            InstanceResource::Identity(_) => ProviderCategory::Identity,
            InstanceResource::Indexes(_) => ProviderCategory::Index,
        }
    }

    pub(super) fn indexes(&self) -> Option<&Arc<dyn drasi_core::graph::IndexProvider>> {
        match &self.resource {
            InstanceResource::Indexes(provider) => Some(provider),
            _ => None,
        }
    }

    /// Whether data kept in the provider may outlive the process: any index
    /// provider that is not volatile, whether or not it guarantees it (it
    /// provides `persistence` only when it does), so a recovery domain on it
    /// stays protected until it is retired.
    pub(super) fn may_retain_data(&self) -> bool {
        match &self.resource {
            InstanceResource::Indexes(provider) => !provider.durability().is_volatile(),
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
        let handle = match &self.resource {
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
            InstanceResource::ApplicationSecretStore(resolver) => {
                anyhow::ensure!(context.is_empty(), "a secret store has no identity context");
                ResourceHandle::new(
                    ResourceRole::SecretStore,
                    Arc::new(ConfigurationResolverResource(resolver.clone())),
                )
                .with_shared_identity(resolver.clone())
            }
            InstanceResource::Identity(provider) => cleanup(
                Arc::new(IdentityResource::new(provider.clone(), context.clone())?).resource(),
                provider,
            ),
            InstanceResource::Indexes(provider) => {
                anyhow::ensure!(
                    context.is_empty(),
                    "an index provider has no identity context"
                );
                QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider.clone())
                    .with_shared_identity(provider.clone())
            }
        };
        Ok(handle.with_claims(self.claims.iter().cloned()))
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

/// The category a resource declaration requires of its provider entry.
pub(super) fn recipe_category(
    specification: &ResourceSpecification,
    expected: ProviderCategory,
) -> Result<ProviderCategory> {
    anyhow::ensure!(
        role_category(specification.role) == Some(expected),
        "a {expected} entry requires a {:?} resource declaration",
        category_role(expected)
    );
    Ok(expected)
}
