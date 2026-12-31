// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A host that gives the values of the environment and an identity provider.

use super::super::super::*;
use crate::definition::{ProviderDescriptor, ProviderRegistry};
use crate::graph::{
    ConfigurationResolver, ConfigurationResolverResource, ConfigurationSchema,
    ImplementationIdentity, ResourceEntry,
};
use crate::management::ManagementResourceResolver;
use drasi_contracts::contract::Loss;

/// The values of the process's environment.
struct Environment;

#[async_trait::async_trait]
impl ConfigurationResolver for Environment {
    fn validate_reference(&self, key: &str) -> Result<()> {
        anyhow::ensure!(key.starts_with("env"), "not an environment value: {key}");
        Ok(())
    }

    async fn resolve(&self, key: &str) -> Result<serde_json::Value> {
        let name = key.strip_prefix("env:").unwrap_or(key);
        Ok(std::env::var(name)?.into())
    }
}

/// The host cannot make an identity provider of this name.
pub(super) const AWAY: &str = "away";

/// The host.
pub(super) struct Host;

impl crate::PluginSet for Host {
    fn component_types(&self) -> Result<ComponentTypeRegistry> {
        Ok(ComponentTypeRegistry::default())
    }

    fn provider_factories(&self) -> Result<ProviderRegistry> {
        ProviderRegistry::with([ProviderDescriptor {
            role: drasi_contracts::ResourceRole::IdentityProvider,
            implementation: ImplementationIdentity::try_new("drasi.identity-provider/test", "1")?,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: Default::default(),
                allow_additional: true,
            },
            json_schema: None,
            kind_capabilities: drasi_contracts::KindCapabilities::new(),
            declare: None,
            validate: None,
        }])
    }

    fn management_resources(&self) -> Result<Arc<dyn ManagementResourceResolver>> {
        Ok(Arc::new(Self))
    }
}

#[async_trait::async_trait]
impl ManagementResourceResolver for Host {
    fn plan_update(
        &self,
        _: &ResourceId,
        _: &DesiredTopology,
        _: &DesiredTopology,
    ) -> Result<Loss> {
        Ok(Loss::Object)
    }

    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &crate::graph::ResourceSpecification,
        entry: &ResourceEntry,
    ) -> Result<ResourceHandle> {
        if matches!(entry, ResourceEntry::Configuration {}) {
            let environment = ConfigurationResolverResource(Arc::new(Environment));
            let environment = Arc::new(environment);
            return Ok(ResourceHandle::new(specification.purpose, environment));
        }
        let is_away = specification.id.as_str().ends_with(AWAY);
        anyhow::ensure!(!is_away, "the directory does not answer");
        Ok(ResourceHandle::new(specification.purpose, Arc::new(())))
    }
}
