// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A coordinated PostgreSQL source rebuilt with its state kept (a `replace`
//! directive, or `restart` of a source whose failure left it unusable) is
//! built with a coordinator from the same creation request, so it runs
//! again and its changes reach the query.

use super::*;
use drasi_contracts::configuration_change::Directive;
use drasi_host_sdk::{management::HostManagementResources, PluginRegistry};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::{ComponentLifecycle, ComponentName, ObservedComponent};
use drasi_lib::management::{ApplyMode, ApplyOptions};
use drasi_lib::DrasiLib;
use drasi_test_components::control;
use serde_json::json;

const WAIT: Duration = Duration::from_secs(60);

fn observed(core: &DrasiLib, name: &str) -> Result<ObservedComponent> {
    Ok(core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?
        .observed()?)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_coordinated_source_rebuilt_with_its_state_runs_again() -> Result<()> {
    let database = Database::new().await?;
    std::env::set_var("DRASI_TEST_POSTGRES_PASSWORD", POSTGRES_PASSWORD);
    let config = database.config.clone();
    database
        .client()
        .batch_execute("INSERT INTO person VALUES (1, 'Ada')")
        .await?;
    let directory = tempfile::tempdir()?;
    let definition = json!({
        "version": 1,
        "instance": {"allowExternalComponentIds": true},
        "stateStores": {"main": {"kind": "drasi.state-store/rocksdb", "config": {"path": "main"}}},
        "defaults": {"stateStore": "main"},
        "sources": {"people": {
            "id": "00000000-0000-4000-8000-0000000000e2",
            "kind": drasi_source_postgres::POSTGRES_CHANGES_KIND,
            "bootstrap": {"provider": "people-snapshot"},
            "config": {
                "host": config.host,
                "port": config.port,
                "database": config.database,
                "user": config.user,
                "password": "${env:DRASI_TEST_POSTGRES_PASSWORD}",
                "publication": config.publication,
                "tables": ["person"],
                "sslMode": "prefer",
                "persistent": true,
                "coordinatedSnapshot": true,
            },
        }},
        "bootstrapProviders": {"people-snapshot": {
            "kind": drasi_bootstrap_provider_postgres::POSTGRES_COORDINATED_CHANGES_KIND,
        }},
        "continuousModels": {"names": {
            "kind": "drasi.continuous-model/query",
            "inputs": ["people"],
            "config": {
                "query": "MATCH (n:person) RETURN n.id AS id, n.name AS name",
                "recovery": "autoReset",
            },
        }},
        "reactions": {"view": {
            "kind": drasi_test_components::TEST_RESULTS_VIEW_KIND,
            "inputs": ["names"],
        }},
    });
    let mut plugins = PluginRegistry::new();
    for plugin in [
        drasi_source_postgres::plugin()?,
        drasi_bootstrap_provider_postgres::plugin()?,
        drasi_continuous_model_query::plugin()?,
        drasi_state_store_rocksdb::provider::plugin()?,
        drasi_test_components::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    let resources = HostManagementResources::new(
        &plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_storage_root(directory.path().join("storage"));
    let core = Arc::new(
        DrasiLib::builder()
            .with_component_factories(plugins.factory_registry()?)
            .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
            .with_management_resources(Arc::new(resources))
            .with_configuration_store(Arc::new(
                drasi_config_store_redb::RedbConfigurationStore::new(
                    directory.path().join("configuration.redb"),
                    [3; 32],
                )?,
            ))
            .with_definition_yaml(&serde_json::to_string(&definition)?)
            .build()
            .await?,
    );
    core.start().await?;
    let outcome = async {
        let query = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("names")?)?
            .id()
            .to_string();
        let view = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("view")?)?
            .id()
            .to_string();
        control::results_view(&view)?
            .wait_rows(
                &query,
                |rows| rows == [json!({"id": 1, "name": "Ada"})],
                WAIT,
            )
            .await
            .context("the query's starting state")?;
        let generation = observed(&core, "people")?.generation;
        core.apply(GraphDefinition::from_yaml(&serde_json::to_string(
            &definition,
        )?)?)
        .options(ApplyOptions {
            mode: ApplyMode::Replace,
            expected_revision: Some(core.configuration()?.revision),
            directives: vec![Directive::Replace(vec!["people".into()])],
            ..Default::default()
        })
        .await?;
        tokio::time::timeout(WAIT, async {
            loop {
                let people = observed(&core, "people")?;
                if people.generation > generation && people.lifecycle == ComponentLifecycle::Running
                {
                    return Result::<()>::Ok(());
                }
                anyhow::ensure!(
                    people.failure.is_none(),
                    "the rebuilt source failed: {people:?}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .with_context(|| {
            format!(
                "the rebuilt source runs: {:?}",
                core.graph_control().map(|control| control.observed())
            )
        })??;
        database
            .client()
            .batch_execute("INSERT INTO person VALUES (2, 'Grace')")
            .await?;
        control::results_view(&view)?
            .wait_rows(
                &query,
                |rows| {
                    let mut ids: Vec<_> =
                        rows.iter().filter_map(|row| row["id"].as_i64()).collect();
                    ids.sort_unstable();
                    ids == [1, 2]
                },
                WAIT,
            )
            .await
            .context("a change after the rebuild reaches the query")?;
        Result::<()>::Ok(())
    }
    .await;
    core.shutdown().await.result?;
    outcome
}
