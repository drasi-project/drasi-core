// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Instances with Continuous Query entries ([`drasi_lib::Query`]) for tests
//! that declare a query and read no result: the scripted components and the
//! real query component, all on the component contract.

#![allow(dead_code)]

use super::HostAccess as _;
use std::sync::Arc;

use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::builder::PluginSet;
use drasi_lib::definition::ProviderRegistry;
use drasi_lib::graph::ComponentTypeRegistry;
use drasi_lib::management::ManagementResourceResolver;
use drasi_scripted_components::{ScriptedModel, ScriptedReaction, ScriptedSource};

use super::definition::host_resources;

/// What a host's registered plugins supply, as a host gives it to
/// [`drasi_lib::DrasiLibBuilder::with_plugins`]: no component type, no kind of
/// a provider and the host's resolver, unless the test gives its own.
pub struct Plugins {
    kinds: ComponentTypeRegistry,
    providers: ProviderRegistry,
    resources: Arc<dyn ManagementResourceResolver>,
}

impl Plugins {
    /// The resolver `resources`.
    pub fn new(resources: Arc<dyn ManagementResourceResolver>) -> Self {
        Self {
            kinds: ComponentTypeRegistry::default(),
            providers: ProviderRegistry::new(),
            resources,
        }
    }

    /// With these component types.
    pub fn kinds(self, kinds: ComponentTypeRegistry) -> Self {
        Self { kinds, ..self }
    }

    /// With these kinds of a provider.
    pub fn providers(self, providers: ProviderRegistry) -> Self {
        Self { providers, ..self }
    }
}

impl Default for Plugins {
    fn default() -> Self {
        Self::new(Arc::new(host_resources()))
    }
}

impl PluginSet for Plugins {
    fn component_types(&self) -> anyhow::Result<ComponentTypeRegistry> {
        Ok(self.kinds.clone())
    }
    fn provider_factories(&self) -> anyhow::Result<ProviderRegistry> {
        Ok(self.providers.clone())
    }
    fn management_resources(&self) -> anyhow::Result<Arc<dyn ManagementResourceResolver>> {
        Ok(self.resources.clone())
    }
}

/// A builder with the scripted kinds, the query and the host's resolver.
pub fn builder() -> drasi_lib::DrasiLibBuilder {
    drasi_lib::DrasiLib::builder()
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedReaction>()
        .with_component::<ContinuousQuery>()
        .with_plugins(&Plugins::default())
}

/// Builds an instance and then adds Continuous Query entries to it, each
/// once the graph has declared the one before: the entry form of building
/// with queries.
#[allow(async_fn_in_trait)]
pub trait BuildWithModels {
    /// Builds the instance, then adds each `(name, query)` in order and
    /// waits until the graph declares it.
    async fn build_with_models<'a>(
        self,
        models: impl IntoIterator<Item = (&'a str, drasi_lib::Query)>,
    ) -> anyhow::Result<drasi_lib::DrasiLib>;
}

impl BuildWithModels for drasi_lib::DrasiLibBuilder {
    async fn build_with_models<'a>(
        self,
        models: impl IntoIterator<Item = (&'a str, drasi_lib::Query)>,
    ) -> anyhow::Result<drasi_lib::DrasiLib> {
        let core = self.build().await?;
        for (name, model) in models {
            core.add_continuous_model(name, model).await?;
            declared(&core, name).await?;
        }
        Ok(core)
    }
}

/// Waits until the graph declares the component `name` of the accepted
/// configuration.
pub async fn declared(core: &drasi_lib::DrasiLib, name: &str) -> anyhow::Result<()> {
    let id = core
        .configuration()?
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .ok_or_else(|| anyhow::anyhow!("nothing is declared as {name}"))?;
    let mut publications = core.graph_control()?.inspector().subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if publications
                .borrow_and_update()
                .desired
                .component_by_id(&id)
                .is_some()
            {
                return Ok::<_, anyhow::Error>(());
            }
            publications.changed().await?;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("the graph did not declare {name}"))?
}
