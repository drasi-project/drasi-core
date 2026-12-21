// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host's registered plugins supply to an instance.

use std::sync::Arc;

/// The factories, providers and resources a host's registered plugins
/// supply to a DrasiLib instance, all set at once by
/// [`DrasiLibBuilder::with_plugins`](super::DrasiLibBuilder::with_plugins).
///
/// DrasiLib never loads plugins. A host implements this trait over its own
/// plugin registry; the Host SDK's `PluginRegistry` implements it. Each
/// method derives its object from the plugins registered when the builder
/// calls it.
pub trait PluginSet {
    /// The standard component factories and every registered plugin's, for
    /// [`DrasiLibBuilder::with_component_factories`](super::DrasiLibBuilder::with_component_factories).
    ///
    /// # Errors
    ///
    /// Returns an error if two factories have the same kind and version.
    fn component_factories(&self) -> anyhow::Result<crate::graph::FactoryRegistry>;

    /// The provider factories for stores, secret stores and identity
    /// providers, for
    /// [`DrasiLibBuilder::with_provider_registry`](super::DrasiLibBuilder::with_provider_registry).
    ///
    /// # Errors
    ///
    /// Returns an error if two plugins register the same provider.
    fn provider_factories(&self) -> anyhow::Result<crate::definition::ProviderRegistry>;

    /// The resolver of the resources that managed definitions require, for
    /// [`DrasiLibBuilder::with_management_resources`](super::DrasiLibBuilder::with_management_resources).
    ///
    /// # Errors
    ///
    /// Returns an error if the resources cannot be derived from the plugins.
    fn management_resources(
        &self,
    ) -> anyhow::Result<Arc<dyn crate::management::ManagementResourceResolver>>;

    /// The query factory of the registered plugins, if one provides it, for
    /// [`DrasiLibBuilder::with_query_factory`](super::DrasiLibBuilder::with_query_factory).
    ///
    /// # Errors
    ///
    /// Returns an error if several registered factories support query
    /// authoring.
    fn query_factory(&self) -> anyhow::Result<Option<Arc<dyn crate::graph::ComponentFactory>>>;
}

/// What a [`PluginSet`] supplied, derived when `with_plugins` was called.
pub(super) struct PluginParts {
    pub(super) factories: crate::graph::FactoryRegistry,
    pub(super) providers: crate::definition::ProviderRegistry,
    pub(super) resources: Arc<dyn crate::management::ManagementResourceResolver>,
    pub(super) query_factory: Option<Arc<dyn crate::graph::ComponentFactory>>,
}

impl PluginParts {
    /// Derives every part now; the first failure is the builder's error.
    pub(super) fn derive(plugins: &(impl PluginSet + ?Sized)) -> crate::error::Result<Self> {
        let derive = || -> anyhow::Result<Self> {
            Ok(Self {
                factories: plugins.component_factories()?,
                providers: plugins.provider_factories()?,
                resources: plugins.management_resources()?,
                query_factory: plugins.query_factory()?,
            })
        };
        derive().map_err(|error| {
            crate::error::DrasiError::invalid_config_cause(
                error.context("the registered plugins' factories and resources"),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plugins that supply the standard factories and nothing else, or fail
    /// to supply the factories.
    struct Plugins {
        fail: bool,
    }

    impl PluginSet for Plugins {
        fn component_factories(&self) -> anyhow::Result<crate::graph::FactoryRegistry> {
            anyhow::ensure!(!self.fail, "duplicate factory test/kind");
            Ok(crate::graph::FactoryRegistry::standard())
        }

        fn provider_factories(&self) -> anyhow::Result<crate::definition::ProviderRegistry> {
            Ok(Default::default())
        }

        fn management_resources(
            &self,
        ) -> anyhow::Result<Arc<dyn crate::management::ManagementResourceResolver>> {
            Ok(Arc::new(crate::management::NoManagementResources))
        }

        fn query_factory(&self) -> anyhow::Result<Option<Arc<dyn crate::graph::ComponentFactory>>> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn a_failure_to_derive_is_returned_by_build() {
        let error = crate::DrasiLib::builder()
            .with_plugins(&Plugins { fail: true })
            .build()
            .await
            .err()
            .expect("the failure is returned by build");
        let message = error.to_string();
        assert!(
            message.contains("the registered plugins' factories and resources")
                && message.contains("duplicate factory test/kind"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn calling_with_plugins_again_replaces_the_earlier_call() -> anyhow::Result<()> {
        let core = crate::DrasiLib::builder()
            .with_plugins(&Plugins { fail: true })
            .with_plugins(&Plugins { fail: false })
            .build()
            .await?;
        core.shutdown().await.result?;
        Ok(())
    }
}
