// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A changed state store on a running instance, planned from the store's
//! fingerprints: a `runtime` setting (RocksDB's `memoryBudgetBytes`) builds
//! the store again and rebuilds the query that keeps its state there, with
//! that state kept; a `state` setting (`path`) means the stored data no
//! longer applies, which changes the query's recovery domain and is refused
//! without the `retire` directive.

use std::{collections::BTreeSet, sync::Arc, time::Duration};

use anyhow::Context;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::management::ApplyOptions;
use drasi_lib::test_support::reconciliation::harness::converged;
use drasi_lib::test_support::results::{query_results_by_name, QueryResults};
use drasi_lib::DrasiLib;
use drasi_test_components::{control, script};

const ROWS: &str = "5b0f6a3e-8c1d-4e2f-9a7b-6c5d4e3f2a1b";
const CURRENT: &str = "6c1a7b4f-9d2e-4f3a-8b8c-7d6e5f4a3b2c";
const TIMEOUT: Duration = Duration::from_secs(30);

fn graph(store: &str) -> String {
    format!(
        r#"
version: 1
instance: {{id: state-store-updates, allowExternalComponentIds: true}}
stateStores:
  main: {{kind: drasi.state-store/rocksdb, config: {store}}}
defaults:
  stateStore: {{continuousModels: main}}
sources:
  rows:
    id: {ROWS}
    kind: drasi.source/test-sequence
    admission: {{stateStore: main, capacity: 1000}}
    config: {{seed: {seed}, keys: {keys}, groups: {groups}, label: Row}}
continuousModels:
  current:
    id: {CURRENT}
    kind: drasi.continuous-model/query
    inputs: [rows]
    config: {{query: "MATCH (n:Row) RETURN n.key AS key, n.value AS value"}}
"#,
        seed = SETTINGS.seed,
        keys = SETTINGS.keys,
        groups = SETTINGS.groups,
    )
}

async fn instance(directory: &std::path::Path) -> anyhow::Result<DrasiLib> {
    let mut plugins = PluginRegistry::new();
    for definition in [
        drasi_test_components::plugin(),
        drasi_state_store_rocksdb::provider::plugin(),
        drasi_continuous_model_query::plugin(),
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
        .with_definition(GraphDefinition::from_yaml(&graph("{path: main}"))?)
        .build()
        .await?)
}

const SETTINGS: script::ScriptSettings = script::ScriptSettings {
    seed: 11,
    keys: 4,
    groups: 2,
};

/// The query's rows after the source's first `steps` steps.
fn expected(steps: u64) -> BTreeSet<(String, i64)> {
    let mut rows = script::Rows::new();
    for position in 1..=steps {
        let step = script::step(&SETTINGS, position, &rows);
        script::apply(&mut rows, &step);
    }
    rows.iter()
        .map(|(key, row)| (script::element_id(*key), row.value))
        .collect()
}

/// The query's results once its rows are those of the source's first
/// `steps` steps.
async fn results_at(core: &DrasiLib, steps: u64) -> anyhow::Result<QueryResults> {
    let expected = expected(steps);
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let results = query_results_by_name(core, "current", TIMEOUT).await?;
            let rows: BTreeSet<(String, i64)> = results
                .rows
                .values()
                .filter_map(|row| Some((row["key"].as_str()?.to_owned(), row["value"].as_i64()?)))
                .collect();
            if rows == expected {
                return Ok::<_, anyhow::Error>(results);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("the query's rows reach step {steps}"))?
}

/// Waits until the reconciliation has nothing left to do.
async fn settled(core: &DrasiLib) -> anyhow::Result<()> {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let status = core.reconcile_desired_state().await?;
            if status.converged() && converged(core, None).await.is_ok() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("the instance settles")?
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_change_of_a_store_keeps_its_users_state_and_a_state_change_needs_retire(
) -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let core = instance(directory.path()).await?;
    core.start().await?;
    let source = control::source(ROWS)?;
    source
        .emit(3, TIMEOUT)
        .await
        .context("the query reads the source")?;
    let before = results_at(&core, 3).await?;
    let query = drasi_lib::graph::ComponentId::try_new(CURRENT)?;
    let built = core.component_by_id(&query)?.observed()?.generation;

    // A runtime setting: the store and the query are built again over the
    // same data.
    core.apply_definition(
        &GraphDefinition::from_yaml(&graph("{path: main, memoryBudgetBytes: 16777216}"))?,
        ApplyOptions::default(),
    )
    .await
    .context("a runtime change of the store is accepted")?;
    settled(&core).await?;
    assert_ne!(
        core.component_by_id(&query)?.observed()?.generation,
        built,
        "the query was built again over the rebuilt store"
    );
    let after = results_at(&core, 3)
        .await
        .context("the rebuilt query kept its rows")?;
    assert_eq!(
        after.output_generation, before.output_generation,
        "the query kept its state: its output was not reset"
    );
    source
        .emit(3, TIMEOUT)
        .await
        .context("the rebuilt query reads on")?;
    let later = results_at(&core, 6)
        .await
        .context("the rebuilt query reads on")?;
    assert!(
        later.as_of_sequence > after.as_of_sequence,
        "the query continues its output"
    );
    assert_eq!(later.output_generation, before.output_generation);

    // A state setting: the data in the store no longer applies.
    let error = core
        .apply_definition(
            &GraphDefinition::from_yaml(&graph("{path: elsewhere, memoryBudgetBytes: 16777216}"))?,
            ApplyOptions::default(),
        )
        .await
        .expect_err("a state change of a store in use needs `retire`");
    assert!(
        format!("{error:#}").contains("recovery"),
        "the refusal names the recovery domain: {error:#}"
    );
    core.shutdown().await?;
    Ok(())
}
