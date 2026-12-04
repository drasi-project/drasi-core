// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A query run by the query plugin in a graph, with the optional resources
//! the in-process evaluator used to receive directly.

use std::sync::Arc;

use drasi_core::graph::{InMemoryIndexProvider, IndexProvider};
use drasi_lib::graph::*;

pub struct Bindings {
    pub provider: Arc<dyn IndexProvider>,
    pub publication: QueryPublicationMode,
    pub progress: Option<Arc<QuerySourceProgress>>,
    pub bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
    pub catalog: Option<QueryResultsCatalog>,
    pub configuration: serde_json::Map<String, serde_json::Value>,
    pub factory: Option<Arc<dyn ComponentFactory>>,
    pub scheduling: Option<Arc<QuerySchedulingResource>>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            provider: Arc::new(InMemoryIndexProvider),
            publication: QueryPublicationMode::Atomic,
            progress: None,
            bootstrap: None,
            catalog: None,
            configuration: serde_json::Map::new(),
            factory: None,
            scheduling: None,
        }
    }
}

impl Bindings {
    pub fn provider(mut self, provider: Arc<dyn IndexProvider>) -> Self {
        self.provider = provider;
        self
    }
    pub fn publication(mut self, publication: QueryPublicationMode) -> Self {
        self.publication = publication;
        self
    }
    pub fn progress(mut self, progress: Arc<QuerySourceProgress>) -> Self {
        self.progress = Some(progress);
        self
    }
    pub fn bootstrap(mut self, bootstrap: Arc<dyn SubscriberBootstrapProvider>) -> Self {
        self.bootstrap = Some(bootstrap);
        self
    }
    pub fn catalog(mut self, catalog: QueryResultsCatalog) -> Self {
        self.catalog = Some(catalog);
        self
    }
    pub fn scheduling(mut self, scheduling: Arc<QuerySchedulingResource>) -> Self {
        self.scheduling = Some(scheduling);
        self
    }
    /// Use another query plugin's query factory.
    pub fn factory(mut self, factory: Arc<dyn ComponentFactory>) -> Self {
        self.factory = Some(factory);
        self
    }
    pub fn set(mut self, key: &str, value: serde_json::Value) -> Self {
        self.configuration.insert(key.to_owned(), value);
        self
    }
    /// Set the query's execution settings (its `joins`, `middleware`,
    /// `inputs`, `result` and `sourceTransactions` fields).
    pub fn execution(mut self, execution: &QueryExecutionSettings) -> Self {
        self.configuration.extend(
            drasi_query_common::query_execution_fields(execution).expect("execution settings"),
        );
        self
    }
}

pub fn specification(
    definition: &ContinuousQueryDefinition,
    bindings: &Bindings,
) -> anyhow::Result<ComponentSpecification> {
    let mut configuration = serde_json::json!({
        "query": definition.query,
        "stream": definition.output_stream.as_str(),
        "language": match definition.language {
            GraphQueryLanguage::Cypher => "cypher",
            GraphQueryLanguage::Gql => "gql",
        },
        "outboxCapacity": definition.outbox_capacity.get(),
        "publication": match bindings.publication {
            QueryPublicationMode::Atomic => "atomic",
            QueryPublicationMode::NonAtomic => "nonAtomic",
        },
    });
    for (key, value) in &bindings.configuration {
        configuration[key] = value.clone();
    }
    bindings
        .factory
        .clone()
        .unwrap_or_else(super::query_factory)
        .specification_from_config(definition.id.clone(), configuration)
}

fn resource(kind: &str, definition: &ContinuousQueryDefinition) -> anyhow::Result<ResourceId> {
    Ok(ResourceId::try_new(format!("{kind}/{}", definition.id))?)
}

/// Declare `definition` as a plugin query with its bound resources; its
/// output stream is bound to its `out` port.
pub fn add(
    mut builder: GraphBuilder,
    name: ComponentName,
    definition: &ContinuousQueryDefinition,
    bindings: Bindings,
) -> anyhow::Result<GraphBuilder> {
    let mut specification = specification(definition, &bindings)?;
    let factory = bindings
        .factory
        .clone()
        .unwrap_or_else(super::query_factory);
    let indexes = resource("query-indexes", definition)?;
    let handle = QueryIndexProviderResource::handle(ResourceRole::IndexBackend, bindings.provider);
    let capabilities = handle.capabilities();
    builder = builder
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: Arc::from(format!("query-indexes:{}", definition.id)),
        })?
        .provide_resource(indexes.clone(), handle)?;
    specification
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes]);
    if let Some(progress) = bindings.progress {
        let id = resource("query-progress", definition)?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::Checkpoint,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-progress:{}", definition.id)),
            })?
            .provide_resource(
                id.clone(),
                ResourceHandle::new(
                    ResourceRole::Checkpoint,
                    Arc::new(QuerySourceProgressResource(progress)),
                )
                .with_capabilities(capabilities),
            )?;
        specification
            .dependencies
            .insert(Arc::from("source_progress"), vec![id]);
    }
    if let Some(bootstrap) = bindings.bootstrap {
        let id = resource("query-bootstrap", definition)?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::Bootstrap,
                ownership: ResourceOwnership::Graph,
                binding: Arc::from(format!("query-bootstrap:{}", definition.id)),
            })?
            .provide_resource(
                id.clone(),
                ResourceHandle::new(
                    ResourceRole::Bootstrap,
                    Arc::new(QueryBootstrapResource(bootstrap)),
                ),
            )?;
        specification
            .dependencies
            .insert(Arc::from("bootstrap"), vec![id]);
    }
    if let Some(scheduling) = bindings.scheduling {
        let id = resource("query-scheduling", definition)?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::FutureQueue,
                ownership: ResourceOwnership::Graph,
                binding: Arc::from(format!("query-scheduling:{}", definition.id)),
            })?
            .provide_resource(id.clone(), scheduling.resource())?;
        specification
            .dependencies
            .insert(Arc::from("scheduling"), vec![id]);
    }
    if let Some(catalog) = bindings.catalog {
        let id = resource("query-catalog", definition)?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role: ResourceRole::QueryCatalog,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-catalog:{}", definition.id)),
            })?
            .provide_resource(
                id.clone(),
                ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog)),
            )?;
        specification
            .dependencies
            .insert(Arc::from("catalog"), vec![id]);
    }
    let output = Endpoint::new(definition.id.clone(), PortId::try_new("out")?);
    Ok(builder
        .component(name, specification, factory)
        .bind_stream(output, definition.output_stream.clone()))
}

/// The rows of `query`'s current result snapshot, as JSON.
pub async fn rows(
    catalog: &QueryResultsCatalog,
    query: &ComponentId,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let snapshot = catalog
        .snapshot(query, std::time::Duration::from_secs(5))
        .await?;
    Ok(
        QueryChangeCodec::snapshot_json_rows(&snapshot.projector, snapshot.rows)?
            .map(|(_, row)| row)
            .collect(),
    )
}
