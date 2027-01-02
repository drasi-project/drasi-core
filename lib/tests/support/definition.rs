// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Instances seeded from a graph definition, and the host's resolver of the
//! resources that a definition declares. A query of the definition is the real
//! query component.

use super::HostAccess as _;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use drasi_contracts::{contract::Loss, resources::ProviderReference};
use drasi_core::graph::InMemoryStateStore;
use drasi_lib::graph::{
    ComponentId, ComponentName, ConfigurationResolver, ConfigurationResolverResource,
    DesiredTopology, QueryStateStoreResource, ResourceEntry, ResourceHandle, ResourceId,
    ResourceSpecification,
};
use drasi_lib::management::{ManagementResourceResolver, UnsupportedResourceEntry};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};

/// A host's resolver of the resources a definition declares: volatile
/// stores, and the secret stores the test gives it by name. A test gives a
/// state store of its own to the builder (`with_state_store`).
/// A store or a provider built from a factory is an object nothing reads.
#[derive(Clone, Default)]
pub struct HostResources {
    secrets: BTreeMap<String, Arc<Secrets>>,
    secret_reads: Arc<AtomicUsize>,
    /// How many secrets are asked for now, and the most that were asked for at one time.
    at_once: Arc<[AtomicUsize; 2]>,
    answers: Arc<RwLock<()>>,
}

/// The host's resolver, with no secret.
pub fn host_resources() -> HostResources {
    HostResources::default()
}

impl HostResources {
    /// How often a secret was asked for.
    pub fn secret_reads(&self) -> usize {
        self.secret_reads.load(Ordering::SeqCst)
    }

    /// The most secrets that were asked for at one time.
    pub fn most_at_once(&self) -> usize {
        self.at_once[1].load(Ordering::SeqCst)
    }

    /// No secret store answers until the answer is dropped.
    pub async fn hold_secrets(&self) -> OwnedRwLockWriteGuard<()> {
        self.answers.clone().write_owned().await
    }

    /// The object of the secret store `name`, declared
    /// `drasi.secret-store/application`, which holds `secret` with `value`.
    pub fn with_secret(mut self, name: &str, secret: &str, value: &str) -> Self {
        self.secrets.insert(
            name.to_owned(),
            Arc::new(Secrets {
                values: BTreeMap::from([(secret.to_owned(), value.to_owned())]),
                reads: self.secret_reads.clone(),
                at_once: self.at_once.clone(),
                answers: self.answers.clone(),
            }),
        );
        self
    }
}

/// The secrets of one store, by name.
struct Secrets {
    values: BTreeMap<String, String>,
    reads: Arc<AtomicUsize>,
    at_once: Arc<[AtomicUsize; 2]>,
    answers: Arc<RwLock<()>>,
}

/// A secret that is asked for, until it is there or nobody waits for it any more.
struct Asked<'a>(&'a AtomicUsize);

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl ConfigurationResolver for Secrets {
    fn validate_reference(&self, key: &str) -> anyhow::Result<()> {
        anyhow::ensure!(key.starts_with("secret:"), "not a secret: {key}");
        Ok(())
    }
    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let [now, most] = &*self.at_once;
        most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        let _asked = Asked(now);
        let _given = self.answers.read().await;
        key.strip_prefix("secret:")
            .and_then(|name| self.values.get(name))
            .map(|value| value.as_str().into())
            .ok_or_else(|| anyhow::anyhow!("no secret for {key}"))
    }
}

/// The values of the process's environment.
struct Environment;

#[async_trait]
impl ConfigurationResolver for Environment {
    fn validate_reference(&self, key: &str) -> anyhow::Result<()> {
        anyhow::ensure!(key.starts_with("env"), "not an environment value: {key}");
        Ok(())
    }
    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
        self.resolve_optional(key)
            .await?
            .ok_or_else(|| anyhow::anyhow!("{key} is not set"))
    }
    async fn resolve_optional(&self, key: &str) -> anyhow::Result<Option<serde_json::Value>> {
        let (kind, name) = key.split_once(':').unwrap_or(("env", key));
        let Ok(value) = std::env::var(name) else {
            return Ok(None);
        };
        Ok(Some(match kind {
            "env-json" => serde_json::from_str(&value)?,
            _ => value.into(),
        }))
    }
}

#[async_trait]
impl ManagementResourceResolver for HostResources {
    /// A changed store or provider is built again; a changed state store
    /// has other data.
    fn plan_update(
        &self,
        resource: &ResourceId,
        previous: &DesiredTopology,
        desired: &DesiredTopology,
    ) -> anyhow::Result<Loss> {
        let (before, after) = (
            previous.resource_configurations.get(resource),
            desired.resource_configurations.get(resource),
        );
        let keeps_data = matches!(after, Some(ResourceEntry::StateStore { .. }));
        Ok(if keeps_data && before != after {
            Loss::Data
        } else {
            Loss::Object
        })
    }

    async fn resolve(
        &self,
        _instance: &str,
        _graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let purpose = specification.purpose;
        Ok(match entry {
            ResourceEntry::MemoryStateStore { .. } => {
                QueryStateStoreResource::handle(purpose, Arc::new(InMemoryStateStore))
            }
            ResourceEntry::SecretStore {
                provider: ProviderReference::Instance(name),
            } => {
                let secrets = self
                    .secrets
                    .get(name)
                    .ok_or_else(|| anyhow::anyhow!("no secret store {name}"))?;
                ResourceHandle::new(
                    purpose,
                    Arc::new(ConfigurationResolverResource(secrets.clone())),
                )
            }
            ResourceEntry::SecretStore { .. } | ResourceEntry::IdentityProvider { .. } => {
                ResourceHandle::new(purpose, Arc::new(()))
            }
            ResourceEntry::OutputSnapshots(_) => ResourceHandle::new(purpose, Arc::new(())),
            ResourceEntry::Configuration {} => ResourceHandle::new(
                purpose,
                Arc::new(ConfigurationResolverResource(Arc::new(Environment))),
            ),
            _ => return Err(UnsupportedResourceEntry::new(entry).into()),
        })
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        _dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        self.resolve(instance, graph, specification, entry).await
    }
}

/// A builder seeded from the definition `yaml`, with the scripted kinds, the
/// query and the host's resolver.
pub fn builder(yaml: &str) -> DrasiLibBuilder {
    super::query::builder().with_definition_yaml(yaml)
}

/// The ID DrasiLib assigned the component `name`.
pub fn id(core: &DrasiLib, name: &str) -> ComponentId {
    core.graph_control()
        .expect("graph control")
        .component_handle_by_name(&ComponentName::try_new(name).expect("component name"))
        .expect("declared component")
        .id()
        .clone()
}
