// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `DrasiLibBuilder::with_plugins` with the Host SDK's plugin registry: one
//! call supplies the factories, providers, resources and query factory, and
//! each setting's own method still takes precedence.

use std::{sync::Arc, time::Duration};

use crate::support::query::BuildWithModels as _;
use anyhow::Context;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::PropertyMapBuilder;
use drasi_lib::builder::QueryConfigBuilder;
use drasi_lib::channels::ResultDiff;
use drasi_lib::graph::{FactoryRegistry, QueryChangeCodec};
use drasi_lib::management::NoManagementResources;
use drasi_lib::test_support::BuildWithQueries as _;
use drasi_lib::{DrasiLib, Query};
use serde_json::json;

use crate::support::definition::Application;

const GRAPH: &str = r#"
version: 1
sources:
  sensors: {kind: drasi.source/application}
continuousModels:
  hot:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [sensors]
    config: {query: "MATCH (s:Sensor) WHERE s.temperature > 75 RETURN s.id AS id"}
reactions:
  alerts: {kind: drasi.reaction/application, completion: accepted, inputs: [hot]}
"#;

/// A registry with the query plugin, linked statically.
fn query_plugins() -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?)?;
    Ok(plugins)
}

fn query() -> anyhow::Result<drasi_lib::config::QueryConfig> {
    Ok(
        QueryConfigBuilder::cypher(drasi_lib::ComponentName::try_new("query")?)
            .query("MATCH (n:Item) RETURN n.value AS value")
            .enable_bootstrap(false)
            .build(),
    )
}

async fn run_definition() -> anyhow::Result<()> {
    let plugins = query_plugins()?;
    let application = Application::default();
    let builder = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_definition_yaml(GRAPH);
    let core = application
        .reaction(application.source(builder, "sensors"), "alerts")
        .build()
        .await?;
    core.start().await?;
    for name in ["sensors", "hot", "alerts"] {
        core.graph_control()?
            .component_handle_by_name(&drasi_lib::ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    let mut alerts = application.output("alerts");
    application
        .input("sensors")
        .send_node_insert(
            "s1",
            vec!["Sensor"],
            PropertyMapBuilder::new()
                .with_string("id", "s1")
                .with_integer("temperature", 80)
                .build(),
        )
        .await?;
    let row = loop {
        let input = alerts.recv().await.context("the reaction closed")?;
        if let Some(diff) = QueryChangeCodec::to_query_result(&input.envelope)?
            .results
            .into_iter()
            .next()
        {
            break diff;
        }
    };
    let ResultDiff::Add { data, .. } = row else {
        anyhow::bail!("expected an added row, got {row:?}");
    };
    assert_eq!(data["id"], json!("s1"));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn with_plugins_runs_a_definition_from_one_registry() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), run_definition())
        .await
        .context("the definition did not produce its row in time")?
}

/// A builder query's input queue, scheduling and middleware are handed over
/// already built, without configuration entries; the Host SDK's resolver
/// accepts them and the query runs.
#[tokio::test]
async fn with_plugins_runs_builder_queries_with_the_host_resolver() -> anyhow::Result<()> {
    let plugins = query_plugins()?;
    let core = DrasiLib::builder()
        .with_plugins(&plugins)
        .build_with_models([(
            "query",
            Query::cypher("MATCH (n:Item) RETURN n.value AS value").bootstrap(false),
        )])
        .await?;
    let run = async {
        core.start().await?;
        core.graph_control()
            .unwrap()
            .component_handle_by_name(&drasi_lib::ComponentName::try_new("query")?)?
            .wait_started()
            .await?;
        let added = core
            .add_continuous_model(
                "later",
                Query::cypher("MATCH (n:Item) RETURN n.value AS value").bootstrap(false),
            )
            .await;
        anyhow::ensure!(added.is_ok(), "a later query was refused: {added:?}");
        anyhow::ensure!(
            core.components(drasi_lib::status::ComponentFilter::role(
                drasi_lib::ComponentRole::ContinuousModel
            ))
            .await?
            .len()
                == 2,
            "both queries are declared"
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let stopped = core.shutdown().await.result;
    run?;
    stopped?;
    Ok(())
}

#[tokio::test]
async fn own_resolver_takes_precedence_over_with_plugins() -> anyhow::Result<()> {
    let plugins = query_plugins()?;
    // The definition's query needs a store; without the host's resolver
    // nothing resolves it, so it builds only if `with_plugins` replaced the
    // resolver set by its own method.
    for (order, builder) in [
        (
            "before",
            DrasiLib::builder()
                .with_management_resources(Arc::new(NoManagementResources))
                .with_plugins(&plugins),
        ),
        (
            "after",
            DrasiLib::builder()
                .with_plugins(&plugins)
                .with_management_resources(Arc::new(NoManagementResources)),
        ),
    ] {
        let application = Application::default();
        let core = application
            .reaction(
                application.source(builder.with_definition_yaml(GRAPH), "sensors"),
                "alerts",
            )
            .build()
            .await;
        let failed = match core {
            Err(_) => true,
            Ok(core) => {
                let started = core.start().await;
                core.shutdown().await.result?;
                started.is_err()
            }
        };
        anyhow::ensure!(failed, "with_plugins replaced a resolver set {order} it");
    }
    Ok(())
}

#[tokio::test]
async fn with_plugins_installs_no_query_factory_the_registry_lacks() -> anyhow::Result<()> {
    let result = DrasiLib::builder()
        .with_plugins(&PluginRegistry::new())
        .build_with_queries([query()?])
        .await;
    let error = result
        .err()
        .context("a registry without the query plugin supplied a query factory")?;
    assert!(
        error
            .to_string()
            .contains("explicitly registered query factory"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn own_methods_take_precedence_over_with_plugins_in_either_order() -> anyhow::Result<()> {
    let plugins = query_plugins()?;
    // The standard registry has no `drasi.continuous-model/query` kind, and the query
    // factory comes only with the plugins' factories, so the definition
    // builds only if `with_plugins` replaced the registry.
    let before = DrasiLib::builder()
        .with_component_factories(FactoryRegistry::standard())
        .with_plugins(&plugins);
    let after = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_component_factories(FactoryRegistry::standard());
    for (order, builder) in [("before", before), ("after", after)] {
        let application = Application::default();
        let builder = application.reaction(
            application.source(builder.with_definition_yaml(GRAPH), "sensors"),
            "alerts",
        );
        let result = builder.build().await;
        let error = result
            .err()
            .with_context(|| format!("with_plugins replaced factories set {order} it"))?;
        assert!(
            error.to_string().contains("drasi.continuous-model/query"),
            "{order}: {error}"
        );
    }
    Ok(())
}
