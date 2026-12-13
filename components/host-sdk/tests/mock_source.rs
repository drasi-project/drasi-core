// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs the mock source and its bootstrap provider through the built dynamic
//! library: the conformance scenarios that need no probe, generation and the
//! lifecycle through the exported C ABI, the published data schema and the
//! bootstrap batch (the dynamic bootstrap path of issue #602). The linked
//! scenarios, including injection, run in the plugin crate.

#![cfg(feature = "test-support")]

use anyhow::{Context, Result};
use drasi_contracts::component::lifecycle::{DisposeReason, StateIntent, StopMode};
use drasi_contracts::FailureKind;
use drasi_core::models::{Element, ElementValue, SourceChange};
use drasi_host_sdk::plugins::{self, conformance::LoadedTarget, PluginLibrary};
use drasi_lib::graph::*;
use drasi_plugin_sdk::testing::{contexts::scope, SourceConformance};
use drasi_plugin_sdk::{wire::Scope, BootstrapSession, ServedSource};
use futures::TryStreamExt;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A Start context for `scope`, carrying the incarnation the graph assigns
/// the source's output.
fn start(scope: OperationScope) -> StartContext {
    StartContext::new(scope).with_output_incarnations(
        drasi_lib::test_support::lifecycle_contexts::incarnations([PortId::output()]),
    )
}
use std::time::Duration;

const PACKAGE: &str = "drasi-source-mock";
const STANDARD_MOCK: &str = "drasi.standard/mock";
const STANDARD_MOCK_BOOTSTRAP: &str = "drasi.standard/mock-bootstrap";
const SOURCE_ID: &str = "00000000-0000-4000-8000-0000000000d1";
const QUERY_ID: &str = "00000000-0000-4000-8000-0000000000d2";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace")
        .to_owned()
}

/// The staged dynamic library; see `make build-test-plugins`.
fn plugin() -> Result<Arc<PluginLibrary>> {
    let target = match std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(path) => workspace().join(path),
        None => workspace().join("target"),
    };
    let path = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target.join("debug/plugins"))
        .join(format!(
            "{}{}{}",
            std::env::consts::DLL_PREFIX,
            PACKAGE.replace('-', "_"),
            std::env::consts::DLL_SUFFIX
        ));
    anyhow::ensure!(
        path.is_file(),
        "missing plugin at {}; run make build-test-plugins (or set DRASI_PLUGIN_DIR)",
        path.display()
    );
    plugins::load(&path).with_context(|| format!("load {}", path.display()))
}

fn id(value: &str) -> Result<ComponentId> {
    Ok(ComponentId::try_new(value)?)
}

fn single_change(output: &OutputEnvelope) -> Result<SourceChange> {
    let mut changes = GraphChangeCodec::decode_changes(&output.envelope)?;
    anyhow::ensure!(changes.len() == 1, "one change per envelope");
    Ok(changes.remove(0))
}

fn element(change: &SourceChange) -> Result<&Element> {
    match change {
        SourceChange::Insert { element } | SourceChange::Update { element, .. } => Ok(element),
        other => anyhow::bail!("unexpected change {other:?}"),
    }
}

async fn next(source: &mut plugins::PluginComponentProxy) -> Result<OutputEnvelope> {
    tokio::time::timeout(Duration::from_secs(10), EnvelopeSource::next(source))
        .await
        .context("next timed out")??
        .context("the mock source is unbounded")
}

#[tokio::test]
async fn loaded_library_exports_the_source_and_its_bootstrap_factory() -> Result<()> {
    let plugin = plugin()?;
    let factories: Vec<String> = plugin
        .factories()
        .iter()
        .map(|factory| factory.metadata().implementation.name.to_string())
        .collect();
    assert_eq!(factories, [STANDARD_MOCK]);
    let bootstrap_factories: Vec<String> = plugin
        .bootstrap_factories()
        .iter()
        .map(|factory| factory.metadata().implementation.name.to_string())
        .collect();
    assert_eq!(bootstrap_factories, [STANDARD_MOCK_BOOTSTRAP]);

    let suite =
        SourceConformance::with_target(LoadedTarget::select(plugin, STANDARD_MOCK)?, SOURCE_ID)?;
    let configuration = json!({"stream": "mock", "intervalMs": 60_000});
    suite.dispose_matrix(configuration.clone()).await?;
    suite.erase(configuration.clone()).await?;
    suite.configuration_round_trip(&[
        configuration.clone(),
        json!({"stream": "mock", "dataType": {"type": "sensorReading", "sensorCount": 3, "mesh": true}}),
    ])?;
    suite.change_matrix(
        &configuration,
        &[
            (
                json!({"stream": "mock", "intervalMs": 5}),
                Some(FingerprintChange::None),
            ),
            (
                json!({"stream": "mock", "intervalMs": 60_000, "dataType": {"type": "counter"}}),
                Some(drasi_plugin_sdk::contracts::FingerprintChange::State),
            ),
        ],
    )?;
    Ok(())
}

#[tokio::test]
async fn loaded_sensor_mesh_generates_through_the_lifecycle() -> Result<()> {
    let plugin = plugin()?;
    let factory = plugin.factories()[0].clone();
    let mut source = factory.create_component(
        id(SOURCE_ID)?,
        json!({
            "stream": "sensors",
            "dataType": {"type": "sensorReading", "sensorCount": 5, "mesh": true},
            "intervalMs": 1
        }),
    )?;
    source
        .initialize(&InitializeContext::new(scope("init")))
        .await?;
    source.start(&start(scope("start"))).await?;
    // Schema reads are served by an active source.
    let schema = Component::source_schema_reader(&source)
        .context("schema reader")?
        .describe_schema()
        .await?
        .context("schema")?;
    assert_eq!(schema.nodes[0].label, "SensorReading");
    assert_eq!(schema.relations[0].label, "CONNECTED_TO");
    let mut changes = Vec::new();
    for sequence in 1..=13 {
        let output = next(&mut source).await?;
        assert_eq!(output.envelope.system().sequence(), sequence);
        assert_eq!(output.envelope.system().stream().as_str(), "sensors");
        changes.push(single_change(&output)?);
    }
    for (index, change) in changes[..5].iter().enumerate() {
        assert!(matches!(change, SourceChange::Insert { .. }));
        let element = element(change)?;
        assert_eq!(
            element.reference().element_id.as_ref(),
            format!("sensor_{index}")
        );
        assert_eq!(element.reference().namespace.as_ref(), SOURCE_ID);
        assert!(matches!(
            element.properties().get("temperature"),
            Some(ElementValue::Float(_))
        ));
    }
    for change in &changes[5..11] {
        assert!(matches!(
            element(change)?,
            Element::Relation { metadata, .. } if metadata.labels[0].as_ref() == "CONNECTED_TO"
        ));
    }
    assert!(matches!(changes[11], SourceChange::Update { .. }));

    source.pause(&PauseContext::new(scope("pause"))).await?;
    source.resume(&ResumeContext::new(scope("resume"))).await?;
    next(&mut source).await?;
    source
        .stop(&StopContext::new(scope("stop"), StopMode::Drain))
        .await?;
    source.start(&start(scope("restart"))).await?;
    // Tick 7 rewired a chord; its remaining changes survive the restart,
    // and the restarted object keeps the sensors it inserted.
    assert!(matches!(
        single_change(&next(&mut source).await?)?,
        SourceChange::Delete { .. }
    ));
    assert!(matches!(
        single_change(&next(&mut source).await?)?,
        SourceChange::Insert {
            element: Element::Relation { .. }
        }
    ));
    assert!(matches!(
        single_change(&next(&mut source).await?)?,
        SourceChange::Update {
            element: Element::Node { .. },
            ..
        }
    ));
    source
        .stop(&StopContext::new(scope("stop"), StopMode::Abort))
        .await?;
    source
        .dispose(&DisposeContext::new(
            scope("dispose"),
            DisposeReason::Removal,
            StateIntent::Erase,
            1,
        )?)
        .await?;
    Ok(())
}

#[tokio::test]
async fn loaded_source_refuses_invalid_configuration_and_cancelled_start() -> Result<()> {
    let plugin = plugin()?;
    let factory = plugin.factories()[0].clone();
    for invalid in [
        json!({"stream": "mock", "intervalMs": 0}),
        json!({"stream": "mock", "dataType": {"type": "sensorReading", "sensorCount": 0}}),
        json!({"stream": "mock", "dataType": {"type": "counter", "unknown": 1}}),
    ] {
        assert!(
            factory
                .create_component(id(SOURCE_ID)?, invalid.clone())
                .is_err(),
            "{invalid} was accepted"
        );
    }
    let mut source = factory.create_component(
        id(SOURCE_ID)?,
        json!({"stream": "mock", "dataType": {"type": "counter"}, "intervalMs": 1}),
    )?;
    source
        .initialize(&InitializeContext::new(scope("init")))
        .await?;
    let cancelled = scope("start");
    cancelled.cancellation().cancel();
    let error = LifecycleError::from(
        source
            .start(&start(cancelled))
            .await
            .expect_err("a cancelled start fails"),
    );
    assert_eq!(error.kind(), FailureKind::Cancelled);
    source
        .stop(&StopContext::new(scope("stop"), StopMode::Abort))
        .await?;
    source.start(&start(scope("start"))).await?;
    let first = single_change(&next(&mut source).await?)?;
    assert_eq!(
        element(&first)?.reference().element_id.as_ref(),
        "counter_1"
    );
    source
        .stop(&StopContext::new(scope("stop"), StopMode::Drain))
        .await?;
    source
        .dispose(&DisposeContext::new(
            scope("dispose"),
            DisposeReason::Shutdown,
            StateIntent::Preserve,
            1,
        )?)
        .await?;
    Ok(())
}

async fn bootstrap(
    plugin: &PluginLibrary,
    labels: Option<BootstrapLabels>,
) -> Result<Vec<SourceChange>> {
    let factory = plugin
        .bootstrap_factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == STANDARD_MOCK_BOOTSTRAP)
        .context("mock bootstrap factory")?;
    let served = ServedSource {
        source: id(SOURCE_ID)?,
        stream: StreamId::try_new("mock/out")?,
    };
    let provider = factory.create_provider(
        id(QUERY_ID)?,
        json!({}),
        Some(Scope {
            instance_id: "mock".into(),
            graph_id: "mock".into(),
            generation: 1,
        }),
        None,
        BootstrapSession::new(Some(served), labels),
    )?;
    provider.prepare().await?;
    let envelopes: Vec<_> = provider.snapshot().await?.changes.try_collect().await?;
    assert!(provider.complete_snapshot().await?.is_empty());
    provider.stop().await?;
    let mut changes = Vec::new();
    for (envelope, sequence) in envelopes.iter().zip(1u64..) {
        assert_eq!(envelope.system().sequence(), sequence);
        assert_eq!(envelope.system().stream().as_str(), "mock/out");
        changes.extend(GraphChangeCodec::decode_changes(envelope)?);
    }
    Ok(changes)
}

#[tokio::test]
async fn loaded_bootstrap_emits_ten_nodes_in_the_served_namespace() -> Result<()> {
    let plugin = plugin()?;
    let factory = plugin
        .bootstrap_factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == STANDARD_MOCK_BOOTSTRAP)
        .context("mock bootstrap factory")?;
    factory.describe(&json!({}))?;
    assert!(factory.describe(&json!({"count": 3})).is_err());

    let changes = bootstrap(&plugin, None).await?;
    assert_eq!(changes.len(), 10);
    for (change, sequence) in changes.iter().zip(1i64..) {
        assert!(matches!(change, SourceChange::Insert { .. }));
        let element = element(change)?;
        assert_eq!(element.reference().namespace.as_ref(), SOURCE_ID);
        assert_eq!(
            element.reference().element_id.as_ref(),
            format!("bootstrap_{sequence}")
        );
        assert_eq!(element.metadata().labels[0].as_ref(), "Bootstrap");
        assert_eq!(
            element.properties().get("value"),
            Some(&ElementValue::Integer(sequence))
        );
        assert_eq!(
            element.properties().get("name"),
            Some(&ElementValue::String(
                format!("bootstrap_{sequence}").into()
            ))
        );
    }
    let mut other = BootstrapLabels::default();
    other.nodes.insert("Other".into());
    assert!(bootstrap(&plugin, Some(other)).await?.is_empty());
    Ok(())
}
