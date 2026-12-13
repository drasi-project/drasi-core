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
/// provider's `config` against its schema and reads a store's durability
/// from it.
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
    /// Whether a store from this provider loses its data when the process
    /// ends.
    pub volatile: bool,
}

impl ProviderDescriptor {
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
