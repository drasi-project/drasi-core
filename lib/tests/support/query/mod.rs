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

/// The query plugin's factory (`drasi.continuous-model/query`), which accepts
/// `QueryConfig` declarations.
pub fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| plugin().query_factory().expect("query factory"))
        .clone()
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

/// A builder whose instance runs queries through the plugin.
pub fn builder() -> drasi_lib::DrasiLibBuilder {
    drasi_lib::DrasiLib::builder().with_query_factory(query_factory())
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
