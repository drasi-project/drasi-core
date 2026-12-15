// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An OpenTelemetry source declared in a graph definition builds and feeds
//! a query on a memory store, on a durable store without `admission`, and
//! with durable `admission`. The graph binds the source's `state` slot to
//! its store in each case; the source keeps that state only with admission.

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::GraphDefinition;
use drasi_lib::test_support::{reconciliation::harness, results};
use drasi_lib::DrasiLib;
use drasi_plugin_sdk::testing::network::free_port;
use drasi_source_otel::proto::collector::metrics::v1::{
    metrics_service_client::MetricsServiceClient, ExportMetricsServiceRequest,
};
use drasi_source_otel::proto::common::v1::{any_value, AnyValue, KeyValue};
use drasi_source_otel::proto::metrics::v1::{
    metric, number_data_point, Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics,
};
use drasi_source_otel::proto::resource::v1::Resource;
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(30);

fn registry() -> Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_source_otel::plugin(),
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_continuous_model_query::plugin(),
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    Ok(plugins)
}

/// The definition with the source's `extra` fields and the document's
/// `top` fields.
fn definition(port: u16, top: Value, extra: Value) -> Result<GraphDefinition> {
    // Authored IDs: with a memory configuration store, a component on a
    // persistent store writes its `id` (M1.i).
    let mut source = json!({
        "id": "00000000-0000-4000-8000-0000000000c1",
        "kind": "drasi.source/otel",
        "config": {
            "host": "127.0.0.1",
            "protocols": ["grpc"],
            "grpcPort": port,
            "metricAllowlist": ["latency_p99_ms"],
        },
    });
    source
        .as_object_mut()
        .expect("object")
        .extend(extra.as_object().cloned().unwrap_or_default());
    let mut document = json!({
        "version": 1,
        "instance": {"id": "otel-definition", "allowExternalComponentIds": true},
        "sources": {"otel": source},
        "continuousModels": {
            "services": {
                "id": "00000000-0000-4000-8000-0000000000c2",
                "kind": "drasi.continuous-model/query",
                "inputs": ["otel"],
                "config": {"query": "MATCH (s:Service) RETURN s.name AS name"},
            },
        },
    });
    document
        .as_object_mut()
        .expect("object")
        .extend(top.as_object().cloned().unwrap_or_default());
    Ok(serde_json::from_value(document)?)
}

fn latency(service: &str) -> ExportMetricsServiceRequest {
    ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(Resource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: Some(AnyValue {
                        value: Some(any_value::Value::StringValue(service.into())),
                    }),
                }],
                ..Default::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![Metric {
                    name: "latency_p99_ms".into(),
                    data: Some(metric::Data::Gauge(Gauge {
                        data_points: vec![NumberDataPoint {
                            value: Some(number_data_point::Value::AsDouble(42.0)),
                            time_unix_nano: 1_700_000_000_000_000_000,
                            ..Default::default()
                        }],
                    })),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
    }
}

/// Builds and starts the instance, exports one metric and waits for the
/// query to show its service.
async fn exports_reach_the_query(top: Value, extra: Value) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = free_port();
    let plugins = registry()?;
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.path().join("storage"));
    let core = DrasiLib::builder()
        .with_component_factories(plugins.factory_registry()?)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_definition(definition(port, top, extra)?)
        .build()
        .await?;
    tokio::time::timeout(WAIT, core.start()).await??;
    harness::settle(&core).await?;

    MetricsServiceClient::connect(format!("http://127.0.0.1:{port}"))
        .await?
        .export(latency("checkout"))
        .await?;
    let rows =
        results::wait_query_rows_by_name(&core, "services", WAIT, |rows| !rows.is_empty()).await?;
    assert_eq!(rows, vec![json!({"name": "checkout"})]);
    core.stop().await?;
    Ok(())
}

fn durable_store() -> Value {
    json!({"durable": {"kind": "drasi.state-store/rocksdb", "config": {"path": "durable"}}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_otel_source_on_a_memory_store_builds() -> Result<()> {
    exports_reach_the_query(json!({}), json!({})).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_otel_source_on_a_durable_store_without_admission_builds() -> Result<()> {
    // The query stays on memory: a durable query refuses a volatile producer.
    exports_reach_the_query(
        json!({"stateStores": durable_store()}),
        json!({"stateStore": "durable"}),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_otel_source_with_durable_admission_builds() -> Result<()> {
    exports_reach_the_query(
        json!({"stateStores": durable_store(), "defaults": {"stateStore": "durable"}}),
        json!({"admission": {"stateStore": "durable", "capacity": 1000}}),
    )
    .await
}
