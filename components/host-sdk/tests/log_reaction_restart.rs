// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The log reaction prints the changes a durable query delivers while it
//! catches up after its instance restarts on its stored configuration.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::ComponentName;
use drasi_lib::DrasiLib;
use drasi_test_components::control;

const GRAPH: &str = r#"
version: 1
instance: {id: log-catch-up}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: main}}
defaults:
  stateStore: {continuousModels: main}
sources:
  rows:
    kind: drasi.source/test-sequence
    admission: {stateStore: main, capacity: 1000}
    config: {seed: 7, keys: 4, groups: 2, label: Row}
continuousModels:
  current:
    kind: drasi.continuous-model/query
    inputs: [rows]
    config: {query: "MATCH (n:Row) RETURN n.key AS key, n.value AS value"}
reactions:
  printed:
    kind: drasi.reaction/log
    inputs: [current]
    config: {output: log, format: compact, includeHeader: true}
"#;

fn builder(directory: &std::path::Path) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_test_components::plugin(),
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_continuous_model_query::plugin(),
        drasi_reaction_log::plugin(),
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition?)?)?;
    }
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.join("storage"));
    Ok(DrasiLib::builder()
        .with_component_factories(plugins.factory_registry()?)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(Arc::new(RedbConfigurationStore::new(
            directory.join("configuration.redb"),
            [5; 32],
        )?))
        .with_definition(GraphDefinition::from_yaml(GRAPH)?))
}

fn id(core: &DrasiLib, name: &str) -> anyhow::Result<String> {
    Ok(core
        .component_by_name(&ComponentName::try_new(name)?)?
        .id()
        .to_string())
}

/// The output sequence a log reaction's header line names.
fn sequence(message: &str) -> Option<u64> {
    message
        .split(" sequence ")
        .nth(1)?
        .split(' ')
        .next()?
        .parse()
        .ok()
}

/// The sequences of the query's output the log reaction printed, read from
/// its captured logs.
async fn printed(core: &DrasiLib, until: usize) -> anyhow::Result<BTreeSet<u64>> {
    let (initial, mut receiver) = core
        .subscribe_reaction_logs_by_name(&ComponentName::try_new("printed")?)
        .await?;
    let mut sequences = BTreeSet::new();
    for message in &initial {
        sequences.extend(sequence(&message.message));
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while sequences.len() < until {
            match receiver.recv().await {
                Ok(message) => sequences.extend(sequence(&message.message)),
                Err(_) => break,
            }
        }
    })
    .await;
    Ok(sequences)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_log_reaction_prints_what_it_receives_while_catching_up() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path())?.build().await?;
    core.start().await?;
    let source = id(&core, "rows")?;
    control::source(&source)?
        .emit(2, Duration::from_secs(10))
        .await
        .context("the first steps")?;
    assert_eq!(printed(&core, 2).await?, BTreeSet::from([1, 2]));
    core.shutdown().await?;

    let core = builder(directory.path())?.build().await?;
    let target = control::source(&source)?.request(2);
    core.start().await?;
    control::source(&source)?
        .reached(target, Duration::from_secs(10))
        .await
        .context("the steps made while catching up")?;
    // Steps the source has before the restarted instance starts reach the
    // durable query as changes, and the log reaction prints each output.
    let printed = printed(&core, 4).await?;
    assert!(printed.is_superset(&BTreeSet::from([3, 4])), "{printed:?}");
    core.shutdown().await?;
    Ok(())
}
