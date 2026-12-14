// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `yaml_pipeline` example's seed, `examples/source-query-reaction.yaml`:
//! the `DesiredInstance` DrasiLib stores for [`DEFINITION`]. It must decode
//! and run the way the example runs it, with the plugins it names linked
//! statically here. After a change to the stored format, regenerate it with
//! `cargo test -p drasi-host-sdk --test example_seed -- --ignored`.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::{management::DesiredInstance, DrasiLib};

/// The example's instance ID.
const INSTANCE: &str = "yaml-pipeline";

/// The graph the seed stores.
const DEFINITION: &str = r#"
version: 1
sources:
  numbers:
    kind: drasi.standard/counter
    config: {count: 10, start: 1, intervalMs: 500}
continuousModels:
  evens:
    kind: drasi.query/indexed
    bootstrap: none
    inputs: [numbers]
    config:
      query: "MATCH (c:Counter) WHERE c.value % 2 = 0 RETURN c.value AS value"
reactions:
  printer:
    kind: drasi.standard/log
    inputs: [evens]
    config: {format: compact, output: stdout}
"#;

const HEADER: &str = "\
# Seed configuration for a DrasiLib instance: a simple Source -> Query -> Reaction.
#
# This is a DesiredInstance, DrasiLib's complete stored definition of an
# instance. DrasiLib generated it (desired_configuration) from the graph
# definition in tests/example_seed.rs; regenerate it with
# `cargo test -p drasi-host-sdk --test example_seed -- --ignored`. A host
# commits it to an empty configuration store with
# RedbConfigurationStore::initialize_if_absent, and the builder constructs the
# graph from the store. Run it with yaml_pipeline.rs.
#
#   numbers  (counter source plugin)          emits Counter nodes 1..10
#   evens    (continuous query plugin)        keeps the even values
#   printer  (log reaction plugin)            prints each change to stdout
";

fn seed_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/source-query-reaction.yaml")
}

/// The plugins the seed names, linked statically.
fn plugins() -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_source_counter::plugin()?,
        drasi_continuous_query::plugin()?,
        drasi_reaction_log::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(definition)?)?;
    }
    Ok(plugins)
}

/// A configuration store in `directory`, with a throwaway key.
fn store(directory: &tempfile::TempDir) -> anyhow::Result<RedbConfigurationStore> {
    let mut key = [0; 32];
    key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    RedbConfigurationStore::new(directory.path().join("configuration.redb"), key)
}

/// Waits until the instance has converged on its configuration.
async fn converged(instance: &DrasiLib) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let status = instance.management_status().await?;
        if status.converged() {
            return Ok(());
        }
        if let Some(error) = status.error {
            anyhow::bail!("the pipeline did not start: {error}");
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the pipeline did not converge within 30s"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_yaml_pipeline_seed_decodes_and_runs() -> anyhow::Result<()> {
    let text = std::fs::read_to_string(seed_path())?;
    let seed: DesiredInstance = yaml_serde::from_str(&text).with_context(|| {
        "the seed is stale; regenerate it with \
         `cargo test -p drasi-host-sdk --test example_seed -- --ignored`"
    })?;
    let directory = tempfile::tempdir()?;
    let store = store(&directory)?;
    anyhow::ensure!(
        store.initialize_if_absent(INSTANCE, "seed", &seed).await?,
        "the new store already held a definition"
    );
    let instance = DrasiLib::builder()
        .with_id(INSTANCE)
        .with_plugins(&plugins()?)
        .with_configuration_store(Arc::new(store))
        .build()
        .await?;
    let run = async {
        instance.start().await?;
        converged(&instance).await?;
        let mut names: Vec<_> = instance
            .desired_configuration()?
            .desired
            .topology
            .components
            .iter()
            .map(|component| component.name.to_string())
            .collect();
        names.sort();
        anyhow::ensure!(names == ["evens", "numbers", "printer"], "{names:?}");
        Ok(())
    }
    .await;
    let stopped = instance.shutdown().await;
    run?;
    stopped?;
    Ok(())
}

#[tokio::test]
#[ignore = "writes examples/source-query-reaction.yaml; run after a stored-format change"]
async fn regenerate_the_yaml_pipeline_seed() -> anyhow::Result<()> {
    // Seed a persistent store from the definition, as a host would, so the
    // stored state is one a persistent store accepts.
    let directory = tempfile::tempdir()?;
    let instance = DrasiLib::builder()
        .with_id(INSTANCE)
        .with_plugins(&plugins()?)
        .with_configuration_store(Arc::new(store(&directory)?))
        .with_predictable_component_ids(true)
        .with_definition_yaml(DEFINITION)
        .build()
        .await?;
    let desired = instance
        .desired_configuration()
        .map(|stored| stored.desired);
    instance.shutdown().await?;
    let text = format!("{HEADER}{}", yaml_serde::to_string(&desired?)?);
    std::fs::write(seed_path(), text)?;
    Ok(())
}
