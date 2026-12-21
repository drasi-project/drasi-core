// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A subscriber of the Continuous Arithmetic resumes at the position it
//! handled when it restarts: each change of the source reaches it once,
//! transformed, and it resumes on the progress boundary the model declares.
//! The model's outputs carry its own producer identity and numbering, so the
//! boundary is the model's (`Origin`): a subscriber keys on the model and
//! resumes from the model's position. Were the model to leave its boundary
//! to its input (`Relay`), subscribers would key on the model and be told to
//! resume from the source's position.

use std::{path::Path, sync::Arc, time::Duration};

use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{
    management::{linked_middleware_registry, HostManagementResources},
    plugins::PluginLibrary,
    PluginRegistry,
};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::{ComponentName, OutputProgress, PortId};
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::test_support::reconciliation::harness;
use drasi_lib::DrasiLib;
use drasi_plugin_sdk::contracts::configuration_change::Directive;
use drasi_test_components::control::{self, Operation, Received};
use drasi_test_components::script::{self, Rows, ScriptSettings, Step};

const WAIT: Duration = Duration::from_secs(10);
const SCRIPT: ScriptSettings = ScriptSettings {
    seed: 7,
    keys: 4,
    groups: 2,
};

const GRAPH: &str = r#"
version: 1
instance: {id: arithmetic-recovery}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: main}}
defaults:
  stateStore: main
sources:
  rows:
    kind: drasi.source/test-sequence
    admission: {stateStore: main, capacity: 1000}
    config: {seed: 7, keys: 4, groups: 2, label: Row}
continuousModels:
  calculated:
    kind: drasi.continuous-model/arithmetic
    inputs: [rows]
    config: {add: 1, multiply: 2}
reactions:
  tracked:
    kind: drasi.reaction/test-recorder
    inputs: [{from: calculated, pipe: {kind: qos, stateStore: main, capacity: 64}}]
    config: {}
"#;

/// A change as the subscriber sees it: the element, the operation and the
/// calculated value after it.
type Change = (String, Operation, Option<i64>);

async fn instance(directory: &Path) -> anyhow::Result<DrasiLib> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_test_components::plugin(),
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_continuous_model_arithmetic::plugin(),
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    let resources = HostManagementResources::new(&plugins, linked_middleware_registry())?
        .with_storage_root(directory.join("storage"));
    let core = DrasiLib::builder()
        .with_id("arithmetic-recovery")
        .with_component_factories(plugins.factory_registry()?)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(Arc::new(RedbConfigurationStore::new(
            directory.join("configuration.redb"),
            [7; 32],
        )?))
        .with_definition(definition()?)
        .build()
        .await?;
    tokio::time::timeout(Duration::from_secs(60), core.start()).await??;
    harness::settle(&core).await?;
    Ok(core)
}

fn definition() -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(GRAPH)?)
}

fn id(core: &DrasiLib, name: &str) -> anyhow::Result<String> {
    Ok(core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?
        .id()
        .to_string())
}

/// The output stream whose position a subscriber of `calculated` resumes
/// from: the model's own when it originates its progress, its input's when
/// it relays it.
fn boundary(core: &DrasiLib) -> anyhow::Result<String> {
    let configuration = core.configuration()?;
    let node = |name: &str| {
        configuration
            .desired
            .topology
            .components
            .iter()
            .find(|node| node.name.as_str() == name)
            .ok_or_else(|| anyhow::anyhow!("no component {name}"))
    };
    let calculated = node("calculated")?;
    let producer = match calculated.descriptor.output_progress() {
        Some(OutputProgress::Origin) => calculated,
        Some(OutputProgress::Relay) | None => node("rows")?,
    };
    Ok(producer.streams[&PortId::output()].to_string())
}

/// Checks that the restarted subscriber's object `object` resumed on the
/// declared boundary: its first change is on that stream and, while its
/// producer kept its numbering (`continued`), numbered after the last change
/// an earlier object handled.
fn resumed(
    core: &DrasiLib,
    received: &[Received],
    object: u64,
    continued: bool,
) -> anyhow::Result<()> {
    let boundary = boundary(core)?;
    let first = received
        .iter()
        .find(|change| change.object == object)
        .ok_or_else(|| anyhow::anyhow!("object {object} received nothing"))?;
    anyhow::ensure!(
        first.stream == boundary,
        "the subscriber resumed on {} but its producer declares the boundary {boundary}",
        first.stream
    );
    if let Some(last) = received
        .iter()
        .rfind(|change| continued && change.object < object && change.stream == boundary)
    {
        anyhow::ensure!(
            first.sequence > last.sequence,
            "the subscriber resumed at {} after handling {}",
            first.sequence,
            last.sequence
        );
    }
    Ok(())
}

/// The source's first `steps` changes, calculated as the model configures.
fn expected(steps: u64) -> Vec<Change> {
    let mut rows = Rows::new();
    let mut changes = Vec::new();
    for position in 1..=steps {
        let step = script::step(&SCRIPT, position, &rows);
        script::apply(&mut rows, &step);
        let element = script::element_id(step.key());
        changes.push(match step {
            Step::Insert { row, .. } => (element, Operation::Insert, Some((row.value + 1) * 2)),
            Step::Update { row, .. } => (element, Operation::Update, Some((row.value + 1) * 2)),
            Step::Delete { .. } => (element, Operation::Delete, None),
        });
    }
    changes
}

/// Asks the source for `steps` more steps and checks that the subscriber
/// has received each of the source's first `total` changes once, in order.
async fn emit_and_check(core: &DrasiLib, steps: u64, total: u64) -> anyhow::Result<Vec<Received>> {
    control::source(&id(core, "rows")?)?
        .emit(steps, WAIT)
        .await?;
    let recording = control::recording(&id(core, "tracked")?)?;
    recording.wait_for(usize::try_from(total)?, WAIT).await?;
    // A change sent again would arrive within this.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let received = recording.received()?;
    let changes: Vec<Change> = received
        .iter()
        .map(|change| {
            (
                change.element.clone(),
                change.operation,
                change
                    .after
                    .as_ref()
                    .and_then(|after| after.get("value"))
                    .and_then(serde_json::Value::as_i64),
            )
        })
        .collect();
    anyhow::ensure!(
        changes == expected(total),
        "the subscriber received\n{changes:?}\nfor the source's changes\n{:?}\n{received:#?}",
        expected(total)
    );
    Ok(received)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recreated_subscriber_resumes_where_it_was() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = instance(directory.path()).await?;
    emit_and_check(&core, 6, 6).await?;
    core.apply(definition()?)
        .options(ApplyOptions {
            mode: ApplyMode::Merge,
            directives: vec![Directive::Replace(vec!["tracked".into()])],
            ..ApplyOptions::default()
        })
        .await?;
    harness::settle(&core).await?;
    let received = emit_and_check(&core, 6, 12).await?;
    resumed(&core, &received, 2, true)?;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_resumes_where_it_was_after_its_instance_restarts() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = instance(directory.path()).await?;
    emit_and_check(&core, 6, 6).await?;
    core.shutdown().await.result?;
    let core = instance(directory.path()).await?;
    let received = emit_and_check(&core, 6, 12).await?;
    // The restarted model begins a new numbering.
    resumed(&core, &received, 2, false)?;
    core.shutdown().await.result?;
    Ok(())
}
