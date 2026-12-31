// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(test)]

use super::super::*;
use crate::graph::*;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use opentelemetry::trace::TracerProvider;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use std::{future::Future, sync::Arc};
use tracing::instrument::WithSubscriber;
use tracing_subscriber::{filter::filter_fn, prelude::*};

async fn record(future: impl Future<Output = ()>) -> Vec<SpanData> {
    record_filtered(TelemetryProfile::Debug, true, future).await
}

async fn record_filtered(
    profile: TelemetryProfile,
    phase_detail: bool,
    future: impl Future<Output = ()>,
) -> Vec<SpanData> {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let config = TelemetryOptions::new(TelemetrySettings::new(profile).with_metrics(false))
        .with_instance_id("async-tests")
        .with_context_adapter(Arc::new(OpenTelemetryContextAdapter))
        .resolve("async-tests", None)
        .unwrap();
    let owner = config
        .observations(
            ScopedComponent::new(
                crate::test_fixtures::named_component_id("query"),
                ComponentRole::ContinuousModel,
            )
            .with_continuous_query(),
            1,
        )
        .unwrap();
    async {
        let scope = ExecutionScope::new(Default::default())
            .with_component(
                TelemetryScope::graph("async-tests", "async-tests")
                    .unwrap()
                    .component(
                        crate::test_fixtures::named_component_id("query"),
                        ComponentRole::ContinuousModel,
                    )
                    .with_continuous_query(),
                1,
            )
            .with_adapter(config.context_adapter().cloned());
        owner.scope(scope.scope(future)).await;
    }
    .with_subscriber(
        tracing_subscriber::registry().with(
            tracing_opentelemetry::layer()
                .with_tracer(provider.tracer("async-tests"))
                .with_filter(filter_fn(move |metadata| {
                    metadata.is_span()
                        && metadata.target() == TELEMETRY_TARGET
                        && (phase_detail
                            || !matches!(
                                metadata.name(),
                                "query.prepare_input" | "query.prepare_output" | "query.finalize"
                            ))
                })),
        ),
    )
    .await;
    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    provider.shutdown().unwrap();
    spans
}

fn input(sequence: u64) -> InputEnvelope {
    InputEnvelope::new(
        PortId::try_new("in").unwrap(),
        GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("source", &sequence.to_string()),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: 1000,
                    },
                    properties: ElementPropertyMap::from(
                        serde_json::json!({"name": "item", "report_time": 1000}),
                    ),
                },
            },
            StreamId::try_new("source/out").unwrap(),
            sequence,
            None,
        )
        .unwrap(),
    )
    .with_execution_context(ExecutionContext::new(
        TraceContext::new([1; 16], [1; 8], 1, None).unwrap(),
    ))
}

fn field<'a>(span: &'a SpanData, name: &str) -> Option<&'a opentelemetry::Value> {
    span.attributes
        .iter()
        .rev()
        .find(|field| field.key.as_str() == name)
        .map(|field| &field.value)
}

#[tokio::test]
async fn worker_handling_keeps_parentage_and_batch_links_without_metrics_or_start_parents() {
    let spans = record(async {
        let worker = WorkerTelemetry::capture();
        let one = input(1).execution_context;
        let two = ExecutionContext::new(TraceContext::new([2; 16], [2; 8], 1, None).unwrap());
        worker
            .reaction(&one, 1)
            .unwrap()
            .run(async {
                tokio::task::yield_now().await;
                assert_ne!(ExecutionContext::current(), one);
                assert_eq!(
                    ExecutionScope::current_component()
                        .unwrap()
                        .identity
                        .component_id()
                        .unwrap()
                        .as_str(),
                    crate::test_fixtures::named_component_id("query").as_str()
                );
                Ok::<_, anyhow::Error>(())
            })
            .await
            .unwrap();
        worker
            .reaction_batch([&one, &two], 2, 2)
            .unwrap()
            .run(async { Err::<(), _>(anyhow::anyhow!("effect failed")) })
            .await
            .unwrap_err();
        let pending = worker
            .reaction(&one, 1)
            .unwrap()
            .run(std::future::pending::<anyhow::Result<()>>());
        tokio::pin!(pending);
        assert!(futures::poll!(&mut pending).is_pending());
    })
    .await;
    let single: Vec<_> = spans
        .iter()
        .filter(|span| span.name == "reaction.process")
        .collect();
    assert_eq!(single.len(), 2);
    assert!(single
        .iter()
        .all(|span| span.parent_span_id.to_bytes() == [1; 8]));
    assert!(single
        .iter()
        .any(|span| field(span, "outcome")
            == Some(&opentelemetry::Value::String("cancelled".into()))));
    let batch = spans
        .iter()
        .find(|span| span.name == "reaction.process_batch")
        .unwrap();
    assert_eq!(batch.parent_span_id, opentelemetry::trace::SpanId::INVALID);
    assert_eq!(batch.links.links.len(), 2);
    assert_eq!(
        field(batch, "outcome"),
        Some(&opentelemetry::Value::String("error".into()))
    );
}

#[tokio::test]
async fn service_work_is_bounded_and_idle_waiting_has_no_processing_span() {
    let spans = record(async {
        let worker = WorkerTelemetry::capture();
        for id in 1..=2 {
            let context =
                ExecutionContext::new(TraceContext::new([id; 16], [id; 8], 1, None).unwrap());
            worker
                .service_work(&context)
                .unwrap()
                .run(async {
                    tokio::task::yield_now().await;
                    assert_eq!(
                        ExecutionContext::current().trace().unwrap().trace_id(),
                        [id; 16]
                    );
                    Ok::<_, anyhow::Error>(())
                })
                .await
                .unwrap();
        }
        worker
            .scope(async {
                tokio::task::yield_now().await;
                assert!(ExecutionContext::current().is_empty());
            })
            .await;
    })
    .await;
    let processing: Vec<_> = spans
        .iter()
        .filter(|span| span.name == "component.process")
        .collect();
    assert_eq!(processing.len(), 2);
    assert!(processing.iter().all(|span| field(span, "operation")
        == Some(&opentelemetry::Value::String("service_work".into()))));
}
