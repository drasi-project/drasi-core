// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Orphan pruning end to end: an instance on a memory configuration store
//! restarts with a configuration that no longer has a durable query and its
//! reaction; at start it prunes their data from the RocksDB store in the
//! background and keeps everything of the components it still has.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_core::graph::{StateStore, StoreInventory};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::ComponentId;
use drasi_lib::management::{OrphanLocation, OrphanOutcome, PruningPhase, PruningStatus};
use drasi_lib::DrasiLib;
use drasi_test_components::control;

const ROWS: &str = "0d0c4a8e-2b9e-4d43-9f6b-1c2a3b4c5d6e";
const CURRENT: &str = "1e1d5b9f-3caf-4e54-8a7c-2d3b4c5d6e7f";
const PRINTED: &str = "2f2e6ca0-4db0-4f65-9b8d-3e4c5d6e7f80";

fn graph(with_query: bool) -> String {
    let mut graph = format!(
        r#"
version: 1
instance: {{id: pruning-e2e, allowExternalComponentIds: true}}
stateStores:
  main: {{kind: drasi.state-store/rocksdb, config: {{path: main}}}}
defaults:
  stateStore: {{continuousModels: main}}
sources:
  rows:
    id: {ROWS}
    kind: drasi.source/test-sequence
    admission: {{stateStore: main, capacity: 1000}}
    config: {{seed: 7, keys: 4, groups: 2, label: Row}}
"#
    );
    if with_query {
        graph.push_str(&format!(
            r#"
continuousModels:
  current:
    id: {CURRENT}
    kind: drasi.continuous-model/query
    inputs: [rows]
    config: {{query: "MATCH (n:Row) RETURN n.key AS key, n.value AS value"}}
reactions:
  printed:
    id: {PRINTED}
    kind: drasi.reaction/log
    inputs: [current]
    config: {{output: log, format: compact, includeHeader: true}}
"#
        ));
    }
    graph
}

fn builder(
    directory: &std::path::Path,
    with_query: bool,
) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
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
        .with_definition(GraphDefinition::from_yaml(&graph(with_query))?))
}

async fn pruned(core: &DrasiLib) -> anyhow::Result<PruningStatus> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status = core.status().await?.orphan_cleanup;
            if status.run == 1 && status.is_done() {
                return Ok::<_, anyhow::Error>(status);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("pruning finishes")?
}

/// The owners of every database of every RocksDB root under the storage
/// root.
async fn stored_owners(directory: &std::path::Path) -> anyhow::Result<BTreeSet<ComponentId>> {
    let mut owners = BTreeSet::new();
    let mut pending = vec![directory.join("storage")];
    while let Some(path) = pending.pop() {
        if path.join(".drasi-rocksdb-identity-format").is_file() {
            let provider = drasi_state_store_rocksdb::testing::provider(&path);
            if let StoreInventory::Listed { owners: listed, .. } = provider.inventory().await? {
                owners.extend(listed.into_iter().map(|entry| entry.owner));
            }
            continue;
        }
        for entry in std::fs::read_dir(&path)? {
            let entry = entry?.path();
            if entry.is_dir() {
                pending.push(entry);
            }
        }
    }
    Ok(owners)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_without_a_query_prunes_its_data_and_keeps_the_source() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = builder(directory.path(), true)?.build().await?;
    core.start().await?;
    let first = pruned(&core).await?;
    assert!(first.orphans.is_empty(), "{:?}", first.orphans);
    control::source(ROWS)?
        .emit(2, Duration::from_secs(10))
        .await
        .context("the query reads the source")?;
    core.shutdown().await.result?;
    let query = ComponentId::try_new(CURRENT)?;
    assert!(
        stored_owners(directory.path()).await?.contains(&query),
        "the durable query keeps its indexes in the store"
    );

    let core = builder(directory.path(), false)?.build().await?;
    core.start().await?;
    let status = pruned(&core).await?;
    assert_eq!(status.phase, PruningPhase::Finished);
    let owners: BTreeSet<ComponentId> = status
        .orphans
        .iter()
        .map(|orphan| {
            assert_eq!(orphan.outcome, OrphanOutcome::Pruned, "{orphan:?}");
            assert!(matches!(orphan.location, OrphanLocation::Store { .. }));
            orphan.owner.clone().context("a store names its owners")
        })
        .collect::<anyhow::Result<_>>()?;
    assert!(owners.contains(&query), "{owners:?}");
    assert!(!owners.contains(&ComponentId::try_new(ROWS)?));
    let left = stored_owners(directory.path()).await?;
    assert!(!left.contains(&query));
    assert!(
        !left.is_empty(),
        "the kept source's admission journal and the owner record stay"
    );
    core.shutdown().await.result?;
    Ok(())
}

/// The graph without authored IDs, the query reading `query`.
fn predictable_graph(query: &str) -> String {
    format!(
        r#"
version: 1
instance: {{id: pruning-predictable}}
stateStores:
  main: {{kind: drasi.state-store/rocksdb, config: {{path: main}}}}
defaults:
  stateStore: {{continuousModels: main}}
sources:
  rows:
    kind: drasi.source/test-sequence
    admission: {{stateStore: main, capacity: 1000}}
    config: {{seed: 7, keys: 4, groups: 2, label: Row}}
continuousModels:
  current:
    kind: drasi.continuous-model/query
    inputs: [rows]
    config: {{query: "{query}"}}
"#
    )
}

fn predictable_builder(
    directory: &std::path::Path,
    query: &str,
) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    Ok(builder(directory, false)?
        .with_definition(GraphDefinition::from_yaml(&predictable_graph(query))?)
        .with_predictable_component_ids(true))
}

fn id_of(core: &DrasiLib, name: &str) -> anyhow::Result<ComponentId> {
    Ok(core
        .graph_control()?
        .component_handle_by_name(&drasi_lib::ComponentName::try_new(name)?)?
        .id()
        .clone())
}

/// With predictable IDs, an instance on a memory configuration store keeps
/// persistent data without authored IDs (7.2): a restart with the same
/// definition gives every component the ID it had, so its data is its own
/// again and nothing is pruned; a restart after a state change gives the
/// changed query a new ID, and pruning removes the old one's data.
#[tokio::test(flavor = "multi_thread")]
async fn predictable_ids_keep_data_across_restarts_on_a_memory_configuration_store(
) -> anyhow::Result<()> {
    const QUERY: &str = "MATCH (n:Row) RETURN n.key AS key, n.value AS value";
    let directory = tempfile::tempdir()?;
    let core = predictable_builder(directory.path(), QUERY)?
        .build()
        .await?;
    core.start().await?;
    pruned(&core).await?;
    let (rows, query) = (id_of(&core, "rows")?, id_of(&core, "current")?);
    control::source(rows.as_str())?
        .emit(2, Duration::from_secs(10))
        .await
        .context("the query reads the source")?;
    core.shutdown().await.result?;
    assert!(stored_owners(directory.path()).await?.contains(&query));

    let core = predictable_builder(directory.path(), QUERY)?
        .build()
        .await?;
    core.start().await?;
    let status = pruned(&core).await?;
    assert_eq!(id_of(&core, "current")?, query);
    assert_eq!(id_of(&core, "rows")?, rows);
    assert!(status.orphans.is_empty(), "{:?}", status.orphans);
    assert!(stored_owners(directory.path()).await?.contains(&query));
    core.shutdown().await.result?;

    let changed = "MATCH (n:Row) RETURN n.key AS key";
    let core = predictable_builder(directory.path(), changed)?
        .build()
        .await?;
    core.start().await?;
    let status = pruned(&core).await?;
    let renewed = id_of(&core, "current")?;
    assert_ne!(renewed, query, "a state change gives a new ID");
    assert_eq!(id_of(&core, "rows")?, rows);
    assert!(
        status
            .orphans
            .iter()
            .any(|orphan| orphan.owner.as_ref() == Some(&query)
                && orphan.outcome == OrphanOutcome::Pruned),
        "{:?}",
        status.orphans
    );
    assert!(!stored_owners(directory.path()).await?.contains(&query));
    core.shutdown().await.result?;
    Ok(())
}

/// Without predictable IDs, the same definition on a memory configuration
/// store is refused: its persistent data needs stable IDs (M1.i).
#[tokio::test(flavor = "multi_thread")]
async fn persistent_data_without_stable_ids_is_refused() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let error = match builder(directory.path(), false)?
        .with_definition(GraphDefinition::from_yaml(&predictable_graph(
            "MATCH (n:Row) RETURN n.key AS key",
        ))?)
        .build()
        .await
    {
        Ok(core) => {
            core.shutdown().await.result?;
            anyhow::bail!("the definition was accepted")
        }
        Err(error) => error,
    };
    assert!(format!("{error:#}").contains("[M1.i]"), "{error:#}");
    Ok(())
}
