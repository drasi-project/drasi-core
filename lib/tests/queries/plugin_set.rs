// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `DrasiLibBuilder::with_plugins` with a host's plugin set: one call supplies
//! the component types, the providers and the resources.

use crate::support::query::BuildWithModels as _;
use crate::support::HostAccess as _;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{Bootstrap, DrasiLib, Entry, Query};
use drasi_scripted_components::ScriptedSource;

use crate::support::query::Plugins;

/// The queries of a builder, and one that comes later, run with a host's plugins.
#[tokio::test]
async fn with_plugins_runs_builder_queries_with_the_host_resolver() -> anyhow::Result<()> {
    let core = DrasiLib::builder()
        .with_plugins(&Plugins::default())
        .with_component::<ScriptedSource>()
        .with_component::<ContinuousQuery>()
        .with_source("items", Entry::kind("test.source/scripted"))
        .build_with_models([(
            "query",
            Query::cypher("MATCH (n:Item) RETURN n.value AS value")
                .input("items")
                .bootstrap(Bootstrap::None),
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
                Query::cypher("MATCH (n:Item) RETURN n.value AS value")
                    .input("items")
                    .bootstrap(Bootstrap::None),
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
