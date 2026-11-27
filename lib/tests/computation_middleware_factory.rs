// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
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
use fixture_support::FixtureGraphBuilderExt as _;

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use async_trait::async_trait;
use drasi_core::{
    interface::{
        ElementIndex, MiddlewareError, MiddlewareSetupError, SourceMiddleware,
        SourceMiddlewareFactory,
    },
    middleware::MiddlewareTypeRegistry,
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        SourceMiddlewareConfig,
    },
};
use drasi_lib::computation::v1::*;
use drasi_lib::observability::{TelemetryOptions, TelemetryProfile, TelemetrySettings};
use tracing::instrument::WithSubscriber;

#[derive(Default)]
struct CapturedSpans(Mutex<Vec<u8>>);

impl std::io::Write for &CapturedSpans {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("span capture lock poisoned"))?
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Pass(Arc<AtomicUsize>);

impl SourceMiddlewareFactory for Pass {
    fn name(&self) -> String {
        "pass".into()
    }

    fn create(
        &self,
        _: &SourceMiddlewareConfig,
    ) -> std::result::Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        Ok(Arc::new(Self(self.0.clone())))
    }
}

#[async_trait]
impl SourceMiddleware for Pass {
    async fn process(
        &self,
        change: SourceChange,
        _: &dyn ElementIndex,
    ) -> std::result::Result<Vec<SourceChange>, MiddlewareError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(vec![change])
    }
}

fn definition() -> MiddlewareTransformerDefinition {
    MiddlewareTransformerDefinition {
        id: fixture_support::component_id(760),
        output_stream: StreamId::try_new("normalize/out").expect("stream"),
        middleware: vec![SourceMiddlewareConfig::new("pass", "step", serde_json::Map::new())],
        pipeline: vec!["step".into()],
    }
}

fn endpoint(id: u128, port: &str) -> Endpoint {
    Endpoint::new(
        fixture_support::component_id(id),
        PortId::try_new(port).expect("port"),
    )
}

fn port_descriptor(id: u128, port: &str, direction: PortDirection) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        fixture_support::component_id(id),
        vec![PortDescriptor::new(
            PortId::try_new(port).expect("port"),
            direction,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor")
}

struct Source {
    descriptor: ComponentDescriptor,
    output: Option<OutputEnvelope>,
}

#[async_trait]
impl ComputationComponent for Source {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for Source {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self.output.take())
    }
}

struct Sink {
    descriptor: ComponentDescriptor,
    received: Arc<Mutex<Vec<ChangeEnvelope>>>,
}

#[async_trait]
impl ComputationComponent for Sink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for Sink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.received.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

#[tokio::test]
async fn declared_factory_uses_the_supplied_shared_registry_in_a_complete_graph() {
    let captured = Arc::new(CapturedSpans::default());
    let subscriber = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::NEW)
            .with_writer(captured.clone())
            .finish(),
    );
    let factory = Arc::new(MiddlewareTransformerFactory::default());
    let implementation = factory.descriptor().implementation.name.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = MiddlewareTypeRegistry::new();
    registry.register(Arc::new(Pass(calls.clone())));
    let resource = ResourceId::try_new("middleware-registry").expect("resource");
    let definition = definition();
    let received = Arc::new(Mutex::new(Vec::new()));
    let input = GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", "one"),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: 1,
                },
                properties: ElementPropertyMap::from(serde_json::json!({"value":42})),
            },
        },
        StreamId::try_new("source/out").expect("stream"),
        10,
        None,
    )
    .expect("input");
    let mut graph = tracing::dispatcher::with_default(&subscriber, || {
        ComputationGraph::builder("middleware-factory")
            .with_telemetry(
                TelemetryOptions::new(
                    TelemetrySettings::new(TelemetryProfile::Basic).with_metrics(false),
                )
                .with_instance_id("factory-test"),
            )
            .declare_resource(ResourceSpecification {
                id: resource.clone(),
                role: ResourceRole::Middleware,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from("middleware"),
            })
            .expect("declaration")
            .provide_resource(
                resource.clone(),
                ResourceHandle::new(
                    ResourceRole::Middleware,
                    Arc::new(QueryMiddlewareResource(Arc::new(registry))),
                ),
            )
            .expect("resource")
            .fixture_source(Box::new(Source {
                descriptor: port_descriptor(77, "out", PortDirection::Output),
                output: Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out").expect("port"),
                    envelope: input,
                }),
            }))
            .component(
                ComponentName::try_new("normalize").expect("fixture name"),
                definition.specification(resource).expect("specification"),
                factory,
            )
            .fixture_sink(Box::new(Sink {
                descriptor: port_descriptor(101, "in", PortDirection::Input),
                received: received.clone(),
            }))
            .bind_stream(
                endpoint(77, "out"),
                StreamId::try_new("source/out").expect("stream"),
            )
            .bind_stream(endpoint(760, "out"), definition.output_stream)
            .connect(
                EdgeDefinition::new(endpoint(77, "out"), endpoint(760, "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(760, "out"), endpoint(101, "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build()
            .expect("graph")
    });
    graph
        .start()
        .expect("start")
        .with_subscriber(subscriber.clone())
        .await
        .expect("run");
    graph
        .dispose()
        .with_subscriber(subscriber)
        .await
        .expect("dispose");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let received = received.lock().expect("received");
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].system().stream().as_str(), "normalize/out");
    assert_eq!(received[0].system().sequence(), 1);
    assert_eq!(
        GraphChangeCodec::decode_changes(&received[0])
            .expect("decode")
            .len(),
        1
    );
    let output =
        String::from_utf8(captured.0.lock().expect("captured spans").clone()).expect("UTF-8");
    let processing = output
        .lines()
        .find(|line| line.contains("transformer.process"))
        .expect("transformer processing span");
    assert!(processing.contains("implementation="), "{processing}");
    assert!(processing.contains(implementation.as_ref()), "{processing}");
}

#[test]
fn factory_checks_definitions_and_registry_without_running_middleware() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = MiddlewareTypeRegistry::new();
    registry.register(Arc::new(Pass(calls.clone())));
    let resource = ResourceId::try_new("registry").expect("resource");
    let resources = BTreeMap::from([(
        resource.clone(),
        ResourceHandle::new(
            ResourceRole::Middleware,
            Arc::new(MiddlewareRegistryResource(Arc::new(registry))),
        ),
    )]);
    let factory = MiddlewareTransformerFactory::default();
    let valid = definition().specification(resource).expect("specification");
    factory
        .validate_resources(&valid, &BTreeMap::new(), &resources)
        .expect("valid");
    for (key, value) in [
        ("stream", serde_json::json!("")),
        ("pipeline", serde_json::json!(["missing"])),
        ("pipeline", serde_json::json!(1)),
        (
            "middleware",
            serde_json::json!([{"kind":"unknown","name":"step","config":{}}]),
        ),
        (
            "middleware",
            serde_json::json!([
                {"kind":"pass","name":"step","config":{}},
                {"kind":"pass","name":"step","config":{}}
            ]),
        ),
    ] {
        let mut invalid = valid.clone();
        invalid
            .configuration
            .insert(Arc::from(key), ConfigurationValue::Literal(value));
        assert!(
            factory
                .validate_resources(&invalid, &BTreeMap::new(), &resources)
                .is_err(),
            "{key} must fail"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn the_standard_factory_registry_already_contains_the_middleware_transformer() {
    assert!(FactoryRegistry::default()
        .register(Arc::new(MiddlewareTransformerFactory::default()))
        .is_ok());
    assert!(FactoryRegistry::standard()
        .register(Arc::new(MiddlewareTransformerFactory::default()))
        .is_err());
}

struct ExpandOrFilter;

impl SourceMiddlewareFactory for ExpandOrFilter {
    fn name(&self) -> String {
        "expand".into()
    }

    fn create(
        &self,
        _: &SourceMiddlewareConfig,
    ) -> std::result::Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        Ok(Arc::new(Self))
    }
}

#[async_trait]
impl SourceMiddleware for ExpandOrFilter {
    async fn process(
        &self,
        change: SourceChange,
        _: &dyn ElementIndex,
    ) -> std::result::Result<Vec<SourceChange>, MiddlewareError> {
        if let SourceChange::Insert {
            element:
                Element::Node {
                    metadata,
                    properties,
                },
        } = change
        {
            if matches!(
                properties["skip"],
                drasi_core::models::ElementValue::Bool(true)
            ) {
                return Ok(Vec::new());
            }
            Ok(["a", "b"]
                .into_iter()
                .map(|suffix| SourceChange::Insert {
                    element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new(
                                &metadata.reference.namespace,
                                &format!("{}-{suffix}", metadata.reference.element_id),
                            ),
                            ..metadata.clone()
                        },
                        properties: properties.clone(),
                    },
                })
                .collect())
        } else {
            Ok(vec![change])
        }
    }
}

fn raw_source_input(sequence: u64, skip: bool) -> InputEnvelope {
    let event = drasi_lib::channels::SourceEventWrapper::with_sequence(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        drasi_lib::channels::SourceEvent::Change(SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &sequence.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::from(
                    serde_json::json!({"value":sequence, "skip":skip}),
                ),
            },
        }),
        chrono::DateTime::from_timestamp_millis(sequence as i64).expect("time"),
        sequence,
        None,
    );
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope: GraphChangeCodec::encode_source_event(
            Arc::new(event),
            &fixture_support::component_id(721),
            StreamId::try_new("source/out").expect("stream"),
            sequence + 1_000,
            None,
        )
        .expect("source event"),
    }
}

struct QueuedSource {
    descriptor: ComponentDescriptor,
    inputs: std::collections::VecDeque<ChangeEnvelope>,
}

#[async_trait]
impl ComputationComponent for QueuedSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for QueuedSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        match self.inputs.pop_front() {
            Some(envelope) => Ok(Some(OutputEnvelope::new(
                PortId::try_new("out").expect("port"),
                envelope,
            ))),
            None => std::future::pending().await,
        }
    }
}

struct ForwardSink {
    descriptor: ComponentDescriptor,
    sender: tokio::sync::mpsc::Sender<ChangeEnvelope>,
}

#[async_trait]
impl ComputationComponent for ForwardSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for ForwardSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.sender.send(input.envelope).await?;
        Ok(())
    }
}

/// Evaluate each producer's inputs, in order, with the query plugin in a graph
/// and return its first `outputs` result envelopes. Each producer owns one
/// stream; the query merges them.
async fn evaluate(
    producers: Vec<(StreamId, Vec<ChangeEnvelope>)>,
    outputs: usize,
) -> Vec<ChangeEnvelope> {
    let definition = ContinuousQueryDefinition {
        graph_id: "middleware-progress".into(),
        id: fixture_support::component_id(46),
        query: "MATCH (n:Item) RETURN n.value AS value".into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").expect("stream"),
        outbox_capacity: std::num::NonZeroUsize::new(8).expect("capacity"),
    };
    let (sender, mut received) = tokio::sync::mpsc::channel(outputs.max(1));
    let mut builder = ComputationGraph::builder("middleware-progress")
        .sink(
            ComponentName::try_new("results").expect("name"),
            Box::new(ForwardSink {
                descriptor: ComponentDescriptor::try_new(
                    fixture_support::component_id(47),
                    vec![PortDescriptor::new(
                        PortId::try_new("in").expect("port"),
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )
                .expect("sink"),
                sender,
            }),
        )
        .connect(
            EdgeDefinition::new(endpoint(46, "out"), endpoint(47, "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    for ((stream, inputs), producer) in producers.into_iter().zip(40..) {
        builder = builder
            .source(
                ComponentName::try_new(format!("inputs-{producer}")).expect("name"),
                Box::new(QueuedSource {
                    descriptor: port_descriptor(producer, "out", PortDirection::Output),
                    inputs: inputs.into(),
                }),
            )
            .bind_stream(endpoint(producer, "out"), stream)
            .connect(
                EdgeDefinition::new(endpoint(producer, "out"), endpoint(46, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
    }
    let mut graph = query_support::add_query(
        builder,
        ComponentName::try_new("query").expect("name"),
        &definition,
        Arc::new(drasi_core::computation::InMemoryComputationProvider),
        QueryPublicationMode::Atomic,
    )
    .expect("query")
    .build()
    .expect("graph");
    let run = graph.start().expect("start");
    let control = run.control();
    let (result, results) = tokio::join!(run, async {
        let mut results = Vec::new();
        while results.len() < outputs {
            results.push(
                tokio::time::timeout(std::time::Duration::from_secs(10), received.recv())
                    .await
                    .expect("query output")
                    .expect("result sink"),
            );
        }
        control.cancel();
        results
    });
    assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
    graph.shutdown().await.expect("shutdown");
    results
}

/// The `value` of each row a result envelope adds.
fn added(envelope: &ChangeEnvelope) -> Vec<u64> {
    QueryChangeCodec::to_legacy_result(envelope)
        .expect("result")
        .results
        .into_iter()
        .map(|diff| match diff {
            drasi_lib::channels::ResultDiff::Add { data, .. } => {
                data["value"].as_u64().expect("row value")
            }
            other => panic!("unexpected result change {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn expansion_is_not_deduplicated_and_filtered_events_advance_downstream_progress() {
    let mut registry = MiddlewareTypeRegistry::new();
    registry.register(Arc::new(ExpandOrFilter));
    let mut definition = definition();
    definition.middleware =
        vec![SourceMiddlewareConfig::new("expand", "step", serde_json::Map::new())];
    let mut transformer =
        MiddlewareTransformer::new(definition, Arc::new(registry)).expect("transformer");
    transformer
        .start(&lifecycle_contexts::start())
        .await
        .expect("start transformer");

    let mut expanded = transformer
        .transform(raw_source_input(77, false))
        .await
        .expect("expand");
    assert_eq!(expanded.len(), 1);
    assert_eq!(expanded[0].envelope.changes().operations().len(), 2);
    let expanded = expanded.remove(0).envelope;

    let filtered = transformer
        .transform(raw_source_input(78, true))
        .await
        .expect("filter");
    assert_eq!(filtered.len(), 1);
    assert!(filtered[0].envelope.changes().is_empty());
    let filtered = filtered[0].envelope.clone();
    let later = transformer
        .transform(raw_source_input(80, false))
        .await
        .expect("expand later input")
        .remove(0)
        .envelope;
    transformer
        .stop(&lifecycle_contexts::stop())
        .await
        .expect("stop transformer");

    // Each stream ends with an input that has a result, so the filtered
    // position would have produced output before it. A graph producer cannot
    // repeat an output position, so redelivered positions never reach the
    // query here.
    let middleware = expanded.system().stream().clone();
    let results = evaluate(
        vec![
            (middleware, vec![expanded, filtered, later]),
            (
                StreamId::try_new("source/out").expect("stream"),
                vec![raw_source_input(78, false).envelope, raw_source_input(79, false).envelope],
            ),
        ],
        4,
    )
    .await;
    let mut rows: Vec<_> = results.iter().map(added).collect();
    rows.sort();
    assert_eq!(
        rows,
        vec![vec![77, 77], vec![78], vec![79], vec![80, 80]],
        "an expansion is not deduplicated, a filtered position produces no rows, and a \
         derived filter must not suppress a distinct raw branch with the same causal sequence"
    );
}

#[allow(dead_code)]
mod lifecycle_contexts {
    use drasi_lib::computation::v1::{
        CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
        PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    };

    fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }

    pub fn initialize() -> InitializeContext {
        InitializeContext::new(scope())
    }

    pub fn start() -> StartContext {
        StartContext::new(scope())
    }

    pub fn pause() -> PauseContext {
        PauseContext::new(scope())
    }

    pub fn resume() -> ResumeContext {
        ResumeContext::new(scope())
    }

    pub fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }

    pub fn dispose() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
            .expect("shutdown preserves state")
    }

    pub fn erase() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
            .expect("removal may erase state")
    }
}
