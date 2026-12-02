// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(all(test, feature = "otel-context"))]

use crate::support::computation as computation_support;
use crate::support::query as query_support;

use drasi_lib::observability::{ExecutionContext, ExecutionScope, TraceContextV1};
use std::sync::Arc;

fn id(name: &str) -> drasi_lib::ComponentId {
    computation_support::component(match name {
        "source" => 1,
        "query" => 2,
        "sink" => 3,
        "worker-service" => 4,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

fn context(id: u8, sampled: bool) -> ExecutionContext {
    ExecutionContext::new(
        TraceContextV1::new([id; 16], [id; 8], u8::from(sampled), None)
            .expect("valid trace context"),
    )
}

mod traces {
    use super::*;
    use async_trait::async_trait;
    use drasi_core::{
        computation::InMemoryComputationProvider,
        models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    };
    use drasi_lib::{
        computation::v1::*,
        observability::{
            OpenTelemetryContextAdapter, TelemetryOptions, TelemetryProfile, TelemetrySettings,
            TELEMETRY_TARGET,
        },
    };
    use opentelemetry::trace::TracerProvider;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
    use std::{
        num::NonZeroUsize,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::{filter::filter_fn, prelude::*};

    fn name(value: &str) -> drasi_lib::ComponentName {
        drasi_lib::ComponentName::try_new(value).expect("component name")
    }

    fn telemetry() -> TelemetryOptions {
        TelemetryOptions::new(TelemetrySettings::new(TelemetryProfile::Debug).with_metrics(false))
            .with_instance_id("async-tests")
            .with_context_adapter(Arc::new(OpenTelemetryContextAdapter))
    }

    fn definition() -> ContinuousQueryDefinition {
        ContinuousQueryDefinition {
            graph_id: "async-tests".into(),
            id: id("query"),
            query: "MATCH (n:Item) RETURN n.name AS name".into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: StreamId::try_new("query/out").expect("valid stream ID"),
            outbox_capacity: NonZeroUsize::new(8).expect("non-zero capacity"),
        }
    }

    fn change(sequence: u64) -> ChangeEnvelope {
        GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("source", &sequence.to_string()),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: sequence,
                    },
                    properties: ElementPropertyMap::from(
                        serde_json::json!({"name": sequence.to_string()}),
                    ),
                },
            },
            StreamId::try_new("source/out").expect("valid stream ID"),
            sequence,
            None,
        )
        .expect("encodable change")
    }

    struct Bootstrap {
        rows: usize,
        calls: Arc<AtomicUsize>,
        fail: bool,
    }

    struct EmptySource(ComponentDescriptor);

    #[async_trait]
    impl ComputationComponent for EmptySource {
        fn description(&self) -> ComponentDescription {
            ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        drasi_lib::passive_component_lifecycle!();
    }

    #[async_trait]
    impl EnvelopeSource for EmptySource {
        async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
            Ok(None)
        }
    }

    struct DrainSink(ComponentDescriptor);

    #[async_trait]
    impl ComputationComponent for DrainSink {
        fn description(&self) -> ComponentDescription {
            ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        drasi_lib::passive_component_lifecycle!();
    }

    #[async_trait]
    impl EnvelopeSink for DrainSink {
        fn completion(&self) -> SinkCompletion {
            SinkCompletion::Handled
        }
        async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl ComputationBootstrapProvider for Bootstrap {
        async fn snapshot(&self) -> anyhow::Result<ComputationBootstrapSnapshot> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert!(!ExecutionContext::current().is_empty());
            let mut rows: Vec<_> = (1..=self.rows).map(|row| Ok(change(row as u64))).collect();
            if self.fail {
                rows.push(Err(anyhow::anyhow!("snapshot failed")));
            }
            Ok(ComputationBootstrapSnapshot {
                changes: Box::pin(futures::stream::iter(rows)),
                watermarks: vec![],
            })
        }
    }

    async fn collect(future: impl std::future::Future<Output = ()>) -> Vec<SpanData> {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry().with(
            tracing_opentelemetry::layer()
                .with_tracer(provider.tracer("async-tests"))
                .with_filter(filter_fn(|metadata| {
                    metadata.is_span() && metadata.target() == TELEMETRY_TARGET
                })),
        );
        future.with_subscriber(subscriber).await;
        provider.force_flush().expect("flush spans");
        let spans = exporter.get_finished_spans().expect("finished spans");
        provider.shutdown().expect("shut down tracer provider");
        spans
    }

    fn field<'a>(span: &'a SpanData, name: &str) -> Option<&'a opentelemetry::Value> {
        span.attributes
            .iter()
            .find(|field| field.key.as_str() == name)
            .map(|field| &field.value)
    }

    /// Declare the plugin query with `bootstrap` as its bootstrap resource.
    fn bootstrapped_query(
        builder: ComputationGraphBuilder,
        bootstrap: Arc<dyn ComputationBootstrapProvider>,
    ) -> ComputationGraphBuilder {
        let definition = definition();
        let indexes = ResourceId::try_new("query-indexes").expect("valid resource ID");
        let snapshot = ResourceId::try_new("query-bootstrap").expect("valid resource ID");
        let mut specification =
            super::query_support::query_specification(&definition, QueryPublicationMode::Atomic)
                .expect("query specification");
        specification
            .dependencies
            .insert(Arc::from("indexes"), vec![indexes.clone()]);
        specification
            .dependencies
            .insert(Arc::from("bootstrap"), vec![snapshot.clone()]);
        builder
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                role: ResourceRole::IndexBackend,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from("query-indexes"),
            })
            .expect("declare index resource")
            .provide_resource(
                indexes,
                QueryIndexProviderResource::handle(
                    ResourceRole::IndexBackend,
                    Arc::new(InMemoryComputationProvider),
                ),
            )
            .expect("provide index resource")
            .declare_resource(ResourceSpecification {
                id: snapshot.clone(),
                role: ResourceRole::Bootstrap,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from("query-bootstrap"),
            })
            .expect("declare bootstrap resource")
            .provide_resource(
                snapshot,
                ResourceHandle::new(
                    ResourceRole::Bootstrap,
                    Arc::new(QueryBootstrapResource(bootstrap)),
                ),
            )
            .expect("provide bootstrap resource")
            .component(
                name("query"),
                specification,
                super::query_support::query_factory(),
            )
            .bind_stream(
                Endpoint::new(id("query"), PortId::try_new("out").expect("valid port ID")),
                definition.output_stream,
            )
    }

    async fn bootstrap_case(rows: usize, fail: bool) -> Vec<SpanData> {
        collect(async {
            let calls = Arc::new(AtomicUsize::new(0));
            let bootstrap: Arc<dyn ComputationBootstrapProvider> = Arc::new(Bootstrap {
                rows,
                calls: calls.clone(),
                fail,
            });
            let output_schema = QueryChangeCodec::schema().descriptor().clone();
            let builder = ComputationGraph::builder("async-tests")
                .with_telemetry(telemetry())
                .source(
                    name("source"),
                    Box::new(EmptySource(
                        ComponentDescriptor::try_new(
                            id("source"),
                            vec![PortDescriptor::new(
                                PortId::try_new("out").expect("valid port ID"),
                                PortDirection::Output,
                                GraphChangeCodec::schema().descriptor().clone(),
                                PipeRequirements::default(),
                            )],
                        )
                        .expect("source descriptor"),
                    )),
                )
                .sink(
                    name("sink"),
                    Box::new(DrainSink(
                        ComponentDescriptor::try_new(
                            id("sink"),
                            vec![PortDescriptor::new(
                                PortId::try_new("in").expect("valid port ID"),
                                PortDirection::Input,
                                output_schema,
                                PipeRequirements::default(),
                            )],
                        )
                        .expect("sink descriptor"),
                    )),
                )
                .bind_stream(
                    Endpoint::new(id("source"), PortId::try_new("out").expect("valid port ID")),
                    StreamId::try_new("source/out").expect("valid stream ID"),
                )
                .connect(
                    EdgeDefinition {
                        from: Endpoint::new(
                            id("source"),
                            PortId::try_new("out").expect("valid port ID"),
                        ),
                        to: Endpoint::new(
                            id("query"),
                            PortId::try_new("in").expect("valid port ID"),
                        ),
                    },
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                )
                .connect(
                    EdgeDefinition::new(
                        Endpoint::new(id("query"), PortId::try_new("out").expect("valid port ID")),
                        Endpoint::new(id("sink"), PortId::try_new("in").expect("valid port ID")),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                );
            let mut graph = bootstrapped_query(builder, bootstrap)
                .build()
                .expect("build graph");
            // No data inputs: exercise real lifecycle/bootstrap, then dispose.
            let run = graph.start().expect("start graph");
            let control = run.control();
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(run, async {
                    if fail {
                        let mut observed = control.subscribe_observed();
                        observed
                            .wait_for(|graph| graph.components[&id("query")].failure.is_some())
                            .await
                            .expect("observe query failure");
                        control.cancel();
                    }
                })
            })
            .await
            .expect("bootstrap graph must finish");
            assert_eq!(result.is_err(), fail);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            graph.shutdown().await.expect("shut down graph");
        })
        .await
    }

    #[tokio::test]
    async fn bootstrap_is_one_linked_root_without_per_row_details() {
        for rows in [0, 1, 25] {
            let spans = bootstrap_case(rows, false).await;
            let bootstrap: Vec<_> = spans
                .iter()
                .filter(|span| span.name == "query.bootstrap")
                .collect();
            assert_eq!(bootstrap.len(), 1);
            let bootstrap = bootstrap[0];
            assert_eq!(
                bootstrap.parent_span_id,
                opentelemetry::trace::SpanId::INVALID
            );
            assert_eq!(bootstrap.links.links.len(), 1);
            let start = spans
                .iter()
                .find(|span| {
                    span.name == "component.start"
                        && field(span, "component_id")
                            == Some(&opentelemetry::Value::String(
                                id("query").to_string().into(),
                            ))
                })
                .unwrap();
            assert_eq!(
                bootstrap.links.links[0].span_context.trace_id(),
                start.span_context.trace_id()
            );
            assert_eq!(
                bootstrap.links.links[0].span_context.span_id(),
                start.span_context.span_id()
            );
            assert_ne!(
                bootstrap.span_context.trace_id(),
                start.span_context.trace_id()
            );
            assert_eq!(
                field(bootstrap, "input_count"),
                Some(&opentelemetry::Value::I64(rows as i64))
            );
            assert_eq!(
                spans
                    .iter()
                    .filter(|span| span.name == "bootstrap.snapshot")
                    .count(),
                1
            );
            assert!(!spans
                .iter()
                .any(|span| matches!(span.name.as_ref(), "query.evaluate" | "query.commit")));
        }
    }

    #[tokio::test]
    async fn bootstrap_error_is_not_success() {
        let spans = bootstrap_case(2, true).await;
        let bootstrap = spans
            .iter()
            .find(|span| span.name == "query.bootstrap")
            .unwrap();
        assert_eq!(
            field(bootstrap, "outcome"),
            Some(&opentelemetry::Value::String("error".into()))
        );
        assert_eq!(
            field(bootstrap, "input_count"),
            Some(&opentelemetry::Value::I64(2))
        );
    }

    struct WorkService {
        descriptor: ComponentDescriptor,
        inputs: tokio::sync::mpsc::Receiver<ExecutionContext>,
        done: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl ComputationComponent for WorkService {
        fn description(&self) -> ComponentDescription {
            ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        drasi_lib::passive_component_lifecycle!();
    }

    #[async_trait]
    impl ComputationService for WorkService {
        async fn run(&mut self) -> anyhow::Result<()> {
            let worker = drasi_lib::observability::WorkerTelemetry::capture();
            let mut processed = 0;
            while let Some(context) = self.inputs.recv().await {
                worker
                    .service_work(&context)?
                    .run(async {
                        tokio::task::yield_now().await;
                        assert_eq!(
                            ExecutionScope::current_component()
                                .expect("component scope")
                                .identity
                                .component_id()
                                .expect("component ID")
                                .as_str(),
                            id("worker-service").as_str(),
                        );
                        Ok::<_, anyhow::Error>(())
                    })
                    .await?;
                processed += 1;
                if processed == 2 {
                    self.done.notify_one();
                }
            }
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn graph_service_traces_actual_units_not_its_idle_lifetime() {
        let spans = collect(async {
            let (send, receive) = tokio::sync::mpsc::channel(2);
            let done = Arc::new(tokio::sync::Notify::new());
            let mut graph = ComputationGraph::builder("async-tests")
                .with_telemetry(telemetry())
                .service(
                    name("worker-service"),
                    Box::new(WorkService {
                        descriptor: ComponentDescriptor::try_new(id("worker-service"), vec![])
                            .unwrap(),
                        inputs: receive,
                        done: done.clone(),
                    }),
                )
                .build()
                .unwrap();
            let run = graph.start().unwrap();
            let control = run.control();
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(run, async {
                    for id in [21, 22] {
                        send.send(context(id, true)).await.unwrap();
                    }
                    done.notified().await;
                    control.cancel();
                })
            })
            .await
            .unwrap();
            assert!(matches!(result, Err(GraphError::Cancelled)));
            graph.shutdown().await.unwrap();
        })
        .await;
        let work: Vec<_> = spans
            .iter()
            .filter(|span| span.name == "component.process")
            .collect();
        assert_eq!(work.len(), 2);
        for id in [21, 22] {
            assert!(work
                .iter()
                .any(|span| span.span_context.trace_id().to_bytes() == [id; 16]
                    && span.parent_span_id.to_bytes() == [id; 8]));
        }
        assert!(work.iter().all(|span| field(span, "component_id")
            == Some(&opentelemetry::Value::String(
                id("worker-service").to_string().into()
            ))));
    }
}
