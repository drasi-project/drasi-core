// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The continuous query plugin (`drasi-transformer-query`),
//! loaded statically, for tests that run queries.

#![allow(dead_code)]

pub mod plugin_query;

use std::sync::{Arc, OnceLock};

use drasi_core::computation::ComputationIndexProvider;
use drasi_host_sdk::computation::PluginLibrary;
use drasi_lib::computation::v1::{
    ComponentFactory, ComponentName, ComponentSpecification, ComputationGraphBuilder,
    ContinuousQueryDefinition, FactoryRegistry, GraphResult, ImplementationIdentity,
    QueryIndexProviderResource, QueryPublicationMode, ResourceId, ResourceOwnership, ResourceRole,
    ResourceSpecification,
};

fn plugin() -> &'static Arc<PluginLibrary> {
    static PLUGIN: OnceLock<Arc<PluginLibrary>> = OnceLock::new();
    PLUGIN.get_or_init(|| {
        PluginLibrary::from_definition(
            drasi_transformer_query::plugin().expect("query plugin definition"),
        )
        .expect("query plugin ABI")
    })
}

/// The `QueryConfig` authoring factory (`drasi.query/continuous`) around the
/// plugin's indexed query factory.
pub fn query_factory() -> Arc<dyn ComponentFactory> {
    static FACTORY: OnceLock<Arc<dyn ComponentFactory>> = OnceLock::new();
    FACTORY
        .get_or_init(|| plugin().query_factory().expect("query authoring factory"))
        .clone()
}

/// The authoring factory's implementation identity.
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
    query_factory()
        .specification_from_config(
            definition.id.clone(),
            serde_json::json!({
                "query": definition.query,
                "stream": definition.output_stream.as_str(),
                "language": match definition.language {
                    drasi_lib::computation::v1::ComputationQueryLanguage::Cypher => "cypher",
                    drasi_lib::computation::v1::ComputationQueryLanguage::Gql => "gql",
                },
                "outbox_capacity": definition.outbox_capacity.get(),
                "publication": match publication {
                    QueryPublicationMode::Atomic => "atomic",
                    QueryPublicationMode::NonAtomic => "non_atomic",
                },
            }),
        )
        .map_err(|source| drasi_lib::computation::v1::GraphError::Topology {
            reason: format!("{source:#}"),
        })
}

/// Declare `definition` as a plugin query in `builder`, with its index
/// provider as the query's `indexes` resource. The query's output stream is
/// bound to its `out` port.
pub fn add_query(
    builder: ComputationGraphBuilder,
    name: ComponentName,
    definition: &ContinuousQueryDefinition,
    provider: Arc<dyn ComputationIndexProvider>,
    publication: QueryPublicationMode,
) -> GraphResult<ComputationGraphBuilder> {
    let indexes = ResourceId::try_new(format!("query-indexes/{}", definition.id))?;
    let mut specification = query_specification(definition, publication)?;
    specification
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes.clone()]);
    let output = drasi_lib::computation::v1::Endpoint::new(
        definition.id.clone(),
        drasi_lib::computation::v1::PortId::try_new("out")?,
    );
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: Arc::from(format!("query-indexes:{}", definition.id)),
        })?
        .provide_resource(
            indexes,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider),
        )?
        .component(name, specification, query_factory())
        .bind_stream(output, definition.output_stream.clone()))
}
