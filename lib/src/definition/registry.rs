// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The provider factories a host offers (3.7).

use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};

use drasi_contracts::sync::RwLockExt;
use serde_json::Value;

use super::{ProviderSection, LOCATION_KEYWORD};
use crate::graph as g;

/// A provider factory the host offers: an index provider for stores, a
/// secret store or an identity provider. DrasiLib validates a declared
/// provider's `config` against its schema and reads what a store provides
/// from its kind's lists.
#[derive(Debug, Clone)]
pub struct ProviderDescriptor {
    /// The section whose entries this factory builds.
    pub section: ProviderSection,
    /// The provider kind and version.
    pub implementation: g::ImplementationIdentity,
    /// The version of the provider's configuration format.
    pub configuration_version: u32,
    /// The provider's configuration schema, which DrasiLib validates a
    /// declared provider's `config` against.
    pub configuration: g::ConfigurationSchema,
    /// The JSON Schema the provider publishes for its configuration, with
    /// each setting's description, default and further details, which a
    /// graph definition's schema composes; `None` uses `configuration`'s.
    pub json_schema: Option<Value>,
    /// The kind's four lists: what every provider of this kind provides and
    /// requires, and what one may provide or require depending on its
    /// configuration (for example `persistence` for a store that is not
    /// temporary). Tools show them before any provider exists.
    pub kind_capabilities: drasi_contracts::KindCapabilities,
    /// The kind's pure declaration of what one provider provides for its
    /// configuration, at itself (for example a store's `persistence`); none
    /// for a kind whose providers all provide what its lists always provide.
    pub declare: Option<ProviderDeclare>,
}

/// A provider kind's pure declaration: what a provider provides for its
/// configuration (values resolved now, secrets as placeholders), within its
/// kind's lists. It builds, opens and connects nothing.
#[derive(Clone)]
pub struct ProviderDeclare(
    Arc<dyn Fn(&Value) -> anyhow::Result<Vec<drasi_contracts::Claim>> + Send + Sync>,
);

impl ProviderDeclare {
    /// A declaration computed by `declare`.
    pub fn new(
        declare: impl Fn(&Value) -> anyhow::Result<Vec<drasi_contracts::Claim>> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(declare))
    }
}

impl std::fmt::Debug for ProviderDeclare {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProviderDeclare")
    }
}

impl ProviderDescriptor {
    /// What a provider of this kind provides for `configuration`, at itself:
    /// its kind's declaration, else what its lists always provide. A claim
    /// outside the kind's lists is a defect of the kind.
    ///
    /// # Errors
    ///
    /// Returns the declaration's refusal, or the defect.
    pub fn claims(&self, configuration: &Value) -> anyhow::Result<Vec<drasi_contracts::Claim>> {
        let mut provides = self.kind_capabilities.provides.clone();
        if let Some(declare) = &self.declare {
            provides.extend((declare.0)(configuration)?);
        }
        provides.sort();
        provides.dedup();
        let claims = drasi_contracts::InstanceClaims {
            provides,
            requires: Vec::new(),
        };
        self.kind_capabilities
            .admits(&claims, &drasi_contracts::KindSites::default())
            .map_err(|defect| {
                anyhow::anyhow!(
                    "provider kind {} declares a claim outside its lists: {defect}",
                    self.implementation.name
                )
            })?;
        Ok(claims.provides)
    }

    /// The setting a store plugin marks as its location (`x-drasi-location`),
    /// which DrasiLib fills for a `temporary` store.
    pub fn location_setting(&self) -> Option<&str> {
        self.configuration
            .fields
            .iter()
            .find(|(_, field)| {
                field.constraint.as_ref().is_some_and(|constraint| {
                    constraint.schema().get(LOCATION_KEYWORD) == Some(&Value::Bool(true))
                })
            })
            .map(|(name, _)| name.as_ref())
    }
}

/// The registry of the provider factories a host offers.
///
/// The host passes it when it creates an instance
/// ([`crate::DrasiLibBuilder::with_provider_registry`]) and may register more
/// factories while the instance runs: clones share one registry, and
/// DrasiLib reads it each time it compiles a definition.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    entries: Arc<RwLock<BTreeMap<g::ImplementationIdentity, ProviderDescriptor>>>,
}

impl std::fmt::Debug for ProviderRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_list()
            .entries(self.descriptors().iter().map(|descriptor| {
                (
                    descriptor.implementation.name.to_string(),
                    descriptor.implementation.version.to_string(),
                )
            }))
            .finish()
    }
}

impl ProviderRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// A registry holding `descriptors`.
    ///
    /// # Errors
    ///
    /// As for [`Self::register`].
    pub fn with(descriptors: impl IntoIterator<Item = ProviderDescriptor>) -> anyhow::Result<Self> {
        let registry = Self::new();
        for descriptor in descriptors {
            registry.register(descriptor)?;
        }
        Ok(registry)
    }

    /// Registers a provider factory. Every instance that shares this registry
    /// sees it at its next compile.
    ///
    /// # Errors
    ///
    /// Returns an error when a factory of the same kind and version is
    /// already registered.
    pub fn register(&self, descriptor: ProviderDescriptor) -> anyhow::Result<()> {
        let mut entries = self.entries.write_checked("provider registry")?;
        let identity = descriptor.implementation.clone();
        anyhow::ensure!(
            !entries.contains_key(&identity),
            "provider {}@{} is already registered",
            identity.name,
            identity.version
        );
        entries.insert(identity, descriptor);
        Ok(())
    }

    /// The registered factories, now.
    pub fn descriptors(&self) -> Vec<ProviderDescriptor> {
        self.entries.read_recover().values().cloned().collect()
    }
}
