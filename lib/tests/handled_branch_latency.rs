// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use async_trait::async_trait;
use drasi_core::{
    graph::InMemoryIndexProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{graph::*, observability::*, ComponentName};
use std::{collections::VecDeque, num::NonZeroUsize, sync::Arc, time::Duration};
use tokio::sync::{Notify, Semaphore};

// Its own test program: drasi-host-sdk's plugin_handled_branch_latency test
// includes this file as a module, so the file includes its own fixtures, which
// a shared program (with `crate::support`) would load twice.
#[path = "support/graph_fixtures.rs"]
mod graph_support;
#[path = "support/query/mod.rs"]
mod query_support;
use graph_support::{port, stream};
#[path = "support/metrics.rs"]
mod recording;
use recording::RecordingMetrics;

const LATENCY: &str = "drasi.pipeline.end_to_end.duration";

/// Stable fixture UUIDs; metric labels carry these IDs, not the component names.
pub(crate) fn component(label: &str) -> ComponentId {
    graph_support::component(match label {
        "source" => 0x4a71_0001,
        "query" => 0x4a71_0002,
        "plugin" => 0x4a71_0003,
        "reaction" => 0x4a71_0004,
        "a" => 0x4a71_0005,
        "b" => 0x4a71_0006,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

fn name(label: &str) -> ComponentName {
    ComponentName::try_new(label).expect("fixture component name")
}

fn endpoint(id: &str, port_name: &str) -> Endpoint {
    graph_support::endpoint(&component(id), port_name)
}

fn edge(from: &str, to: &str) -> EdgeDefinition {
    graph_support::edge(&component(from), &component(to))
}

struct TestSource {
    descriptor: ComponentDescriptor,
    inputs: VecDeque<ChangeEnvelope>,
}

#[async_trait]
impl Component for TestSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for TestSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self
            .inputs
            .pop_front()
            .map(|input| OutputEnvelope::new(port("out"), input)))
    }
}

struct TestReaction {
    descriptor: ComponentDescriptor,
    completion: ReactionCompletion,
    entered: Arc<Notify>,
    permits: Arc<Semaphore>,
    finished: Arc<Notify>,
    fail: bool,
}

#[async_trait]
impl Component for TestReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        self.completion
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        assert_eq!(input.envelope.changes().operations().len(), 2);
        self.entered.notify_one();
        self.permits.acquire().await?.forget();
        self.finished.notify_one();
        anyhow::ensure!(!self.fail, "controlled reaction failure");
        Ok(())
    }
}

fn descriptor(
    id: &str,
    direction: PortDirection,
    schema: &SchemaDescriptor,
) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        component(id),
        vec![PortDescriptor::new(
            port(if direction == PortDirection::Output {
                "out"
            } else {
                "in"
            }),
            direction,
            schema.clone(),
            Default::default(),
        )],
    )
    .expect("valid handled-latency component descriptor")
}

fn input() -> ChangeEnvelope {
    input_sequence(1)
}

fn input_sequence(sequence: u64) -> ChangeEnvelope {
    let changes = ["a", "b"].map(|id| SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", &format!("{id}-{sequence}")),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: 100,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"name": id})),
        },
    });
    GraphChangeCodec::encode_changes(&changes, stream("source"), sequence, None)
        .expect("encode handled-latency input changes")
}

fn query_definition() -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "handled-latency".into(),
        id: component("query"),
        query: "MATCH (n:Person) RETURN n.name AS name".into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: stream("query"),
        outbox_capacity: NonZeroUsize::new(8).expect("nonzero test outbox capacity"),
    }
}

trait WithQuery: Sized {
    fn plugin_query(self) -> Self;
}

impl WithQuery for GraphBuilder {
    fn plugin_query(self) -> Self {
        query_support::add_query(
            self,
            name("query"),
            &query_definition(),
            Arc::new(InMemoryIndexProvider),
            QueryPublicationMode::Atomic,
        )
        .expect("declare handled-latency query")
    }
}

fn options(metrics: &RecordingMetrics, enabled: bool, excluded: bool) -> TelemetryOptions {
    let mut settings = TelemetrySettings::new(TelemetryProfile::Basic)
        .with_tracing(false)
        .with_sampling(RootSampling::Never);
    if enabled {
        settings = settings.with_handled_branch_latency(Default::default());
    }
    if excluded {
        settings = settings.exclude_metrics("end_to_end");
    }
    TelemetryOptions::new(settings)
        .with_instance_id("instance")
        .with_metric_context(
            MetricRegistrationContext::new(Arc::new(metrics.clone()), Default::default())
                .expect("valid handled-latency metric context"),
        )
}

type Gate = (Arc<Notify>, Arc<Semaphore>, Arc<Notify>);
fn reaction(id: &str, completion: ReactionCompletion, fail: bool) -> (TestReaction, Gate) {
    let gate = (
        Arc::new(Notify::new()),
        Arc::new(Semaphore::new(0)),
        Arc::new(Notify::new()),
    );
    (
        TestReaction {
            descriptor: descriptor(
                id,
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor(),
            ),
            completion,
            fail,
            entered: gate.0.clone(),
            permits: gate.1.clone(),
            finished: gate.2.clone(),
        },
        gate,
    )
}

#[tokio::test(start_paused = true)]
async fn exact_fan_out_duration_is_per_envelope_and_reaction_without_tracing() {
    let metrics = RecordingMetrics::default();
    let (one, a) = reaction("a", ReactionCompletion::Handled, false);
    let (two, b) = reaction("b", ReactionCompletion::Handled, false);
    let mut graph = Graph::builder("handled-latency")
        .with_telemetry(options(&metrics, true, false))
        .source(
            name("source"),
            Box::new(TestSource {
                descriptor: descriptor(
                    "source",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor(),
                ),
                inputs: [input()].into(),
            }),
        )
        .plugin_query()
        .reaction(name("a"), Box::new(one))
        .reaction(name("b"), Box::new(two))
        .bind_stream(endpoint("source", "out"), stream("source"))
        .connect(
            edge("source", "query"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("query", "a"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("query", "b"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()
        .unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        tokio::join!(a.0.notified(), b.0.notified());
        assert!(metrics.histogram(LATENCY, &[]).is_empty());
        tokio::time::advance(Duration::from_millis(100)).await;
        a.1.add_permits(1);
        metrics
            .wait_for(|| {
                metrics
                    .histogram(LATENCY, &[("component_id", component("a").as_str())])
                    .len()
                    == 1
            })
            .await;
        let query = component("query");
        let query_label = ("query_id", query.as_str());
        let a_id = component("a");
        let a_label = ("component_id", a_id.as_str());
        let steady_labels = [a_label, query_label, ("phase", "steady")];
        assert_eq!(metrics.histogram(LATENCY, &steady_labels), [0.100]);
        assert!(metrics
            .histogram(LATENCY, &[("component_id", component("b").as_str())])
            .is_empty());
        tokio::time::advance(Duration::from_millis(150)).await;
        b.1.add_permits(1);
        metrics
            .wait_for(|| {
                metrics
                    .histogram(LATENCY, &[("component_id", component("b").as_str())])
                    .len()
                    == 1
            })
            .await;
        assert_eq!(
            metrics.histogram(LATENCY, &[("component_id", component("b").as_str())]),
            [0.250]
        );
        control.cancel();
    });
    assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
    graph.shutdown().await.unwrap();
    assert_eq!(metrics.histogram(LATENCY, &[]).len(), 2);
}

#[tokio::test]
async fn disabled_excluded_and_acceptance_only_paths_never_record_success_latency() {
    for (enabled, excluded, completion) in [
        (false, false, ReactionCompletion::Handled),
        (true, true, ReactionCompletion::Handled),
        (true, false, ReactionCompletion::Accepted),
    ] {
        let metrics = RecordingMetrics::default();
        let (reaction, gate) = reaction("reaction", completion, false);
        let mut graph = Graph::builder("handled-latency")
            .with_telemetry(options(&metrics, enabled, excluded))
            .source(
                name("source"),
                Box::new(TestSource {
                    descriptor: descriptor(
                        "source",
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor(),
                    ),
                    inputs: [input()].into(),
                }),
            )
            .plugin_query()
            .reaction(name("reaction"), Box::new(reaction))
            .bind_stream(endpoint("source", "out"), stream("source"))
            .connect(
                edge("source", "query"),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                edge("query", "reaction"),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build()
            .unwrap();
        assert_eq!(
            graph
                .telemetry()
                .handled_branch_diagnostics()
                .unwrap()
                .is_some(),
            enabled && !excluded
        );
        let run = graph.start().unwrap();
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            gate.0.notified().await;
            gate.1.add_permits(1);
            metrics
                .wait_for(|| {
                    metrics.count(
                        "drasi.component.inputs_processed",
                        &[("component_id", component("reaction").as_str())],
                    ) == 1
                })
                .await;
            control.cancel();
        });
        assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
        graph.shutdown().await.unwrap();
        assert!(metrics.matching(LATENCY, &[]).is_empty());
    }
}

#[tokio::test]
async fn failed_handler_never_records_success_latency() {
    let metrics = RecordingMetrics::default();
    let (reaction, gate) = reaction("reaction", ReactionCompletion::Handled, true);
    let mut graph = Graph::builder("handled-latency")
        .with_telemetry(options(&metrics, true, false))
        .source(
            name("source"),
            Box::new(TestSource {
                descriptor: descriptor(
                    "source",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor(),
                ),
                inputs: [input()].into(),
            }),
        )
        .plugin_query()
        .reaction(name("reaction"), Box::new(reaction))
        .bind_stream(endpoint("source", "out"), stream("source"))
        .connect(
            edge("source", "query"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("query", "reaction"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()
        .unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        gate.0.notified().await;
        gate.1.add_permits(1);
        metrics
            .wait_for(|| {
                metrics.count(
                    "drasi.errors",
                    &[("component_id", component("reaction").as_str())],
                ) == 1
            })
            .await;
        control.cancel();
    });
    assert!(result.is_err());
    assert!(metrics.histogram(LATENCY, &[]).is_empty());
    graph.shutdown().await.unwrap();
}

#[allow(dead_code)]
pub(crate) async fn continuous_model_pipeline(
    model: Box<dyn ContinuousModel>,
    expected_sample: bool,
) {
    let metrics = RecordingMetrics::default();
    let (reaction, gate) = reaction("reaction", ReactionCompletion::Handled, false);
    let mut graph = Graph::builder("handled-latency")
        .with_telemetry(options(&metrics, true, false))
        .source(
            name("source"),
            Box::new(TestSource {
                descriptor: descriptor(
                    "source",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor(),
                ),
                inputs: [input()].into(),
            }),
        )
        .plugin_query()
        .continuous_model(name("plugin"), model)
        .reaction(name("reaction"), Box::new(reaction))
        .bind_stream(endpoint("source", "out"), stream("source"))
        .bind_stream(endpoint("plugin", "out"), stream("plugin"))
        .connect(
            edge("source", "query"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("query", "plugin"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .connect(
            edge("plugin", "reaction"),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()
        .expect("build handled-latency graph");
    let run = graph.start().expect("start handled-latency graph");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        if tokio::time::timeout(Duration::from_secs(10), gate.0.notified())
            .await
            .is_err()
        {
            let observed = control.observed();
            let failures = observed
                .components
                .iter()
                .filter_map(|(id, component)| {
                    component.failure.as_ref().map(|failure| (id, failure))
                })
                .collect::<Vec<_>>();
            panic!("continuous model did not deliver its retained input: {failures:?}");
        }
        assert!(metrics.histogram(LATENCY, &[]).is_empty());
        tokio::time::advance(Duration::from_millis(123)).await;
        gate.1.add_permits(1);
        if expected_sample {
            metrics
                .wait_for(|| !metrics.histogram(LATENCY, &[]).is_empty())
                .await;
            assert_eq!(
                metrics.histogram(LATENCY, &[("query_id", component("query").as_str())]),
                [0.123]
            );
        } else {
            metrics
                .wait_for(|| {
                    metrics.count(
                        "drasi.component.inputs_processed",
                        &[("component_id", component("reaction").as_str())],
                    ) == 1
                })
                .await;
            assert!(metrics.histogram(LATENCY, &[]).is_empty());
        }
        control.cancel();
    });
    assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
    graph
        .shutdown()
        .await
        .expect("shut down handled-latency graph");
}

struct DrivenSource {
    descriptor: ComponentDescriptor,
    receive: tokio::sync::mpsc::Receiver<ChangeEnvelope>,
}
#[async_trait]
impl Component for DrivenSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Source for DrivenSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self
            .receive
            .recv()
            .await
            .map(|input| OutputEnvelope::new(port("out"), input)))
    }
}
struct BatchReaction(TestReaction);
#[async_trait]
impl Component for BatchReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        self.0.descriptor()
    }
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Reaction for BatchReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    fn batching(&self) -> anyhow::Result<Option<ReactionBatching>> {
        Ok(Some(ReactionBatching {
            max_inputs: 2,
            max_operations: 4,
            max_bytes: 1024 * 1024,
            max_delay_ms: 1000,
        }))
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.0.handle(input).await
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        assert_eq!(inputs.len(), 2);
        self.0.handle(inputs[0].clone()).await
    }
}

#[tokio::test(start_paused = true)]
async fn combined_batch_preserves_distinct_ingress_starts_and_excludes_source_wait() {
    let metrics = RecordingMetrics::default();
    let (reaction, gate) = reaction("reaction", ReactionCompletion::Handled, false);
    let (send, receive) = tokio::sync::mpsc::channel(2);
    let mut graph = Graph::builder("handled-latency")
        .with_telemetry(options(&metrics, true, false))
        .source(
            name("source"),
            Box::new(DrivenSource {
                descriptor: descriptor(
                    "source",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor(),
                ),
                receive,
            }),
        )
        .plugin_query()
        .reaction(name("reaction"), Box::new(BatchReaction(reaction)))
        .bind_stream(endpoint("source", "out"), stream("source"))
        .connect(
            edge("source", "query"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .connect(
            edge("query", "reaction"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .build()
        .unwrap();
    let run = graph.start().unwrap();
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        // Source polling/receipt waiting happens before the timing origin exists.
        tokio::time::advance(Duration::from_secs(10)).await;
        send.send(input_sequence(1)).await.unwrap();
        metrics
            .wait_for(|| metrics.count("drasi.query.events_processed", &[]) == 1)
            .await;
        tokio::time::advance(Duration::from_millis(50)).await;
        send.send(input_sequence(2)).await.unwrap();
        gate.0.notified().await;
        assert!(metrics.histogram(LATENCY, &[]).is_empty());
        tokio::time::advance(Duration::from_millis(200)).await;
        gate.1.add_permits(1);
        metrics
            .wait_for(|| metrics.histogram(LATENCY, &[]).len() == 2)
            .await;
        assert_eq!(metrics.histogram(LATENCY, &[]), [0.250, 0.200]);
        control.cancel();
    });
    assert!(matches!(result, Ok(()) | Err(GraphError::Cancelled)));
    graph.shutdown().await.unwrap();
}
