// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host's registered plugins supply to an instance.

use std::sync::Arc;

/// The component types, providers and resources a host's registered plugins
/// supply to a DrasiLib instance, all set at once by
/// [`DrasiLibBuilder::with_plugins`](super::DrasiLibBuilder::with_plugins).
///
/// DrasiLib never loads plugins. A host implements this trait over its own
/// plugin registry; the Host SDK's `PluginRegistry` implements it. Each
/// method derives its object from the plugins registered when the builder
/// calls it.
pub trait PluginSet {
    /// The standard component types and every registered plugin's.
    ///
    /// # Errors
    ///
    /// Returns an error if two component types have the same kind and version.
    fn component_types(&self) -> anyhow::Result<crate::graph::ComponentTypeRegistry>;

    /// The provider factories for stores, secret stores and identity
    /// providers.
    ///
    /// # Errors
    ///
    /// Returns an error if two plugins register the same provider.
    fn provider_factories(&self) -> anyhow::Result<crate::definition::ProviderRegistry>;

    /// The resolver of the resources that managed definitions require.
    ///
    /// # Errors
    ///
    /// Returns an error if the resources cannot be derived from the plugins.
    fn management_resources(
        &self,
    ) -> anyhow::Result<Arc<dyn crate::management::ManagementResourceResolver>>;
}

/// What a [`PluginSet`] supplied, derived when `with_plugins` was called.
pub(super) struct PluginParts {
    pub(super) component_types: crate::graph::ComponentTypeRegistry,
    pub(super) providers: crate::definition::ProviderRegistry,
    pub(super) resources: Arc<dyn crate::management::ManagementResourceResolver>,
}

impl PluginParts {
    /// Derives every part now; the first failure is the builder's error.
    pub(super) fn derive(plugins: &(impl PluginSet + ?Sized)) -> crate::error::Result<Self> {
        let derive = || -> anyhow::Result<Self> {
            Ok(Self {
                component_types: plugins.component_types()?,
                providers: plugins.provider_factories()?,
                resources: plugins.management_resources()?,
            })
        };
        derive().map_err(|error| {
            crate::error::DrasiError::invalid_config_cause(
                error.context("the registered plugins' component types and resources"),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plugins that supply the standard component types and nothing else, or fail
    /// to supply the component types.
    struct Plugins {
        fail: bool,
    }

    impl PluginSet for Plugins {
        fn component_types(&self) -> anyhow::Result<crate::graph::ComponentTypeRegistry> {
            anyhow::ensure!(!self.fail, "duplicate kind test/kind");
            Ok(crate::graph::ComponentTypeRegistry::default())
        }

        fn provider_factories(&self) -> anyhow::Result<crate::definition::ProviderRegistry> {
            Ok(Default::default())
        }

        fn management_resources(
            &self,
        ) -> anyhow::Result<Arc<dyn crate::management::ManagementResourceResolver>> {
            Ok(Arc::new(crate::management::NoManagementResources))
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
            message.contains("the registered plugins' component types and resources")
                && message.contains("duplicate kind test/kind"),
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
