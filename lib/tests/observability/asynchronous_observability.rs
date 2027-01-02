// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The traces as the adapter of OpenTelemetry gives them to an exporter. Only with the feature
//! `otel-context`.

#![cfg(all(test, feature = "otel-context"))]

use drasi_lib::observability::{ExecutionContext, ExecutionScope, TraceContext};
use std::sync::Arc;

fn context(id: u8, sampled: bool) -> ExecutionContext {
    ExecutionContext::new(
        TraceContext::new([id; 16], [id; 8], u8::from(sampled), None).expect("valid trace context"),
    )
}

mod traces {
    use super::*;
    use crate::data_flow_spans::{
        sends_a_big_and_a_small_order, tree, Shown, A_BIG_ORDER, A_SMALL_ORDER, IDENTITY,
    };
    use crate::support::declared_id;
    use drasi_contracts::contract::{self, component, Build, Error, Settings};
    use drasi_lib::{
        observability::{
            ComponentLogRuntime, LogPolicy, OpenTelemetryContextAdapter, TelemetryOptions,
            TelemetryProfile, TelemetrySettings, WorkerTelemetry, SPANS, TELEMETRY_TARGET,
        },
        DrasiLib,
    };
    use opentelemetry::trace::TracerProvider;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};

    use tokio::sync::{mpsc, Mutex, Notify};
    use tracing_subscriber::{filter::filter_fn, prelude::*};

    fn telemetry() -> TelemetryOptions {
        TelemetryOptions::new(TelemetrySettings::new(TelemetryProfile::Debug).with_metrics(false))
            .with_instance_id("async-tests")
            .with_context_adapter(Arc::new(OpenTelemetryContextAdapter))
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
        // The tasks of the graph run on the thread of the test.
        let guard = tracing::subscriber::set_default(subscriber);
        future.await;
        drop(guard);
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

    /// What the catalogue has of this span. The layer adds its own attributes, as the line of the code.
    fn shown(span: &SpanData) -> Option<Shown> {
        let known = SPANS.iter().find(|known| span.name == known.name)?;
        let values = span.attributes.iter().filter(|field| {
            let name = field.key.as_str();
            name == "outcome" || known.fields.contains(&name) || IDENTITY.contains(&name)
        });
        let [id, parent] = [span.span_context.span_id(), span.parent_span_id]
            .map(|id| u64::from_be_bytes(id.to_bytes()));
        Some(Shown {
            name: known.name.to_owned(),
            trace: u128::from_be_bytes(span.span_context.trace_id().to_bytes()),
            id,
            parent: (parent != 0).then_some(parent),
            values: values
                .map(|field| (field.key.to_string(), field.value.to_string()))
                .collect(),
            has_ended: true,
        })
    }

    /// The same tree as the one that the adapter of `data_flow_spans` sees.
    #[tokio::test]
    async fn one_trace_leads_from_a_push_to_each_reaction() {
        let sent = std::sync::OnceLock::new();
        let mut spans = collect(async {
            let settings = TelemetrySettings::new(TelemetryProfile::Basic).with_metrics(false);
            let telemetry = TelemetryOptions::new(settings)
                .with_context_adapter(Arc::new(OpenTelemetryContextAdapter));
            let core = sends_a_big_and_a_small_order(telemetry).await.unwrap();
            assert!(sent.set(core).is_ok());
        })
        .await;
        spans.sort_by_key(|span| span.start_time);
        let of_a_hook = |span: &&SpanData| {
            span.name.starts_with("component.") || span.name.starts_with("control.")
        };
        let of_the_data = spans.iter().filter(|span| !of_a_hook(span));
        let of_the_data: Vec<_> = of_the_data.filter_map(shown).collect();
        let core = sent.get().unwrap();
        let expected = format!("{A_BIG_ORDER}{A_SMALL_ORDER}");
        assert_eq!(tree(&of_the_data, core), expected);
        core.shutdown().await.result.unwrap();
    }

    /// The component whose code this is.
    fn own_id() -> drasi_lib::ComponentId {
        let scope = ExecutionScope::current_component().expect("component scope");
        scope.identity.component_id().expect("component ID").clone()
    }

    #[derive(Settings)]
    struct NoSettings {}

    /// A service of the program that gets its work with the context that it belongs to.
    struct WorkService {
        inputs: Arc<Mutex<mpsc::Receiver<ExecutionContext>>>,
        done: Arc<Notify>,
    }

    #[component("test/work")]
    impl contract::Service for WorkService {
        type Settings = NoSettings;

        fn build(_: NoSettings, _: &Build) -> contract::Result<Self> {
            Err(Error::permanent("only the program has the work"))
        }

        async fn run(&self) -> contract::Result<()> {
            let worker = WorkerTelemetry::capture();
            let mut inputs = self.inputs.lock().await;
            let mut processed = 0;
            while let Some(context) = inputs.recv().await {
                let work = worker.service_work(&context).map_err(Error::permanent)?;
                let worked = work.run(async {
                    tokio::task::yield_now().await;
                    Ok::<_, anyhow::Error>(own_id())
                });
                assert_eq!(worked.await.map_err(Error::permanent)?, own_id());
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
        let id = std::sync::OnceLock::new();
        let spans = collect(async {
            let (send, receive) = mpsc::channel(2);
            let (inputs, done) = (Arc::new(Mutex::new(receive)), Arc::new(Notify::new()));
            let finished = done.clone();
            let build = move |_, _: &Build| {
                Ok(WorkService {
                    inputs: inputs.clone(),
                    done: done.clone(),
                })
            };
            let logging = ComponentLogRuntime::new(LogPolicy::new("off").unwrap()).unwrap();
            let core = DrasiLib::builder()
                .with_id("async-tests")
                .with_component_logging(logging.clone())
                .with_telemetry(telemetry())
                .with_component_fn::<WorkService>(build)
                .with_definition_yaml(
                    "version: 1\nservices: { worker-service: { kind: test.service/work } }",
                )
                .build()
                .await
                .unwrap();
            id.set(declared_id(&core, "worker-service").unwrap())
                .unwrap();
            core.start().await.unwrap();
            for id in [21, 22] {
                send.send(context(id, true)).await.unwrap();
            }
            let limit = std::time::Duration::from_secs(10);
            tokio::time::timeout(limit, finished.notified())
                .await
                .unwrap();
            core.shutdown().await.result.unwrap();
            logging
                .shutdown(std::time::Duration::from_secs(10))
                .await
                .unwrap();
        })
        .await;
        let id = id.get().unwrap();
        let work: Vec<_> = spans
            .iter()
            .filter(|span| span.name == "component.process")
            .collect();
        assert_eq!(work.len(), 2);
        for number in [21, 22] {
            assert!(work
                .iter()
                .any(
                    |span| span.span_context.trace_id().to_bytes() == [number; 16]
                        && span.parent_span_id.to_bytes() == [number; 8]
                ));
        }
        assert!(work.iter().all(|span| field(span, "component_id")
            == Some(&opentelemetry::Value::String(id.to_string().into()))));
    }
}
