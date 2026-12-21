// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent instance whose coordinated PostgreSQL source and `autoReset`
//! query start while the database refuses connections, as a Kubernetes
//! instance does when it and its database are applied together. The query
//! fails retryably at once, the source does not wait for a snapshot nobody
//! can complete, and once the database answers, unchanged reconciliation
//! brings the query and its reader up without a restart.

use super::*;
use drasi_host_sdk::{management::HostManagementResources, PluginRegistry};
use drasi_lib::graph::{ComponentLifecycle, ComponentName, FailureDisposition, ObservedComponent};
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
async fn a_cold_start_before_the_database_converges_once_it_answers() -> Result<()> {
    let mut database = Database::with_fixed_port().await?;
    std::env::set_var("DRASI_TEST_POSTGRES_PASSWORD", POSTGRES_PASSWORD);
    let config = database.config.clone();
    database
        .client()
        .batch_execute("INSERT INTO person VALUES (1, 'Ada')")
        .await?;
    // The database stops before the instance first starts.
    database.client.take();
    database
        .container
        .as_ref()
        .context("the test's own container")?
        .container()
        .stop_with_timeout(Some(0))
        .await?;
    if let Some(driver) = database.driver.get_mut().take() {
        driver.abort();
        let _ = driver.await;
    }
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
            .with_activation_timeout_ms(300_000)
            .with_definition_yaml(&serde_json::to_string(&definition)?)
            .build()
            .await?,
    );
    let starting = {
        let core = core.clone();
        tokio::spawn(async move { core.start().await })
    };
    let outcome = async {
        // The refused connection is reported at once, as a retryable failure.
        let failed = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let names = observed(&core, "names")?;
                if names.failure.is_some() {
                    return Result::<_>::Ok(names);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .with_context(|| {
            format!(
                "the query reports its failure promptly: {:?}",
                core.graph_control().map(|control| control.observed())
            )
        })??;
        let failure = failed.failure.context("query failure")?;
        anyhow::ensure!(
            failure.disposition == FailureDisposition::Retryable,
            "a refused connection is retryable: {failure:?}"
        );
        // A partial start: the instance runs and the query is to be retried.
        let _ = tokio::time::timeout(Duration::from_secs(30), starting)
            .await
            .context("the instance start returns while the database is down")??;
        // The database answers again; unchanged reconciliation retries.
        database
            .container
            .as_ref()
            .context("the test's own container")?
            .container()
            .start()
            .await?;
        tokio::time::timeout(WAIT, async {
            loop {
                core.reconcile_desired_state().await?;
                if observed(&core, "names")?.lifecycle == ComponentLifecycle::Running
                    && observed(&core, "people")?.lifecycle == ComponentLifecycle::Running
                {
                    return Result::<()>::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .with_context(|| {
            format!(
                "reconciliation brings the graph up: {:?}",
                core.graph_control().map(|control| control.observed())
            )
        })??;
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
                Duration::from_secs(30),
            )
            .await
            .context("the reader takes the query's starting state")?;
        Result::<()>::Ok(())
    }
    .await;
    core.shutdown().await.result?;
    outcome
}
