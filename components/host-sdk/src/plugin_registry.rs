// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Plugin registry for the loaded plugins.
//!
//! The [`PluginRegistry`] holds the registered plugins and derives from them the
//! component, bootstrap, transformer and provider factory registries a
//! DrasiLib instance uses.
//!
//! This registry supports runtime mutation (registration) and
//! should be wrapped in `Arc<RwLock<PluginRegistry>>` for concurrent access.

use std::sync::Arc;

/// Registry of all registered plugins.
///
/// Plugins are registered at startup and can be dynamically registered
/// at runtime. The registry should be wrapped in `Arc<RwLock<PluginRegistry>>` for
/// thread-safe access.
pub struct PluginRegistry {
    plugins: std::collections::BTreeMap<String, Arc<crate::plugins::PluginLibrary>>,
    /// Monotonically increasing counter incremented on every mutation.
    /// Used by OpenAPI cache invalidation and other version-sensitive consumers.
    version: u64,
}

impl PluginRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self {
            plugins: std::collections::BTreeMap::new(),
            version: 0,
        }
    }

    /// Current mutation version. Incremented on every register operation.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn register_plugin(
        &mut self,
        plugin: Arc<crate::plugins::PluginLibrary>,
    ) -> Result<Vec<crate::plugin_types::PluginKindEntry>, crate::HostError> {
        let result: anyhow::Result<Vec<crate::plugin_types::PluginKindEntry>> = (move || {
            let id = plugin_id(plugin.metadata());
            anyhow::ensure!(
                !self.plugins.contains_key(&id),
                "plugin {id} is already registered"
            );
            let mut factories = self.factory_registry()?;
            plugin.register_factories(&mut factories)?;
            let existing = self.bootstrap_factories()?;
            for factory in plugin.bootstrap_factories() {
                anyhow::ensure!(
                    !existing.contains_key(&factory.metadata().implementation),
                    "bootstrap factory is already registered"
                );
            }
            self.provider_registry()?
                .register(plugin.provider_entries())?;
            let kinds = kind_entries(&plugin);
            self.plugins.insert(id, plugin);
            self.version += 1;
            Ok(kinds)
        })();

        result.map_err(crate::HostError::load)
    }

    /// Returns every component, bootstrap and provider kind of the registered
    /// plugins, with its presentation.
    pub fn kinds(&self) -> Vec<crate::plugin_types::PluginKindEntry> {
        self.plugins
            .values()
            .flat_map(|plugin| kind_entries(plugin))
            .collect()
    }

    pub fn plugin_metadata(&self) -> Vec<crate::plugins::PluginMetadata> {
        self.plugins
            .values()
            .map(|plugin| plugin.metadata().clone())
            .collect()
    }

    /// Registered plugins, including their negotiated configuration details.
    pub fn plugins(&self) -> impl Iterator<Item = &Arc<crate::plugins::PluginLibrary>> {
        self.plugins.values()
    }

    /// Returns the query authoring factory of the registered plugins, if one
    /// provides it.
    ///
    /// Pass it to [`drasi_lib::DrasiLibBuilder::with_query_factory`]; DrasiLib
    /// has no built-in query evaluator.
    ///
    /// # Errors
    ///
    /// Returns an error if several registered factories support query authoring.
    pub fn query_factory(
        &self,
    ) -> anyhow::Result<Option<Arc<dyn drasi_lib::graph::ComponentFactory>>> {
        crate::plugins::select_query_factory(
            self.plugins.values().flat_map(|plugin| plugin.factories()),
        )
    }

    pub fn factory_registry(&self) -> anyhow::Result<drasi_lib::graph::FactoryRegistry> {
        let mut registry = drasi_lib::graph::FactoryRegistry::standard();
        for plugin in self.plugins.values() {
            plugin.register_factories(&mut registry)?;
        }
        Ok(registry)
    }

    pub fn bootstrap_metadata(&self) -> Vec<crate::plugins::BootstrapFactoryMetadata> {
        self.plugins
            .values()
            .flat_map(|plugin| {
                plugin
                    .bootstrap_factories()
                    .iter()
                    .map(|factory| factory.metadata().clone())
            })
            .collect()
    }

    pub fn delivery_reaction_metadata(
        &self,
    ) -> Vec<crate::plugins::PluginDeliveryReactionFactoryMetadata> {
        self.plugins
            .values()
            .flat_map(|plugin| {
                plugin.factories().iter().filter_map(|factory| {
                    factory.delivery_reaction_mode().map(|mode| {
                        crate::plugins::PluginDeliveryReactionFactoryMetadata {
                            implementation: factory.metadata().implementation.clone(),
                            mode,
                        }
                    })
                })
            })
            .collect()
    }

    pub fn bootstrap_factories(&self) -> anyhow::Result<crate::plugins::PluginBootstrapFactories> {
        let mut factories = crate::plugins::PluginBootstrapFactories::new();
        for plugin in self.plugins.values() {
            for factory in plugin.bootstrap_factories() {
                anyhow::ensure!(
                    factories
                        .insert(factory.metadata().implementation.clone(), factory.clone())
                        .is_none(),
                    "duplicate bootstrap factory"
                );
            }
        }
        Ok(factories)
    }

    /// Every registered provider factory: secret stores, identity providers
    /// and in-process index providers. Identities are unique across plugins.
    pub fn provider_registry(&self) -> anyhow::Result<crate::plugins::ProviderRegistry> {
        let mut registry = crate::plugins::ProviderRegistry::new();
        for plugin in self.plugins.values() {
            registry.register(plugin.provider_entries())?;
        }
        Ok(registry)
    }

    /// Declarations of every registered provider factory.
    pub fn provider_metadata(&self) -> Vec<crate::plugins::ProviderFactoryMetadata> {
        self.plugins
            .values()
            .flat_map(|plugin| {
                plugin
                    .provider_entries()
                    .iter()
                    .map(|entry| entry.metadata().clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The JSON Schema of a registered provider's configuration, for
    /// discovery and documentation.
    pub fn provider_configuration_schema(
        &self,
        category: crate::plugins::ProviderCategory,
        kind: &str,
        version: Option<&str>,
    ) -> anyhow::Result<serde_json::Value> {
        let registry = self.provider_registry()?;
        let metadata = registry.get(category, kind, version)?.metadata();
        Ok(crate::plugins::config::json_schema(
            &metadata.configuration,
            Some(&metadata.details),
        ))
    }

    pub fn transactional_transformer_registry(
        &self,
        middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> anyhow::Result<Arc<drasi_lib::graph::TransactionalTransformerRegistry>> {
        let mut registry = drasi_lib::graph::TransactionalTransformerRegistry::standard(middleware);
        for plugin in self.plugins.values() {
            for factory in plugin.transactional_factories() {
                registry.register(factory)?;
            }
        }
        Ok(Arc::new(registry))
    }

    /// Returns true if no plugin is registered.
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Returns the total number of registered component factories.
    pub fn descriptor_count(&self) -> usize {
        self.plugins
            .values()
            .map(|plugin| plugin.factories().len())
            .sum::<usize>()
    }
}

/// The kinds a plugin provides: component factories,
/// bootstrap factories and provider factories. A factory's presentation
/// falls back, field by field, to the plugin's own presentation.
fn kind_entries(
    plugin: &crate::plugins::PluginLibrary,
) -> Vec<crate::plugin_types::PluginKindEntry> {
    use crate::plugin_types::{PluginCategory, PluginKindEntry};
    let entry = |category: PluginCategory,
                 implementation: &drasi_lib::graph::ImplementationIdentity,
                 configuration_version: String| {
        let factory = plugin.factory_presentation(implementation);
        let shared = plugin.presentation();
        let field = |select: fn(&crate::plugins::Presentation) -> &Option<String>| {
            factory
                .and_then(|presentation| select(presentation).clone())
                .or_else(|| shared.and_then(|presentation| select(presentation).clone()))
        };
        PluginKindEntry {
            category,
            kind: implementation.name.to_string(),
            config_version: configuration_version,
            config_schema_name: implementation.name.to_string(),
            display_name: field(|presentation| &presentation.display_name),
            description: field(|presentation| &presentation.description),
            icon: field(|presentation| &presentation.icon),
        }
    };
    plugin
        .factories()
        .iter()
        .map(|factory| {
            let metadata = factory.metadata();
            entry(
                PluginCategory::Component,
                &metadata.implementation,
                metadata.configuration_version.to_string(),
            )
        })
        .chain(plugin.bootstrap_factories().iter().map(|factory| {
            let metadata = factory.metadata();
            entry(
                PluginCategory::BootstrapProvider,
                &metadata.implementation,
                metadata.configuration_version.to_string(),
            )
        }))
        .chain(plugin.provider_entries().iter().map(|provider| {
            let metadata = provider.metadata();
            entry(
                PluginCategory::from(metadata.category),
                &metadata.implementation,
                metadata.configuration_version.to_string(),
            )
        }))
        .collect()
}

/// Registration identity: the plugin ID and package version.
/// Graph specifications keep the plugin's original implementation identity.
pub fn plugin_id(metadata: &crate::plugins::PluginMetadata) -> String {
    format!("{}@{}", metadata.plugin.id, metadata.plugin.version)
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginRegistry")
            .field("plugins", &self.plugins.keys().collect::<Vec<_>>())
            .field("version", &self.version)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_registry_is_empty() {
        let registry = PluginRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.descriptor_count(), 0);
        assert_eq!(registry.version(), 0);
    }

    #[test]
    fn test_default_trait() {
        let registry = PluginRegistry::default();
        assert!(registry.is_empty());
        assert_eq!(registry.version(), 0);
    }
}
