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
    computation_plugins: std::collections::BTreeMap<String, Arc<crate::computation::PluginLibrary>>,
    /// Monotonically increasing counter incremented on every mutation.
    /// Used by OpenAPI cache invalidation and other version-sensitive consumers.
    version: u64,
}

impl PluginRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self {
            computation_plugins: std::collections::BTreeMap::new(),
            version: 0,
        }
    }

    /// Current mutation version. Incremented on every register operation.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn register_computation_plugin(
        &mut self,
        plugin: Arc<crate::computation::PluginLibrary>,
    ) -> anyhow::Result<Vec<crate::plugin_types::PluginKindEntry>> {
        let id = computation_plugin_id(plugin.metadata());
        anyhow::ensure!(
            !self.computation_plugins.contains_key(&id),
            "native plugin {id} is already registered"
        );
        let mut factories = self.computation_factory_registry()?;
        plugin.register_factories(&mut factories)?;
        let existing = self.computation_bootstrap_factories()?;
        for factory in plugin.bootstrap_factories() {
            anyhow::ensure!(
                !existing.contains_key(&factory.metadata().implementation),
                "native bootstrap factory is already registered"
            );
        }
        self.provider_registry()?
            .register(plugin.provider_entries())?;
        let kinds = computation_kind_entries(&plugin);
        self.computation_plugins.insert(id, plugin);
        self.version += 1;
        Ok(kinds)
    }

    /// Every component, bootstrap and provider kind of the registered
    /// computation-family plugins, with its presentation.
    pub fn computation_kinds(&self) -> Vec<crate::plugin_types::PluginKindEntry> {
        self.computation_plugins
            .values()
            .flat_map(|plugin| computation_kind_entries(plugin))
            .collect()
    }

    pub fn computation_plugin_metadata(&self) -> Vec<crate::computation::PluginMetadata> {
        self.computation_plugins
            .values()
            .map(|plugin| plugin.metadata().clone())
            .collect()
    }

    /// Registered native plugins, including their negotiated configuration details.
    pub fn computation_plugins(
        &self,
    ) -> impl Iterator<Item = &Arc<crate::computation::PluginLibrary>> {
        self.computation_plugins.values()
    }

    /// Resolve an unambiguous loaded query plugin for explicit host registration.
    /// This never substitutes the library's linked reference implementation.
    pub fn query_factory(
        &self,
    ) -> anyhow::Result<Option<Arc<dyn drasi_lib::computation::v1::ComponentFactory>>> {
        crate::computation::select_query_factory(
            self.computation_plugins
                .values()
                .flat_map(|plugin| plugin.factories()),
        )
    }

    pub fn computation_factory_registry(
        &self,
    ) -> anyhow::Result<drasi_lib::computation::v1::FactoryRegistry> {
        let mut registry = drasi_lib::computation::v1::FactoryRegistry::standard();
        for plugin in self.computation_plugins.values() {
            plugin.register_factories(&mut registry)?;
        }
        Ok(registry)
    }

    pub fn computation_bootstrap_metadata(
        &self,
    ) -> Vec<crate::computation::BootstrapFactoryMetadata> {
        self.computation_plugins
            .values()
            .flat_map(|plugin| {
                plugin
                    .bootstrap_factories()
                    .iter()
                    .map(|factory| factory.metadata().clone())
            })
            .collect()
    }

    pub fn computation_consumer_metadata(
        &self,
    ) -> Vec<crate::computation::PluginConsumerFactoryMetadata> {
        self.computation_plugins
            .values()
            .flat_map(|plugin| {
                plugin.factories().iter().filter_map(|factory| {
                    factory.consumer_mode().map(|mode| {
                        crate::computation::PluginConsumerFactoryMetadata {
                            implementation: factory.metadata().implementation.clone(),
                            mode,
                        }
                    })
                })
            })
            .collect()
    }

    pub fn computation_bootstrap_factories(
        &self,
    ) -> anyhow::Result<crate::computation::PluginBootstrapFactories> {
        let mut factories = crate::computation::PluginBootstrapFactories::new();
        for plugin in self.computation_plugins.values() {
            for factory in plugin.bootstrap_factories() {
                anyhow::ensure!(
                    factories
                        .insert(factory.metadata().implementation.clone(), factory.clone())
                        .is_none(),
                    "duplicate native bootstrap factory"
                );
            }
        }
        Ok(factories)
    }

    /// Every registered provider factory: secret stores, identity providers
    /// and in-process index providers. Identities are unique across plugins.
    pub fn provider_registry(&self) -> anyhow::Result<crate::computation::ProviderRegistry> {
        let mut registry = crate::computation::ProviderRegistry::new();
        for plugin in self.computation_plugins.values() {
            registry.register(plugin.provider_entries())?;
        }
        Ok(registry)
    }

    /// Declarations of every registered provider factory.
    pub fn provider_metadata(&self) -> Vec<crate::computation::ProviderFactoryMetadata> {
        self.computation_plugins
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
        category: crate::computation::ProviderCategory,
        kind: &str,
        version: Option<&str>,
    ) -> anyhow::Result<serde_json::Value> {
        let registry = self.provider_registry()?;
        let metadata = registry.get(category, kind, version)?.metadata();
        Ok(crate::computation::configuration_json_schema(
            &metadata.configuration,
            Some(&metadata.details),
        ))
    }

    pub fn transactional_transformer_registry(
        &self,
        middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> anyhow::Result<Arc<drasi_lib::computation::v1::TransactionalTransformerRegistry>> {
        let mut registry =
            drasi_lib::computation::v1::TransactionalTransformerRegistry::standard(middleware);
        for plugin in self.computation_plugins.values() {
            for factory in plugin.transactional_factories() {
                registry.register(factory)?;
            }
        }
        Ok(Arc::new(registry))
    }

    /// Returns true if no plugin is registered.
    pub fn is_empty(&self) -> bool {
        self.computation_plugins.is_empty()
    }

    /// Returns the total number of registered component factories.
    pub fn descriptor_count(&self) -> usize {
        self.computation_plugins
            .values()
            .map(|plugin| plugin.factories().len())
            .sum::<usize>()
    }
}

/// The kinds a computation-family plugin provides: component factories,
/// bootstrap factories and provider factories. A factory's presentation
/// falls back, field by field, to the plugin's own presentation.
fn computation_kind_entries(
    plugin: &crate::computation::PluginLibrary,
) -> Vec<crate::plugin_types::PluginKindEntry> {
    use crate::plugin_types::{PluginCategory, PluginKindEntry};
    let entry = |category: PluginCategory,
                 implementation: &drasi_lib::computation::v1::ImplementationIdentity,
                 configuration_version: String| {
        let factory = plugin.factory_presentation(implementation);
        let shared = plugin.presentation();
        let field = |select: fn(&crate::computation::Presentation) -> &Option<String>| {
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
                PluginCategory::Computation,
                &metadata.implementation,
                metadata.configuration_version.to_string(),
            )
        })
        .chain(plugin.bootstrap_factories().iter().map(|factory| {
            let metadata = factory.metadata();
            entry(
                PluginCategory::Bootstrap,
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

/// Native registration identity includes the ABI family and package version.
/// Graph specifications keep the plugin's original implementation identity.
pub fn computation_plugin_id(metadata: &crate::computation::PluginMetadata) -> String {
    format!(
        "computation:{}@{}",
        metadata.plugin.id, metadata.plugin.version
    )
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginRegistry")
            .field(
                "computation_plugins",
                &self.computation_plugins.keys().collect::<Vec<_>>(),
            )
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
