// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the metrics say of a component: whether it runs, its name, and the calls that failed.

use std::sync::Arc;

use drasi_contracts::contract::Error;
use drasi_lib::{
    management::Request,
    observability::{
        MetricRegistrationContext, TelemetryOptions, TelemetryProfile, TelemetrySettings,
    },
    ComponentId, DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts};

use crate::support::{
    declared_id,
    metrics::RecordingMetrics,
    scripted_instance::{builder, entered, in_time, settle, starts_without, yaml, DEFINITION},
};

const TWO: &str = "
version: 1
sources:
  source: { kind: test.source/scripted }
reactions:
  one: { kind: test.reaction/scripted, bootstrap: none, inputs: [source] }
";

/// Every metric of the basic profile goes to `metrics`.
pub(super) fn settings(metrics: &RecordingMetrics) -> anyhow::Result<TelemetryOptions> {
    let settings = TelemetrySettings::new(TelemetryProfile::Basic).with_tracing(false);
    let context = MetricRegistrationContext::new(Arc::new(metrics.clone()), Default::default())?;
    Ok(TelemetryOptions::new(settings).with_metric_context(context))
}

/// The two components, built and not started, with their IDs.
async fn named_pipeline(
    scripts: &Scripts,
    metrics: &RecordingMetrics,
) -> anyhow::Result<(DrasiLib, ComponentId, ComponentId)> {
    let core = builder(scripts, TWO).with_telemetry(settings(metrics)?);
    let core = core.build().await?;
    settle(&core).await?;
    let source = declared_id(&core, "source")?;
    let one = declared_id(&core, "one")?;
    Ok((core, source, one))
}

pub(super) fn up(metrics: &RecordingMetrics, component: &ComponentId) -> Vec<f64> {
    let labels = [("component_id", component.as_str())];
    let values = metrics.matching("drasi.component.up", &labels);
    values.into_iter().map(|values| values.gauge).collect()
}

#[tokio::test]
async fn readiness_updates_synchronously_and_idle_service_stays_up() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let scripts = Scripts::new();
    let script = scripts.script("source");
    let (core, source, _) = named_pipeline(&scripts, &metrics).await?;
    let gate = script.hold(Hook::Start);
    let (started, waited) = tokio::join!(core.start(), async {
        entered(&gate).await?;
        assert_eq!(up(&metrics, &source), [0.0]);
        gate.release();
        anyhow::Ok(())
    });
    waited?;
    started?;
    settle(&core).await?;
    assert_eq!(up(&metrics, &source), [1.0]);
    core.stop_component("source").await?;
    settle(&core).await?;
    assert_eq!(up(&metrics, &source), [0.0]);
    core.start_component("source").await?;
    settle(&core).await?;
    assert_eq!(up(&metrics, &source), [1.0]);
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(up(&metrics, &source), [0.0]);
    Ok(())
}

#[tokio::test]
async fn a_failed_start_is_counted_with_its_operation() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Start, Error::permanent("no mail server"));
    let core = builder(&scripts, DEFINITION).with_telemetry(settings(&metrics)?);
    let core = core.build().await?;
    starts_without(&core, &["email"]).await;
    let email = declared_id(&core, "email")?;
    let start = [
        ("component_id", email.as_str()),
        ("component_role", "reaction"),
        ("component_kind", "test.reaction/scripted"),
        ("operation", "start"),
        ("error_kind", "configuration"),
    ];
    assert_eq!(metrics.count("drasi.errors", &start), 1);
    assert_eq!(metrics.count("drasi.errors", &[]), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

fn component_info(metrics: &RecordingMetrics, id: &ComponentId, name: &str) -> Vec<f64> {
    let labels = [("component_id", id.as_str()), ("component_name", name)];
    let values = metrics.matching("drasi.component.info", &labels);
    values.into_iter().map(|values| values.gauge).collect()
}

/// Gives the reaction another name: an entry with its ID.
async fn rename(core: &DrasiLib, id: &ComponentId, name: &str) -> anyhow::Result<()> {
    let text = format!(
        "version: 1
reactions:
  ? {name}
  : {{ id: {id}, kind: test.reaction/scripted, bootstrap: none, inputs: [source] }}
"
    );
    core.apply(Request::merge(yaml(&text)?)).await?;
    settle(core).await
}

#[tokio::test]
async fn component_info_reports_current_names_and_zeroes_retired_ones() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, source, one) = named_pipeline(&Scripts::new(), &metrics).await?;
    assert_eq!(component_info(&metrics, &source, "source"), [1.0]);
    assert_eq!(component_info(&metrics, &one, "one"), [1.0]);
    assert!(metrics
        .labels("drasi.component.info")
        .iter()
        .all(|labels| labels.contains_key("component_kind")));

    rename(&core, &one, "renamed").await?;
    assert_eq!(component_info(&metrics, &one, "one"), [0.0]);
    assert_eq!(component_info(&metrics, &one, "renamed"), [1.0]);

    core.remove_component("renamed").await?;
    settle(&core).await?;
    assert_eq!(component_info(&metrics, &one, "renamed"), [0.0]);
    assert_eq!(component_info(&metrics, &source, "source"), [1.0]);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn component_info_rename_to_an_overlong_name_still_succeeds() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, _, one) = named_pipeline(&Scripts::new(), &metrics).await?;
    let long = "a".repeat(1_100);
    rename(&core, &one, &long).await?;
    assert_eq!(declared_id(&core, &long)?, one);
    assert_eq!(component_info(&metrics, &one, "one"), [0.0]);
    assert!(metrics
        .labels("drasi.component.info")
        .iter()
        .all(|labels| labels.get("component_name") != Some(&long)));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn component_info_is_retired_when_the_graph_is_disposed() -> anyhow::Result<()> {
    let metrics = RecordingMetrics::default();
    let (core, source, one) = named_pipeline(&Scripts::new(), &metrics).await?;
    assert_eq!(component_info(&metrics, &one, "one"), [1.0]);
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(component_info(&metrics, &source, "source"), [0.0]);
    assert_eq!(component_info(&metrics, &one, "one"), [0.0]);
    Ok(())
}

/// A program can let go of its instance without a shutdown.
#[tokio::test]
async fn component_info_is_retired_when_the_graph_is_dropped_without_dispose() -> anyhow::Result<()>
{
    let metrics = RecordingMetrics::default();
    let (core, _, one) = named_pipeline(&Scripts::new(), &metrics).await?;
    assert_eq!(component_info(&metrics, &one, "one"), [1.0]);
    drop(core);
    let retired = metrics.wait_for(|| component_info(&metrics, &one, "one") == [0.0]);
    retired.await;
    Ok(())
}
