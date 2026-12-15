// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A query run by the query plugin in a graph, with its optional resources
//! bound directly.

use std::sync::Arc;

use drasi_core::graph::{InMemoryIndexProvider, IndexProvider};
use drasi_lib::graph::*;

pub struct Bindings {
    pub provider: Arc<dyn IndexProvider>,
    pub publication: QueryPublicationMode,
    pub progress: Option<Arc<QuerySourceProgress>>,
    pub bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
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
        .specification_from_config(definition.id.clone(), configuration.into())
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
    let handle = QueryIndexProviderResource::handle(ResourcePurpose::StateStore, bindings.provider);
    let capabilities = handle.claims().to_vec();
    builder = builder
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            purpose: ResourcePurpose::StateStore,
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
                purpose: ResourcePurpose::Checkpoint,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-progress:{}", definition.id)),
            })?
            .provide_resource(
                id.clone(),
                ResourceHandle::new(
                    ResourcePurpose::Checkpoint,
                    Arc::new(QuerySourceProgressResource(progress)),
                )
                .with_claims(capabilities),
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
                purpose: ResourcePurpose::Bootstrap,
                ownership: ResourceOwnership::Graph,
                binding: Arc::from(format!("query-bootstrap:{}", definition.id)),
            })?
            .provide_resource(
                id.clone(),
                ResourceHandle::new(
                    ResourcePurpose::Bootstrap,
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
                purpose: ResourcePurpose::FutureQueue,
                ownership: ResourceOwnership::Graph,
                binding: Arc::from(format!("query-scheduling:{}", definition.id)),
            })?
            .provide_resource(id.clone(), scheduling.resource())?;
        specification
            .dependencies
            .insert(Arc::from("scheduling"), vec![id]);
    }
    let output = Endpoint::new(definition.id.clone(), PortId::try_new("out")?);
    Ok(builder
        .component(name, specification, factory)
        .bind_stream(output, definition.output_stream.clone()))
}

/// A query's current results, read from its output in the graph.
pub struct Results {
    /// The result records by identity.
    pub rows: im::HashMap<RecordId, Record>,
    /// The output sequence the results reflect.
    pub as_of_sequence: u64,
    /// The output's dataset.
    pub dataset: String,
}

impl Results {
    /// Each result's properties, as JSON.
    pub fn json(&self) -> anyhow::Result<Vec<serde_json::Value>> {
        let projector = ResultNodeProjector::try_new(&self.dataset, None)?;
        Ok(
            QueryChangeCodec::snapshot_json_rows(&projector, self.rows.clone())?
                .map(|(_, row)| row)
                .collect(),
        )
    }
}

/// The `out` port of `query` in the graph `control` runs.
pub fn output(control: &GraphControl, query: &ComponentId) -> anyhow::Result<OutputHandle> {
    Ok(OutputCatalogue::new(control.clone())
        .resolve(&OutputEndpoint::new(query.clone(), PortId::try_new("out")?))?)
}

/// The current results of `query`, once its output is ready (within
/// `timeout`).
pub async fn snapshot_within(
    control: &GraphControl,
    query: &ComponentId,
    timeout: std::time::Duration,
) -> anyhow::Result<Results> {
    let snapshot = tokio::time::timeout(timeout, async {
        loop {
            let read = match OutputCatalogue::new(control.clone())
                .resolve(&OutputEndpoint::new(query.clone(), PortId::try_new("out")?))
            {
                Ok(handle) => handle.snapshot().await,
                Err(error) => Err(error),
            };
            match read {
                Err(OutputReadError::NotReady(_)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await
                }
                result => return Ok::<_, anyhow::Error>(result?),
            }
        }
    })
    .await??;
    Ok(Results {
        rows: snapshot.records().clone(),
        as_of_sequence: snapshot.cursor().sequence(),
        dataset: snapshot.dataset().to_owned(),
    })
}

/// The current results of `query`, once its output is ready (within five
/// seconds).
pub async fn snapshot(control: &GraphControl, query: &ComponentId) -> anyhow::Result<Results> {
    snapshot_within(control, query, std::time::Duration::from_secs(5)).await
}

/// The rows of `query`'s current results, as JSON.
pub async fn rows(
    control: &GraphControl,
    query: &ComponentId,
) -> anyhow::Result<Vec<serde_json::Value>> {
    snapshot(control, query).await?.json()
}

/// The output `query` retains after its output sequence `after`, once its
/// output is ready (within five seconds).
pub async fn replay(
    control: &GraphControl,
    query: &ComponentId,
    after: u64,
) -> anyhow::Result<Vec<ChangeEnvelope>> {
    replay_within(control, query, after, std::time::Duration::from_secs(5)).await
}

/// The output `query` retains after its output sequence `after`, once its
/// output is ready (within `timeout`).
pub async fn replay_within(
    control: &GraphControl,
    query: &ComponentId,
    after: u64,
    timeout: std::time::Duration,
) -> anyhow::Result<Vec<ChangeEnvelope>> {
    snapshot_within(control, query, timeout).await?;
    let handle = output(control, query)?;
    let head = handle.committed_head().await?;
    Ok(handle
        .replay_after(&head.at_sequence(after))
        .await?
        .into_envelopes())
}
