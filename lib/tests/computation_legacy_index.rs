// Copyright 2026 The Drasi Authors.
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

#![cfg(test)]

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;

use async_trait::async_trait;
use drasi_core::{
    computation::ComputationIndexProvider,
    interface::{CreatedIndexes, IndexBackendPlugin, IndexError},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::computation::v1::*;
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

fn definition(query: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "legacy-index".into(),
        id: fixture_support::component_id(46),
        query: query.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}
fn input(name: &str, sequence: u64) -> ChangeEnvelope {
    GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", name),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: 1000,
                },
                properties: ElementPropertyMap::from(serde_json::json!({"name":name})),
            },
        },
        StreamId::try_new("source/out").expect("stream"),
        sequence,
        None,
    )
    .expect("input")
}

struct Feed {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for Feed {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for Feed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        match self.events.pop_front() {
            Some(envelope) => Ok(Some(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope,
            })),
            None => std::future::pending().await,
        }
    }
}

struct Collect {
    descriptor: ComponentDescriptor,
    events: Arc<Mutex<Vec<ChangeEnvelope>>>,
}
#[async_trait]
impl ComputationComponent for Collect {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Collect {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.events.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

fn descriptor(
    id: ComponentId,
    port: &str,
    direction: PortDirection,
    schema: &Schema,
) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new(port).expect("port"),
            direction,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor")
}

/// What one graph run of the query over a provider observed.
struct Run {
    failure: Option<String>,
    output: Vec<ChangeEnvelope>,
    rows: usize,
}

/// Run the plugin query `text` over `provider` and `inputs` until it has
/// published `expected` envelopes or failed, then read its row count.
async fn run(
    provider: Arc<dyn ComputationIndexProvider>,
    publication: QueryPublicationMode,
    text: &str,
    inputs: Vec<ChangeEnvelope>,
    expected: usize,
) -> Run {
    let definition = definition(text);
    let query = definition.id.clone();
    let source = fixture_support::component_id(1);
    let sink = fixture_support::component_id(2);
    let catalog = QueryResultsCatalog::new("legacy-index").expect("catalog");
    let events = Arc::new(Mutex::new(Vec::new()));
    let source_out = Endpoint::new(source.clone(), PortId::try_new("out").unwrap());
    let builder = plugin_query::add(
        ComputationGraph::builder("legacy-index")
            .source(
                ComponentName::try_new("source").unwrap(),
                Box::new(Feed {
                    descriptor: descriptor(
                        source,
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: inputs.into(),
                }),
            )
            .bind_stream(source_out.clone(), StreamId::try_new("source/out").unwrap()),
        ComponentName::try_new("query").unwrap(),
        &definition,
        plugin_query::Bindings::default()
            .provider(provider)
            .publication(publication)
            .catalog(catalog.clone()),
    )
    .expect("plugin query")
    .sink(
        ComponentName::try_new("sink").unwrap(),
        Box::new(Collect {
            descriptor: descriptor(
                sink.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: events.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(
            source_out,
            Endpoint::new(query.clone(), PortId::try_new("in").unwrap()),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(
            Endpoint::new(query.clone(), PortId::try_new("out").unwrap()),
            Endpoint::new(sink, PortId::try_new("in").unwrap()),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let delivered = events.clone();
    let (failure, rows) = graph_run::observe(builder, move |control| {
        Box::pin(async move {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(failure) = graph_run::failure(&control, &query) {
                        return (Some(failure), 0);
                    }
                    if delivered.lock().unwrap().len() >= expected {
                        if let Ok(snapshot) =
                            catalog.snapshot(&query, Duration::from_millis(50)).await
                        {
                            return (None, snapshot.rows.len());
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("query neither published nor failed")
        })
    })
    .await;
    let output = events.lock().unwrap().clone();
    Run {
        failure,
        output,
        rows,
    }
}

#[tokio::test]
#[ignore = "query plugin gap: a plugin query over a LegacyIndexProviderAdapter-wrapped RocksDB index plugin does not recover its rows and checkpoints on reopen (it re-adds the first input at query sequence 1); the same graph over RocksDbComputationProvider recovers"]
async fn ordinary_rocks_plugin_proves_atomic_output_and_recovers_in_an_isolated_scope() {
    let temp = tempfile::tempdir().expect("temp");
    let plugin = Arc::new(drasi_index_rocksdb::RocksDbIndexProvider::new(
        temp.path(),
        false,
        false,
    ));
    let adapter = LegacyIndexProviderAdapter::new(plugin.clone());
    {
        let resources = adapter
            .create_indexes(
                "capability",
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID"),
            )
            .await
            .expect("adapted indexes");
        assert!(
            resources.atomic_result_transaction().is_ok(),
            "the provider explicitly guarantees a shared output transaction"
        );
        resources
            .cleanup()
            .expect("I/O owner")
            .shutdown()
            .await
            .expect("cleanup");
    }
    let text = "MATCH (n:Item) RETURN n.name AS name";
    let first = run(
        adapter.clone(),
        QueryPublicationMode::Atomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert_eq!(first.failure, None);
    assert_eq!(
        QueryChangeCodec::query_sequence(&first.output[0]).expect("query sequence"),
        1
    );
    // The reopened query recovers its row, deduplicates the replayed input by
    // its source checkpoint and evaluates only the later input.
    let reopened = run(
        adapter.clone(),
        QueryPublicationMode::Atomic,
        text,
        vec![input("one", 1), input("two", 2)],
        1,
    )
    .await;
    assert_eq!(reopened.failure, None);
    assert_eq!(reopened.output.len(), 1);
    assert_eq!(
        QueryChangeCodec::query_sequence(&reopened.output[0]).expect("query sequence"),
        2
    );
    assert_eq!(reopened.rows, 2);
    let legacy = plugin
        .create_indexes(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
        )
        .await
        .expect("ordinary legacy namespace");
    assert!(legacy
        .outbox_writer
        .expect("outbox")
        .read_from(
            &drasi_core_types::OutputPartition::Component(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID")
            ),
            0
        )
        .await
        .expect("legacy read")
        .is_empty());
    adapter.shutdown().await.expect("constructor work cleanup");
}

struct UndeclaredAtomicity(Arc<dyn IndexBackendPlugin>);

#[async_trait::async_trait]
impl IndexBackendPlugin for UndeclaredAtomicity {
    async fn create_indexes(
        &self,
        id: &drasi_core_types::ComponentId,
    ) -> std::result::Result<CreatedIndexes, IndexError> {
        self.0.create_indexes(id).await
    }

    async fn create_scoped_indexes(
        &self,
        scope: &drasi_core_types::StorageScope,
        id: &drasi_core_types::ComponentId,
    ) -> std::result::Result<CreatedIndexes, IndexError> {
        self.0.create_scoped_indexes(scope, id).await
    }

    fn is_volatile(&self) -> bool {
        self.0.is_volatile()
    }
}

#[tokio::test]
async fn output_atomicity_is_not_inferred_from_the_presence_of_persistent_writers() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = LegacyIndexProviderAdapter::new(Arc::new(UndeclaredAtomicity(Arc::new(
        drasi_index_rocksdb::RocksDbIndexProvider::new(temp.path(), false, false),
    ))));
    let resources = adapter
        .create_indexes(
            "unproven",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
        )
        .await
        .expect("resources");
    assert!(resources.atomic_result_transaction().is_err());
    resources
        .cleanup()
        .expect("I/O owner")
        .shutdown()
        .await
        .expect("cleanup");
    adapter.shutdown().await.expect("provider cleanup");
}

#[tokio::test]
async fn compatibility_failure_before_any_output_leaves_a_durable_pre_evaluation_fence() {
    let temp = tempfile::tempdir().expect("temp");
    let adapter = LegacyIndexProviderAdapter::new(Arc::new(
        drasi_index_rocksdb::RocksDbIndexProvider::new(temp.path(), false, false),
    ));
    let text = "MATCH (n:Item) RETURN size(42) AS invalid";
    let failed = run(
        adapter.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert!(
        failed.failure.is_some(),
        "an invalid evaluation must fail the query"
    );
    assert!(failed.output.is_empty());
    let reopened = run(
        adapter.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        Vec::new(),
        usize::MAX,
    )
    .await;
    let failure = reopened
        .failure
        .expect("uncertain legacy core cannot silently resume");
    assert!(failure.contains("publication is incomplete"), "{failure}");
    adapter.shutdown().await.expect("provider cleanup");
}

#[tokio::test]
async fn scoped_legacy_backend_keeps_same_named_queries_in_different_instances_isolated() {
    let temp = tempfile::tempdir().expect("temp");
    let plugin = Arc::new(drasi_index_rocksdb::RocksDbIndexProvider::new(
        temp.path(),
        false,
        false,
    ));
    let one = LegacyIndexProviderAdapter::scoped(plugin.clone(), "one::computation::graph")
        .expect("first scope");
    let two = LegacyIndexProviderAdapter::scoped(plugin, "two::computation::graph")
        .expect("second scope");
    let text = "MATCH (n:Item) RETURN n.name AS name";
    let first = run(
        one.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert_eq!(first.failure, None);
    assert_eq!(first.rows, 1);
    let isolated = run(
        two.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        Vec::new(),
        0,
    )
    .await;
    assert_eq!(isolated.failure, None);
    assert_eq!(isolated.rows, 0, "isolated rows");
    let second = run(
        two.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert_eq!(second.output.len(), 1, "independent checkpoint");
    one.shutdown().await.expect("first shutdown");
    two.shutdown().await.expect("second shutdown");
}

/// A query run by the query plugin in a graph, with the optional resources
/// the in-process evaluator used to receive directly.
#[allow(dead_code)]
mod plugin_query {
    use std::sync::Arc;

    use drasi_core::computation::{ComputationIndexProvider, InMemoryComputationProvider};
    use drasi_lib::computation::v1::*;

    pub struct Bindings {
        pub provider: Arc<dyn ComputationIndexProvider>,
        pub publication: QueryPublicationMode,
        pub progress: Option<Arc<QuerySourceProgress>>,
        pub bootstrap: Option<Arc<dyn ComputationBootstrapProvider>>,
        pub catalog: Option<QueryResultsCatalog>,
        pub configuration: serde_json::Map<String, serde_json::Value>,
        pub factory: Option<Arc<dyn ComponentFactory>>,
        pub scheduling: Option<Arc<QuerySchedulingResource>>,
    }

    impl Default for Bindings {
        fn default() -> Self {
            Self {
                provider: Arc::new(InMemoryComputationProvider),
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
        pub fn provider(mut self, provider: Arc<dyn ComputationIndexProvider>) -> Self {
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
        pub fn bootstrap(mut self, bootstrap: Arc<dyn ComputationBootstrapProvider>) -> Self {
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
        /// Use another query plugin's authoring factory.
        pub fn factory(mut self, factory: Arc<dyn ComponentFactory>) -> Self {
            self.factory = Some(factory);
            self
        }
        pub fn set(mut self, key: &str, value: serde_json::Value) -> Self {
            self.configuration.insert(key.to_owned(), value);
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
                ComputationQueryLanguage::Cypher => "cypher",
                ComputationQueryLanguage::Gql => "gql",
            },
            "outbox_capacity": definition.outbox_capacity.get(),
            "publication": match bindings.publication {
                QueryPublicationMode::Atomic => "atomic",
                QueryPublicationMode::NonAtomic => "non_atomic",
            },
        });
        for (key, value) in &bindings.configuration {
            configuration[key] = value.clone();
        }
        bindings
            .factory
            .clone()
            .unwrap_or_else(super::query_support::query_factory)
            .specification_from_config(definition.id.clone(), configuration)
    }

    fn resource(kind: &str, definition: &ContinuousQueryDefinition) -> anyhow::Result<ResourceId> {
        Ok(ResourceId::try_new(format!("{kind}/{}", definition.id))?)
    }

    /// Declare `definition` as a plugin query with its bound resources; its
    /// output stream is bound to its `out` port.
    pub fn add(
        mut builder: ComputationGraphBuilder,
        name: ComponentName,
        definition: &ContinuousQueryDefinition,
        bindings: Bindings,
    ) -> anyhow::Result<ComputationGraphBuilder> {
        let mut specification = specification(definition, &bindings)?;
        let factory = bindings
            .factory
            .clone()
            .unwrap_or_else(super::query_support::query_factory);
        let indexes = resource("query-indexes", definition)?;
        let handle =
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, bindings.provider);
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
            QueryChangeCodec::legacy_snapshot_rows(&snapshot.projector, snapshot.rows)?
                .map(|(_, row)| row)
                .collect(),
        )
    }
}

/// Running a graph while observing it.
#[allow(dead_code)]
mod graph_run {
    use std::time::Duration;

    use drasi_lib::computation::v1::*;

    /// Wait until `condition` holds, polling the running graph's observations.
    pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    /// Run `builder` until `observe` finishes, then cancel it.
    pub async fn observe<T>(
        builder: ComputationGraphBuilder,
        observe: impl FnOnce(GraphControl) -> futures::future::BoxFuture<'static, T>,
    ) -> T {
        let mut graph = builder.build().expect("graph");
        let run = graph.start().expect("scope");
        let control = run.control();
        let observation = observe(control.clone());
        let (result, observed) = tokio::join!(run, async move {
            let observed = observation.await;
            control.cancel();
            observed
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
        observed
    }

    /// The failure of `component`, if it has failed. A failed component is
    /// held for inspection while the graph keeps running.
    pub fn failure(control: &GraphControl, component: &ComponentId) -> Option<String> {
        control
            .observed()
            .components
            .get(component)
            .and_then(|observed| observed.failure.clone())
            .map(|failure| format!("{:#}", failure.cause))
    }

    /// Run `builder` until the graph ends, `component` fails or `done`
    /// holds, then cancel it. Returns the graph's error or the component's
    /// failure.
    pub async fn until(
        builder: ComputationGraphBuilder,
        component: &ComponentId,
        mut done: impl FnMut() -> bool,
    ) -> Option<String> {
        let mut graph = builder.build().expect("graph");
        let run = graph.start().expect("scope");
        let control = run.control();
        tokio::pin!(run);
        let (outcome, ended) = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                tokio::select! {
                    result = &mut run => {
                        return (result.err().map(|error| format!("{error:#}")), true);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {
                        if let Some(failure) = failure(&control, component) {
                            return (Some(failure), false);
                        }
                        if done() {
                            return (None, false);
                        }
                    }
                }
            }
        })
        .await
        .expect("graph neither ended, failed nor finished");
        if !ended {
            control.cancel();
            let _ = run.await;
        }
        outcome
    }
}
