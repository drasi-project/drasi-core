// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::super::*;
use drasi_contracts::ComponentRole;
use std::{sync::Arc, time::Duration};

#[path = "../../../tests/support/metrics.rs"]
mod recording;
use recording::RecordingMetrics;

fn owner(metrics: &RecordingMetrics) -> Arc<ComponentObservations> {
    TelemetryOptions::new(TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false))
        .with_instance_id("metrics-tests")
        .with_metric_context(
            MetricRegistrationContext::new(
                Arc::new(metrics.clone()),
                RegistrationLimits::default(),
            )
            .unwrap(),
        )
        .resolve("graph", None)
        .unwrap()
        .observations(scoped("component", ComponentRole::Reaction), 1)
        .unwrap()
}

fn scoped(name: &str, role: ComponentRole) -> ScopedComponent {
    ScopedComponent::new(crate::test_fixtures::named_component_id(name), role)
}

#[tokio::test(start_paused = true)]
async fn worker_effect_success_precedes_checkpointing_and_stale_updates_are_fenced() {
    let metrics = RecordingMetrics::default();
    let owner = owner(&metrics);
    let worker = owner.scope(async { WorkerTelemetry::capture() }).await;
    let mut work = worker.reaction_batch_work();
    tokio::time::advance(Duration::from_secs(2)).await;
    work.finish(true);
    tokio::time::advance(Duration::from_secs(5)).await;
    drop(work);
    assert_eq!(
        metrics.histogram(
            "drasi.component.operation.duration",
            &[("operation", "reaction_batch"), ("outcome", "success")]
        ),
        vec![2.0]
    );
    let mut failed = worker.reaction_work();
    failed.finish(false);
    assert_eq!(
        metrics.count(
            "drasi.errors",
            &[("operation", "reaction"), ("error_kind", "processing")]
        ),
        1
    );
    assert_eq!(metrics.count("drasi.errors", &[]), 1);
    let mut stale = worker.reaction_work();
    owner.revoke();
    stale.finish(false);
    assert_eq!(metrics.count("drasi.errors", &[]), 1);
}

#[test]
fn exclusions_leave_no_detail_observer_or_recorder_registrations() {
    let metrics = RecordingMetrics::default();
    let graph = TelemetryOptions::new(
        TelemetrySettings::new(TelemetryProfile::Basic)
            .with_tracing(false)
            .exclude_metrics(""),
    )
    .with_instance_id("excluded")
    .with_metric_context(
        MetricRegistrationContext::new(Arc::new(metrics.clone()), RegistrationLimits::default())
            .unwrap(),
    )
    .resolve("graph", None)
    .unwrap();
    let _owner = graph
        .observations(scoped("query", ComponentRole::ContinuousModel), 1)
        .unwrap();
    assert!(metrics.is_empty());
}
