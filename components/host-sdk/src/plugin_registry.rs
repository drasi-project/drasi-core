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
//! component, bootstrap, continuous model and provider factory registries a
//! DrasiLib instance uses.
//!
//! This registry supports runtime mutation (registration) and
//! should be wrapped in `Arc<RwLock<PluginRegistry>>` for concurrent access.
//!
//! Registering a plugin is a Host operation and returns
//! [`HostError`](crate::HostError). The methods that derive factories and
//! registries from registered plugins build graph components and return
//! `anyhow::Result`, like the other component building blocks.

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

    /// Registers a loaded plugin and returns the kinds it provides.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::HostError`] of kind `Load` if the plugin is already
    /// registered or one of its component, bootstrap or provider kinds
    /// conflicts with a registered one; the registry is then unchanged.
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

    /// Returns the metadata of every registered plugin.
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

    /// Returns the query factory of the registered plugins, if one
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

    /// Returns a component factory registry with the standard factories and
    /// every registered plugin's component factories, for
    /// [`drasi_lib::DrasiLibBuilder::with_component_factories`].
    ///
    /// # Errors
    ///
    /// Returns an error if two factories have the same kind and version.
    pub fn factory_registry(&self) -> anyhow::Result<drasi_lib::graph::FactoryRegistry> {
        let mut registry = drasi_lib::graph::FactoryRegistry::standard();
        for plugin in self.plugins.values() {
            plugin.register_factories(&mut registry)?;
        }
        Ok(registry)
    }

    /// Returns the metadata of every registered bootstrap provider factory.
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

    /// Returns the kind and delivery mode of every registered delivery reaction factory.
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

    /// Returns every registered bootstrap provider factory, by implementation.
    ///
    /// # Errors
    ///
    /// Returns an error if two plugins register the same bootstrap kind.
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

    /// Returns every registered provider factory: secret stores, identity
    /// providers and in-process index providers.
    ///
    /// Identities are unique across plugins.
    ///
    /// # Errors
    ///
    /// Returns an error if two plugins register the same provider identity.
    pub fn provider_registry(&self) -> anyhow::Result<crate::plugins::ProviderRegistry> {
        let mut registry = crate::plugins::ProviderRegistry::new();
        for plugin in self.plugins.values() {
            registry.register(plugin.provider_entries())?;
        }
        Ok(registry)
    }

    /// Returns the declarations of every registered provider factory.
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

    /// Returns the JSON Schema of a registered provider's configuration, for
    /// discovery and documentation.
    ///
    /// # Errors
    ///
    /// Returns an error if no provider of this category, kind and version is
    /// registered.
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

    /// Returns a transactional continuous model registry with the standard
    /// continuous models and every registered plugin's transactional factories.
    ///
    /// # Errors
    ///
    /// Returns an error if two factories have the same kind.
    pub fn transactional_continuous_model_registry(
        &self,
        middleware: Arc<drasi_core::middleware::MiddlewareTypeRegistry>,
    ) -> anyhow::Result<Arc<drasi_lib::graph::TransactionalContinuousModelRegistry>> {
        let mut registry =
            drasi_lib::graph::TransactionalContinuousModelRegistry::standard(middleware);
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

/// The registered plugins, for [`drasi_lib::DrasiLibBuilder::with_plugins`]:
/// their factories, their providers, [`HostManagementResources`] with the
/// middleware kinds this build links
/// ([`linked_middleware_registry`](crate::management::linked_middleware_registry)),
/// and their query factory.
///
/// [`HostManagementResources`]: crate::management::HostManagementResources
impl drasi_lib::PluginSet for PluginRegistry {
    fn component_factories(&self) -> anyhow::Result<drasi_lib::graph::FactoryRegistry> {
        self.factory_registry()
    }

    fn provider_factories(&self) -> anyhow::Result<drasi_lib::definition::ProviderRegistry> {
        self.provider_registry()?.definition_registry()
    }

    fn management_resources(
        &self,
    ) -> anyhow::Result<Arc<dyn drasi_lib::management::ManagementResourceResolver>> {
        Ok(Arc::new(crate::management::HostManagementResources::new(
            self,
            crate::management::linked_middleware_registry(),
        )?))
    }

    fn query_factory(&self) -> anyhow::Result<Option<Arc<dyn drasi_lib::graph::ComponentFactory>>> {
        PluginRegistry::query_factory(self)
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
    fn linked_middleware_matches_the_statically_linked_query_plugin() {
        let linked = crate::management::linked_middleware_registry();
        let plugin = drasi_continuous_query::default_middleware_registry();
        let mut kinds = linked.kinds();
        kinds.sort_unstable();
        let mut expected = plugin.kinds();
        expected.sort_unstable();
        assert!(
            !kinds.is_empty(),
            "the query plugin enables middleware kinds"
        );
        assert_eq!(kinds, expected);
    }

    #[test]
    fn the_plugin_set_derives_from_the_registered_plugins() -> anyhow::Result<()> {
        use drasi_lib::PluginSet;

        let mut registry = PluginRegistry::new();
        assert!(PluginSet::query_factory(&registry)?.is_none());
        registry.register_plugin(crate::plugins::PluginLibrary::from_definition(
            drasi_continuous_query::plugin()?,
        )?)?;
        let factory = PluginSet::query_factory(&registry)?.expect("the query plugin's factory");
        assert_eq!(
            factory.descriptor().implementation.name.to_string(),
            drasi_continuous_query::QUERY_INDEXED
        );
        assert!(registry
            .component_factories()?
            .get_by_name(drasi_continuous_query::QUERY_INDEXED, None)
            .is_ok());
        registry.provider_factories()?;
        registry.management_resources()?;
        Ok(())
    }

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
