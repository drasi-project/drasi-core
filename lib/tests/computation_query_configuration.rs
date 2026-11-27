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
    computation::{ComputationIndexProvider, ComputationIndexes, InMemoryComputationProvider},
    interface::{
        ElementIndex, IndexError, MiddlewareError, MiddlewareSetupError, SourceMiddleware,
        SourceMiddlewareFactory,
    },
    middleware::MiddlewareTypeRegistry,
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        SourceMiddlewareConfig,
    },
};
use drasi_lib::{
    channels::{SourceEvent, SourceEventWrapper},
    computation::v1::*,
    config::{QueryJoinConfig, QueryJoinKeyConfig},
};
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    result::Result,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

struct PrefixFactory(Arc<AtomicUsize>);
struct Prefix {
    value: String,
    calls: Arc<AtomicUsize>,
}
impl SourceMiddlewareFactory for PrefixFactory {
    fn name(&self) -> String {
        "prefix".into()
    }
    fn create(
        &self,
        config: &SourceMiddlewareConfig,
    ) -> Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        Ok(Arc::new(Prefix {
            value: config.config["value"]
                .as_str()
                .ok_or_else(|| MiddlewareSetupError::InvalidConfiguration("missing prefix".into()))?
                .into(),
            calls: self.0.clone(),
        }))
    }
}
#[async_trait]
impl SourceMiddleware for Prefix {
    async fn process(
        &self,
        change: SourceChange,
        _: &dyn ElementIndex,
    ) -> Result<Vec<SourceChange>, MiddlewareError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let SourceChange::Insert {
            element:
                Element::Node {
                    metadata,
                    mut properties,
                },
        } = change
        else {
            return Err(MiddlewareError::SourceChangeError(
                "test accepts inserts".into(),
            ));
        };
        if let drasi_core::models::ElementValue::String(name) = &properties["name"] {
            properties.insert(
                "name",
                drasi_core::models::ElementValue::String(format!("{}{name}", self.value).into()),
            );
        }
        Ok(vec![SourceChange::Insert {
            element: Element::Node {
                metadata,
                properties,
            },
        }])
    }
}
fn config() -> drasi_lib::config::AssignedQueryConfig {
    drasi_lib::Query::cypher(
        drasi_core_types::ComponentName::try_new("joined").expect("fixture component name"),
    )
    .query("MATCH (o:Order)-[:PLACED_BY]->(c:Customer) RETURN o.name AS item, c.name AS customer")
    .from_input_with_pipeline_by_id(fixture_support::component_id(1), vec!["normalize".into()])
    .from_input_by_id(fixture_support::component_id(2))
    .with_middleware(SourceMiddlewareConfig::new(
        "prefix",
        "normalize",
        serde_json::json!({"value":"normalized:"})
            .as_object()
            .expect("object")
            .clone(),
    ))
    .with_joins(vec![QueryJoinConfig {
        id: "PLACED_BY".into(),
        keys: vec![
            QueryJoinKeyConfig {
                label: "Order".into(),
                property: "customerId".into(),
            },
            QueryJoinKeyConfig {
                label: "Customer".into(),
                property: "id".into(),
            },
        ],
    }])
    .build()
    .expect("valid query configuration")
    .with_assigned_id(fixture_support::component_id(752))
}
fn definition(config: &drasi_lib::config::AssignedQueryConfig) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "configured".into(),
        id: config.id.clone(),
        query: config.query.clone(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("joined/out").expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}
fn input(
    id: ComponentId,
    source: &str,
    label: &str,
    properties: serde_json::Value,
) -> InputEnvelope {
    change_input(
        id,
        source,
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(source, source),
                    labels: Arc::from([Arc::from(label)]),
                    effective_from: 1000,
                },
                properties: ElementPropertyMap::from(properties),
            },
        },
        1,
    )
}

fn change_input(
    id: ComponentId,
    source: &str,
    change: SourceChange,
    sequence: u64,
) -> InputEnvelope {
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope: GraphChangeCodec::encode_source_event(
            Arc::new(SourceEventWrapper {
                source_id: id.clone(),
                event: SourceEvent::Change(change),
                timestamp: chrono::DateTime::from_timestamp_millis(1000).expect("fixture time"),
                sequence,
                source_position: None,
                profiling: None,
            }),
            &id,
            StreamId::try_new(format!("{source}/out")).expect("stream"),
            sequence,
            None,
        )
        .expect("input"),
    }
}

/// A query plugin whose middleware registry holds `prefix` (counting its
/// calls into `calls`) or, without `calls`, is empty.
fn query_factory(calls: Option<Arc<AtomicUsize>>) -> Arc<dyn ComponentFactory> {
    let mut registry = MiddlewareTypeRegistry::new();
    if let Some(calls) = calls {
        registry.register(Arc::new(PrefixFactory(calls)));
    }
    drasi_host_sdk::computation::NativePlugin::from_definition(
        drasi_computation_transformer_query::plugin_with_middleware_registry(Arc::new(registry))
            .expect("query plugin definition"),
    )
    .expect("query plugin ABI")
    .query_factory()
    .expect("query authoring factory")
}

fn bindings(
    factory: Arc<dyn ComponentFactory>,
    provider: Arc<dyn ComputationIndexProvider>,
    settings: &QueryExecutionSettings,
) -> plugin_query::Bindings {
    plugin_query::Bindings::default()
        .factory(factory)
        .provider(provider)
        .set(
            "execution",
            serde_json::to_value(settings).expect("execution settings"),
        )
}

struct Feed {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for Feed {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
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
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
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

fn port(id: ComponentId, direction: PortDirection, schema: &Schema) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new(if direction == PortDirection::Input {
                "in"
            } else {
                "out"
            })
            .expect("port"),
            direction,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor")
}

/// The configured query fed by an orders source (component 1) and a
/// customers source (component 2), with a sink (component 3) on its output.
fn joined_graph(
    query: &drasi_lib::config::AssignedQueryConfig,
    bindings: plugin_query::Bindings,
    orders: Vec<InputEnvelope>,
    customers: Vec<InputEnvelope>,
    events: Arc<Mutex<Vec<ChangeEnvelope>>>,
) -> anyhow::Result<ComputationGraphBuilder> {
    let endpoint = |id: ComponentId, port: &str| Endpoint::new(id, PortId::try_new(port).unwrap());
    let mut builder = ComputationGraph::builder("configured");
    for (id, name, inputs) in [
        (fixture_support::component_id(1), "orders", orders),
        (fixture_support::component_id(2), "customers", customers),
    ] {
        builder = builder
            .source(
                ComponentName::try_new(name)?,
                Box::new(Feed {
                    descriptor: port(
                        id.clone(),
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: inputs.into_iter().map(|input| input.envelope).collect(),
                }),
            )
            .bind_stream(
                endpoint(id.clone(), "out"),
                StreamId::try_new(format!("{name}/out"))?,
            )
            .connect(
                EdgeDefinition::new(endpoint(id, "out"), endpoint(query.id.clone(), "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            );
    }
    let sink = fixture_support::component_id(3);
    Ok(plugin_query::add(
        builder,
        ComponentName::try_new("joined")?,
        &definition(query),
        bindings,
    )?
    .sink(
        ComponentName::try_new("sink")?,
        Box::new(Collect {
            descriptor: port(
                sink.clone(),
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events,
        }),
    )
    .connect(
        EdgeDefinition::new(endpoint(query.id.clone(), "out"), endpoint(sink, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    ))
}

fn customer() -> InputEnvelope {
    input(
        fixture_support::component_id(2),
        "customers",
        "Customer",
        serde_json::json!({"id":"C1","name":"Ada"}),
    )
}

fn order() -> InputEnvelope {
    input(
        fixture_support::component_id(1),
        "orders",
        "Order",
        serde_json::json!({"customerId":"C1","name":"order"}),
    )
}

#[tokio::test]
async fn native_query_executes_synthetic_joins_and_the_configured_source_middleware_pipeline() {
    let config = config();
    let calls = Arc::new(AtomicUsize::new(0));
    let settings =
        QueryExecutionSettings::from_configuration(&config).expect("fixture execution settings");
    let events = Arc::new(Mutex::new(Vec::new()));
    let builder = joined_graph(
        &config,
        bindings(
            query_factory(Some(calls.clone())),
            Arc::new(InMemoryComputationProvider),
            &settings,
        ),
        vec![order()],
        vec![customer()],
        events.clone(),
    )
    .expect("graph");
    let observed = events.clone();
    let failure =
        graph_run::until(builder, &config.id, || !observed.lock().unwrap().is_empty()).await;
    assert_eq!(failure, None);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "middleware applies only to orders"
    );
    let output = events.lock().unwrap().clone();
    let legacy = QueryChangeCodec::to_legacy_result(&output[0]).expect("result");
    assert!(
        matches!(&legacy.results[0], drasi_lib::channels::ResultDiff::Add { data, .. } if *data == serde_json::json!({"item":"normalized:order","customer":"Ada"}))
    );
}

struct CountingProvider(Arc<AtomicUsize>);
#[async_trait]
impl ComputationIndexProvider for CountingProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        query: &drasi_core_types::ComponentId,
    ) -> Result<ComputationIndexes, IndexError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        InMemoryComputationProvider
            .create_indexes(graph, query)
            .await
    }
    fn is_volatile(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn invalid_middleware_is_rejected_before_constructing_query_resources() {
    let config = config();
    let count = Arc::new(AtomicUsize::new(0));
    let settings =
        QueryExecutionSettings::from_configuration(&config).expect("fixture execution settings");
    let rejected = match joined_graph(
        &config,
        bindings(
            query_factory(None),
            Arc::new(CountingProvider(count.clone())),
            &settings,
        ),
        Vec::new(),
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    ) {
        Err(_) => true,
        Ok(builder) => match builder.build() {
            Err(_) => true,
            Ok(mut graph) => tokio::time::timeout(std::time::Duration::from_secs(15), async {
                let run = graph.start().expect("scope");
                let control = run.control();
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        result = &mut run => return result.is_err(),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(5)) => {
                            if graph_run::failure(&control, &config.id).is_some() {
                                control.cancel();
                                let _ = run.await;
                                return true;
                            }
                        }
                    }
                }
            })
            .await
            .expect("graph neither rejected nor failed the query"),
        },
    };
    assert!(rejected, "an unregistered middleware kind was accepted");
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[cfg(feature = "computation-rocksdb-tests")]
#[tokio::test]
async fn recovery_detects_changed_join_or_middleware_configuration() {
    use drasi_index_rocksdb::{
        computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    let temp = tempfile::tempdir().expect("temp");
    let provider: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
        temp.path(),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
        ),
    ));
    let config = config();
    let factory = query_factory(Some(Arc::new(AtomicUsize::new(0))));
    let settings =
        QueryExecutionSettings::from_configuration(&config).expect("fixture execution settings");
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    let builder = joined_graph(
        &config,
        bindings(factory.clone(), provider.clone(), &settings),
        vec![order()],
        vec![customer()],
        events,
    )
    .expect("graph");
    assert_eq!(
        graph_run::until(builder, &config.id, || !observed.lock().unwrap().is_empty()).await,
        None
    );
    let mut changed = settings;
    changed.middleware[0]
        .config
        .insert("value".into(), "changed:".into());
    let builder = joined_graph(
        &config,
        bindings(factory, provider, &changed),
        Vec::new(),
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    )
    .expect("graph");
    let failure = graph_run::until(builder, &config.id, || false)
        .await
        .expect("configuration changed");
    assert!(failure.contains("configuration"), "{failure}");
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
