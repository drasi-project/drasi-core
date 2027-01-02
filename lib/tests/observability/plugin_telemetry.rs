// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The metrics and the log lines that a component makes itself have its identity, in each instance
//! and after an exchange of its object.

use crate::support::metrics;

use drasi_lib::internals::Graph;
use drasi_lib::{graph::*, observability::*};
use metrics::RecordingMetrics;
use std::{sync::Arc, time::Duration};

const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";

fn graph(recorder: &RecordingMetrics, instance: &str) -> anyhow::Result<Graph> {
    Ok(Graph::builder("plugin-graph")
        .with_telemetry(
            TelemetryOptions::new(
                TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false),
            )
            .with_instance_id(instance)
            .with_metric_context(MetricRegistrationContext::new(
                Arc::new(recorder.clone()),
                Default::default(),
            )?),
        )
        .build()?)
}

fn binding(graph: &Graph, instance: &str, generation: u64) -> anyhow::Result<PluginTelemetry> {
    Ok(graph.telemetry().plugin_binding(
        TelemetryScope::graph(instance, "plugin-graph")?
            .component(ComponentId::try_new(PROBE_ID)?, ComponentRole::Service),
        generation,
        "test-telemetry",
        None,
    )?)
}

#[test]
fn direct_static_handles_match_replacement_accounting_and_isolate_instances() -> anyhow::Result<()>
{
    let recorder = RecordingMetrics::default();
    let graph_a = graph(&recorder, "one")?;
    let graph_b = graph(&recorder, "two")?;
    let old = binding(&graph_a, "one", 1)?;
    let emitter = old.metrics();
    let counter = emitter.counter("frames_received", MetricUnit::Events, "Frames")?;
    let gauge = emitter.gauge("queued_frames", MetricUnit::Events, "Queued")?;
    counter.absolute(100);
    gauge.set(7.0);
    let next = binding(&graph_a, "one", 2)?;
    let replacement = next
        .metrics()
        .counter("frames_received", MetricUnit::Events, "Frames")?;
    for absolute in [10, 10, 8] {
        replacement.absolute(absolute);
    }
    replacement.clone().increment(5);
    let again = next
        .metrics()
        .counter("frames_received", MetricUnit::Events, "Frames")?;
    again.absolute(15);
    again.absolute(20);
    counter.absolute(105);
    gauge.set(10.0);
    old.retire()?;
    counter.absolute(120);
    gauge.set(11.0);
    assert_eq!(
        recorder.count(
            "drasi.plugin.test-telemetry.frames_received",
            &[("instance_id", "one")]
        ),
        125
    );
    assert_eq!(
        recorder.gauge_samples("drasi.plugin.test-telemetry.queued_frames", &[]),
        vec![0.0, 7.0, 10.0, 0.0]
    );
    let other = binding(&graph_b, "two", 1)?;
    other
        .metrics()
        .counter("frames_received", MetricUnit::Events, "Frames")?
        .absolute(4);
    assert_eq!(
        recorder.count(
            "drasi.plugin.test-telemetry.frames_received",
            &[("instance_id", "two")]
        ),
        4
    );
    drop(graph_a);
    replacement.increment(10);
    assert_eq!(
        recorder.count(
            "drasi.plugin.test-telemetry.frames_received",
            &[("instance_id", "one")]
        ),
        125
    );
    other
        .metrics()
        .counter("frames_received", MetricUnit::Events, "Frames")?
        .increment(1);
    assert_eq!(
        recorder.count(
            "drasi.plugin.test-telemetry.frames_received",
            &[("instance_id", "two")]
        ),
        5
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn log_metadata_preserves_original_time_target_fields_and_scope() -> anyhow::Result<()> {
    let recorder = RecordingMetrics::default();
    let graph = graph(&recorder, "logs")?;
    let logging = ComponentLogRuntime::new(LogPolicy::new("info")?)?;
    let binding = graph.telemetry().plugin_binding(
        TelemetryScope::graph("logs", "plugin-graph")?
            .component(ComponentId::try_new(PROBE_ID)?, ComponentRole::Service),
        1,
        "test",
        Some(logging.clone()),
    )?;
    let context = TraceContext::new([1; 16], [2; 8], 0, None)?;
    let record = TelemetryLogRecord {
        time_unix_ns: 1_234_567_890,
        level: TelemetryLogLevel::Info,
        target: "test::decode".into(),
        message: "decoded".into(),
        attributes: vec![("count".into(), TelemetryAttribute::I64(3))],
        context: Some(context.clone()),
    };
    assert_eq!(binding.submit_log(&record), TelemetrySubmission::Accepted);
    logging.flush().await?;
    let messages = logging
        .registry()
        .get_history_by_key(&ComponentLogKey::new(
            "logs",
            ComponentRole::Service,
            ComponentId::try_new(PROBE_ID)?,
        ))
        .await;
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].timestamp.timestamp_nanos_opt(),
        Some(1_234_567_890)
    );
    let metadata = messages[0].metadata.as_ref().expect("log metadata");
    assert_eq!(metadata.target, record.target);
    assert_eq!(metadata.context, Some(context));
    assert_eq!(metadata.attributes, record.attributes);
    assert_eq!(metadata.graph_id, "plugin-graph");
    logging.shutdown(Duration::from_secs(2)).await?;
    Ok(())
}
