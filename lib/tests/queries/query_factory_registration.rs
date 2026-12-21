// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_lib::builder::QueryConfigBuilder;
use drasi_lib::test_support::BuildWithQueries as _;
use drasi_lib::{config::ComponentId, DrasiLib};

fn query() -> drasi_lib::config::QueryConfig {
    QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .query("MATCH (n:Item) RETURN n.value AS value")
    .enable_bootstrap(false)
    .build()
}

#[tokio::test]
async fn builder_queries_require_explicit_factory_registration() {
    let result = DrasiLib::builder().build_with_queries([query()]).await;
    let error = result
        .err()
        .expect("query builder must not select a built-in implementation");
    assert!(error
        .to_string()
        .contains("explicitly registered query factory"));
}

#[tokio::test]
async fn empty_instance_and_source_only_pipeline_do_not_require_a_query_factory(
) -> anyhow::Result<()> {
    let core = DrasiLib::builder().build().await?;
    let run = async {
        core.pipeline()?.build()?;
        // The query form's own method: its subject.
        let error = core
            .add_continuous_model_config(query())
            .await
            .expect_err("late query creation must not select a built-in implementation");
        anyhow::ensure!(
            error
                .to_string()
                .contains("explicitly registered query factory"),
            "missing query registration returned an unrelated failure: {error}"
        );
        anyhow::ensure!(
            core.components(drasi_lib::status::ComponentFilter::role(
                drasi_lib::ComponentRole::ContinuousModel
            ))
            .await?
            .is_empty(),
            "missing registration installed a partial query"
        );
        let result = core
            .pipeline()?
            .query(query().with_assigned_id(ComponentId::generate()))
            .build();
        anyhow::ensure!(
            result.err().is_some_and(|error| error
                .to_string()
                .contains("explicitly registered query factory")),
            "pipeline query creation did not require explicit registration"
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let stopped = core.shutdown().await.result;
    run?;
    stopped?;
    Ok(())
}
