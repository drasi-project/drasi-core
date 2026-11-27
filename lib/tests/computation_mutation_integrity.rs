// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(test)]
#![cfg(feature = "computation-rocksdb-tests")]

#[path = "query_support/mod.rs"]
mod query_support;

use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;

use drasi_core::{
    computation::{ComputationIndexProvider, ComputationQuery, ComputationQueryError},
    evaluation::{
        functions::{aggregation::ValueAccumulator, FunctionRegistry},
        variable_value::VariableValue,
        EvaluationError,
    },
    interface::{CheckpointKey, IndexError, ResultKey, ResultOwner},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::QueryBuilder,
};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::computation::v1::*;
use drasi_query_cypher::CypherParser;
use serde_json::json;

const GRAPH: &str = "mutation-integrity";
const QUERY: &str = "00000000-0000-4000-8000-000000000001";
const TEXT: &str = "MATCH (n:Item) RETURN n.key AS key, n.value AS value";

fn provider(path: &std::path::Path) -> Arc<dyn ComputationIndexProvider> {
    Arc::new(RocksDbComputationProvider::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).unwrap(),
        ),
    ))
}

fn metadata(source: &str, id: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(source, id),
        labels: Arc::from([Arc::from("Item")]),
        effective_from: time,
    }
}

fn node(source: &str, id: &str, time: u64, value: i64) -> Element {
    Element::Node {
        metadata: metadata(source, id, time),
        properties: ElementPropertyMap::from(json!({"key":format!("{source}/{id}"),"value":value})),
    }
}

fn input(sequence: u64, change: SourceChange) -> ChangeEnvelope {
    GraphChangeCodec::encode_change(change, stream(), sequence, None).unwrap()
}

fn stream() -> StreamId {
    StreamId::try_new("source/out").unwrap()
}

fn definition() -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: GRAPH.into(),
        id: ComponentId::try_new(QUERY).unwrap(),
        query: TEXT.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").unwrap(),
        outbox_capacity: NonZeroUsize::new(512).unwrap(),
    }
}

/// Emits its events once `release` resolves, then stays open.
struct GatedFeed {
    descriptor: ComponentDescriptor,
    release: Option<tokio::sync::oneshot::Receiver<()>>,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for GatedFeed {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for GatedFeed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        if let Some(release) = self.release.take() {
            let _ = release.await;
        }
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

fn rows(snapshot: &QueryResultSnapshot) -> BTreeMap<String, VariableValue> {
    snapshot
        .rows
        .values()
        .map(|record| {
            let row = QueryChangeCodec::decode_row(record).unwrap();
            let VariableValue::String(key) = row.values.get("key").unwrap() else {
                panic!("unexpected key in {:?}", row.values);
            };
            (key.clone(), row.values.get("value").unwrap().clone())
        })
        .collect()
}

fn checkpoint(progress: &QuerySourceProgress) -> Option<u64> {
    progress
        .snapshot()
        .checkpoints
        .get(&SourceProgressKey::Stream(stream()))
        .map(|checkpoint| checkpoint.sequence)
}

async fn persisted_model() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    let mut model: BTreeMap<String, (u64, Option<i64>)> = BTreeMap::new();
    let mut sequence = 0;
    let mut random = 0x5316_2635_u64;
    let mut last_input: Option<ChangeEnvelope> = None;
    let expected = |model: &BTreeMap<String, (u64, Option<i64>)>| {
        model
            .iter()
            .filter_map(|(key, (_, value))| {
                value.map(|value| (key.clone(), VariableValue::from(json!(value))))
            })
            .collect::<BTreeMap<_, _>>()
    };
    for cycle in 0..6 {
        let reconstructed = expected(&model);
        let recovered = sequence;
        // The last input of the previous incarnation is replayed first: its
        // committed checkpoint deduplicates it.
        let mut events: VecDeque<_> = last_input.iter().cloned().collect();
        for _ in 0..64 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let source = if random & 1 == 0 { "a" } else { "b" };
            let id = format!("{}", (random >> 8) % 7);
            let key = format!("{source}/{id}");
            let time = 1 + cycle * 40 + ((random >> 16) % 80);
            let value = ((random >> 24) % 100) as i64;
            let delete = (random >> 32).is_multiple_of(5);
            let change = if delete {
                SourceChange::Delete {
                    metadata: metadata(source, &id, time),
                }
            } else if random & 2 == 0 {
                SourceChange::Insert {
                    element: node(source, &id, time, value),
                }
            } else {
                SourceChange::Update {
                    removed_properties: Default::default(),
                    element: node(source, &id, time, value),
                }
            };
            if model.get(&key).is_none_or(|(latest, _)| time >= *latest) {
                model.insert(key, (time, (!delete).then_some(value)));
            }
            sequence += 1;
            let event = input(sequence, change);
            events.push_back(event.clone());
            last_input = Some(event);
        }
        let final_rows = expected(&model);
        let last = sequence;
        let progress = Arc::new(
            QuerySourceProgress::new(GRAPH, ComponentId::try_new(QUERY).unwrap()).unwrap(),
        );
        let catalog = QueryResultsCatalog::new(GRAPH).unwrap();
        let source = ComponentId::try_new("00000000-0000-4000-8000-000000000003").unwrap();
        let source_out = Endpoint::new(source.clone(), PortId::try_new("out").unwrap());
        let (release, gate) = tokio::sync::oneshot::channel();
        let builder = plugin_query::add(
            ComputationGraph::builder(GRAPH)
                .source(
                    ComponentName::try_new("source").unwrap(),
                    Box::new(GatedFeed {
                        descriptor: ComponentDescriptor::try_new(
                            source,
                            vec![PortDescriptor::new(
                                PortId::try_new("out").unwrap(),
                                PortDirection::Output,
                                GraphChangeCodec::schema().descriptor().clone(),
                                PipeRequirements::default(),
                            )],
                        )
                        .unwrap(),
                        release: Some(gate),
                        events,
                    }),
                )
                .bind_stream(source_out.clone(), stream())
                .connect(
                    EdgeDefinition::new(
                        source_out,
                        Endpoint::new(
                            ComponentId::try_new(QUERY).unwrap(),
                            PortId::try_new("in").unwrap(),
                        ),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                ),
            ComponentName::try_new("query").unwrap(),
            &definition(),
            plugin_query::Bindings::default()
                .provider(provider.clone())
                .progress(progress.clone())
                .catalog(catalog.clone()),
        )
        .unwrap();
        graph_run::observe(builder, move |_| {
            Box::pin(async move {
                let query = ComponentId::try_new(QUERY).unwrap();
                let read = || async {
                    catalog
                        .snapshot(&query, Duration::from_secs(5))
                        .await
                        .unwrap()
                };
                let before = read().await;
                assert_eq!(rows(&before), reconstructed, "reconstruction {cycle}");
                if recovered != 0 {
                    assert_eq!(checkpoint(&progress), Some(recovered));
                }
                release.send(()).unwrap();
                graph_run::eventually("the cycle's last input to commit", || {
                    checkpoint(&progress) == Some(last)
                })
                .await;
                assert_eq!(rows(&read().await), final_rows, "cycle {cycle}");
            })
        })
        .await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn native_persistent_mutations_match_independent_model_current_thread() {
    tokio::time::timeout(Duration::from_secs(60), persisted_model())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_persistent_mutations_match_independent_model_multi_thread() {
    tokio::time::timeout(Duration::from_secs(60), persisted_model())
        .await
        .unwrap();
}

async fn core_query(provider: &Arc<dyn ComputationIndexProvider>) -> ComputationQuery {
    let functions = Arc::new(FunctionRegistry::new());
    ComputationQuery::try_build(
        QueryBuilder::new(TEXT, Arc::new(CypherParser::new(functions.clone())))
            .with_function_registry(functions),
        provider
            .create_indexes(GRAPH, &ComponentId::try_new(QUERY).unwrap())
            .await
            .unwrap(),
    )
    .await
    .unwrap()
}

async fn assert_element(query: &ComputationQuery, value: Option<i64>, deleted_at: Option<u64>) {
    let reference = ElementReference::new("a", "one");
    let mut stored = None;
    let mut tombstone = None;
    query
        .resource_transaction(|| async {
            stored = query
                .resources()
                .indexes()
                .element_index
                .get_element(&reference)
                .await?;
            tombstone = query
                .resources()
                .indexes()
                .result_index
                .get(
                    &ResultKey::Element(reference.clone()),
                    &ResultOwner::ElementTombstone,
                )
                .await?;
            Ok(())
        })
        .await
        .unwrap();
    match (stored, value) {
        (Some(element), Some(value)) => {
            assert_eq!(element.get_property("value"), &(&json!(value)).into())
        }
        (None, None) => {}
        (stored, value) => panic!("unexpected element {stored:?}, expected {value:?}"),
    }
    match (tombstone, deleted_at) {
        (Some(ValueAccumulator::TimeMarker { timestamp }), Some(expected)) => {
            assert_eq!(timestamp, expected)
        }
        (None, None) => {}
        (stored, expected) => panic!("unexpected tombstone {stored:?}, expected {expected:?}"),
    }
}

#[tokio::test]
async fn deletion_and_recreation_frontiers_share_the_real_index_transaction() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    {
        let query = core_query(&provider).await;
        query
            .process_source_change(SourceChange::Insert {
                element: node("a", "one", 10, 1),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_change_with_result_hook(
                SourceChange::Delete {
                    metadata: metadata("a", "one", 30),
                },
                &transaction,
                |_| async { Err(IndexError::IOError) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            ComputationQueryError::Index(IndexError::IOError)
        ));
        query.shutdown().await.unwrap();
    }
    {
        let query = core_query(&provider).await;
        assert_element(&query, Some(1), None).await;
        query
            .process_source_change(SourceChange::Update {
                removed_properties: Default::default(),
                element: node("a", "one", 20, 2),
            })
            .await
            .unwrap();
        query
            .process_source_change(SourceChange::Delete {
                metadata: metadata("a", "one", 30),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_change_with_result_hook(
                SourceChange::Insert {
                    element: node("a", "one", 40, 4),
                },
                &transaction,
                |_| async { Err(IndexError::IOError) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            ComputationQueryError::Index(IndexError::IOError)
        ));
        query.shutdown().await.unwrap();
    }
    let query = core_query(&provider).await;
    assert_element(&query, None, Some(30)).await;
    assert!(query
        .process_source_change(SourceChange::Insert {
            element: node("a", "one", 20, 2)
        })
        .await
        .unwrap()
        .is_empty());
    query
        .process_source_change(SourceChange::Insert {
            element: node("a", "one", 50, 5),
        })
        .await
        .unwrap();
    assert_element(&query, Some(5), None).await;
    query.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_delete_rolls_back_the_frontier_and_cross_kind_batch_rolls_back_every_change() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    {
        let query = core_query(&provider).await;
        query
            .process_source_change(SourceChange::Insert {
                element: node("a", "one", 10, 1),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let entered = tokio::sync::Notify::new();
        {
            let work = query.process_source_change_with_result_hook(
                SourceChange::Delete {
                    metadata: metadata("a", "one", 30),
                },
                &transaction,
                |_| async {
                    entered.notify_one();
                    std::future::pending::<std::result::Result<(), IndexError>>().await
                },
            );
            tokio::pin!(work);
            tokio::select! {
                result = &mut work => panic!("gated commit completed: {result:?}"),
                _ = entered.notified() => {}
            }
        }
        assert!(query.recovery_required());
        query.shutdown().await.unwrap();
    }
    {
        let query = core_query(&provider).await;
        assert_element(&query, Some(1), None).await;
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![
                    SourceChange::Update {
                        removed_properties: Default::default(),
                        element: node("a", "one", 20, 2),
                    },
                    SourceChange::Insert {
                        element: Element::Relation {
                            metadata: metadata("a", "one", 21),
                            in_node: ElementReference::new("a", "left"),
                            out_node: ElementReference::new("a", "right"),
                            properties: ElementPropertyMap::new(),
                        },
                    },
                ],
                &transaction,
                |_| async { panic!("invalid batch must not reach the output hook") },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            ComputationQueryError::Evaluation(EvaluationError::ElementKindConflict { .. })
        ));
        query.shutdown().await.unwrap();
    }
    let query = core_query(&provider).await;
    assert_element(&query, Some(1), None).await;
    query
        .process_source_change(SourceChange::Update {
            removed_properties: Default::default(),
            element: node("a", "one", 15, 15),
        })
        .await
        .unwrap();
    assert_element(&query, Some(15), None).await;
    query.shutdown().await.unwrap();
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
