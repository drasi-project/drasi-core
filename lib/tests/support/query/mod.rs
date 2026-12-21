// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The continuous query plugin (`drasi-continuous-model-query`),
//! loaded statically, for tests that run queries.

#![allow(dead_code)]

pub mod plugin_query;

use std::sync::{Arc, OnceLock};

use drasi_core::graph::StateStore;
use drasi_host_sdk::plugins::PluginLibrary;
use drasi_lib::graph::{
    ComponentFactory, ComponentName, ComponentSpecification, ContinuousQueryDefinition,
    FactoryRegistry, GraphBuilder, GraphResult, ImplementationIdentity, QueryPublicationMode,
    QueryStateStoreResource, ResourceId, ResourceOwnership, ResourcePurpose, ResourceSpecification,
};

fn plugin() -> &'static Arc<PluginLibrary> {
    static PLUGIN: OnceLock<Arc<PluginLibrary>> = OnceLock::new();
    PLUGIN.get_or_init(|| {
        PluginLibrary::from_definition(
            drasi_continuous_model_query::plugin().expect("query plugin definition"),
        )
        .expect("query plugin ABI")
    })
}

/// The query plugin's factory (`drasi.continuous-model/query`).
pub fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| plugin().query_factory().expect("query factory"))
        .clone()
}

/// A host's plugin registry with the query plugin registered, as a host
/// gives it to [`drasi_lib::DrasiLibBuilder::with_plugins`].
pub fn plugins() -> drasi_host_sdk::PluginRegistry {
    let mut plugins = drasi_host_sdk::PluginRegistry::new();
    plugins
        .register_plugin(plugin().clone())
        .expect("query plugin registration");
    plugins
}

/// The query factory's implementation identity.
pub fn query_implementation() -> ImplementationIdentity {
    query_factory().descriptor().implementation.clone()
}

/// The standard registry plus the query plugin's factories.
pub fn registry() -> FactoryRegistry {
    let mut registry = FactoryRegistry::standard();
    plugin()
        .register_factories(&mut registry)
        .expect("query plugin factories");
    registry
}

/// A builder whose instance runs Continuous Query entries
/// ([`drasi_lib::Query`]) through the plugin: the standard kinds, the query
/// plugin's kinds and the host's resolver.
pub fn builder() -> drasi_lib::DrasiLibBuilder {
    drasi_lib::DrasiLib::builder()
        .with_component_factories(registry())
        .with_management_resources(Arc::new(
            drasi_host_sdk::management::HostManagementResources::new(
                &drasi_host_sdk::PluginRegistry::new(),
                Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
            )
            .expect("host resources"),
        ))
}

/// The specification of a query declared directly in a graph.
pub fn query_specification(
    definition: &ContinuousQueryDefinition,
    publication: QueryPublicationMode,
) -> GraphResult<ComponentSpecification> {
    query_specification_with_recovery(definition, publication, None)
}

/// [`query_specification`] with an explicit `recovery` policy.
pub fn query_specification_with_recovery(
    definition: &ContinuousQueryDefinition,
    publication: QueryPublicationMode,
    recovery: Option<&str>,
) -> GraphResult<ComponentSpecification> {
    let mut config = serde_json::json!({
                "query": definition.query,
                "stream": definition.output_stream.as_str(),
                "language": match definition.language {
                    drasi_lib::graph::GraphQueryLanguage::Cypher => "cypher",
                    drasi_lib::graph::GraphQueryLanguage::Gql => "gql",
                },
                "outboxCapacity": definition.outbox_capacity.get(),
                "publication": match publication {
                    QueryPublicationMode::Atomic => "atomic",
                    QueryPublicationMode::NonAtomic => "nonAtomic",
                },
    });
    if let Some(recovery) = recovery {
        config["recovery"] = recovery.into();
    }
    query_factory()
        .specification_from_config(definition.id.clone(), config.into())
        .map_err(|source| drasi_lib::graph::GraphError::Topology {
            reason: "invalid query specification".into(),
            source: Some(source),
        })
}

/// Declare `definition` as a plugin query in `builder`, with its index
/// provider as the query's `indexes` resource. The query's output stream is
/// bound to its `out` port.
pub fn add_query(
    builder: GraphBuilder,
    name: ComponentName,
    definition: &ContinuousQueryDefinition,
    provider: Arc<dyn StateStore>,
    publication: QueryPublicationMode,
) -> GraphResult<GraphBuilder> {
    let indexes = ResourceId::try_new(format!("query-indexes/{}", definition.id))?;
    let mut specification = query_specification(definition, publication)?;
    specification
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes.clone()]);
    let output = drasi_lib::graph::Endpoint::new(
        definition.id.clone(),
        drasi_lib::graph::PortId::try_new("out")?,
    );
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: Arc::from(format!("query-indexes:{}", definition.id)),
        })?
        .provide_resource(
            indexes,
            QueryStateStoreResource::handle(ResourcePurpose::StateStore, provider),
        )?
        .component(name, specification, query_factory())
        .bind_stream(output, definition.output_stream.clone()))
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
    let mut publications = core.inspect_graph()?.subscribe();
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

/// Declares the store `name` as `kind: drasi.state-store/application`, so
/// that a query entry names it; the builder's `with_state_store` supplies it.
pub async fn declare_application_store(
    core: &drasi_lib::DrasiLib,
    name: &str,
) -> anyhow::Result<()> {
    use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
    let definition = GraphDefinition::from_yaml(&format!(
        "version: 1\nstateStores:\n  {name}: {{kind: drasi.state-store/application}}\n"
    ))?;
    core.apply(drasi_lib::management::Request::merge(definition))
        .await?;
    Ok(())
}
