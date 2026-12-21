// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A query a graph definition declares runs its time-based work through its
//! own wakeup source: the compiler generates no scheduled source for it.

use std::time::{Duration, Instant};

use anyhow::Context;
use drasi_lib::application::PropertyMapBuilder;
use drasi_lib::channels::ResultDiff;
use drasi_lib::graph::{ComponentConstruction, InputEnvelope, QueryChangeCodec};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::support::definition;

const HOLD: Duration = Duration::from_millis(300);

const GRAPH: &str = r#"
version: 1
sources:
  items: {kind: drasi.source/application}
continuousModels:
  held:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [items]
    config:
      query: >-
        MATCH (n:Item)
        RETURN n.id AS id,
        drasi.trueFor(n.ready = true, duration({milliseconds: 300})) AS held
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [held]}
"#;

/// The `held` value of the next row the reaction receives.
async fn next_held(output: &mut mpsc::Receiver<InputEnvelope>) -> anyhow::Result<Value> {
    loop {
        let input = output.recv().await.context("the reaction closed")?;
        let result = QueryChangeCodec::to_query_result(&input.envelope)?;
        match result.results.into_iter().next() {
            None => continue,
            Some(ResultDiff::Add { data, .. } | ResultDiff::Update { after: data, .. }) => {
                return Ok(data["held"].clone());
            }
            Some(other) => anyhow::bail!("unexpected result: {other:?}"),
        }
    }
}

async fn wakeup() -> anyhow::Result<()> {
    let application = definition::Application::default();
    let core = application
        .reaction(
            application.source(definition::builder(GRAPH), "items"),
            "watch",
        )
        .build()
        .await?;
    let desired = core.configuration()?.desired;
    let mut names: Vec<_> = desired
        .topology
        .components
        .iter()
        .map(|component| component.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["held", "items", "watch"], "no scheduled source");
    let held = desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "held")
        .context("held")?;
    let ComponentConstruction::Factory(specification) = &held.construction else {
        anyhow::bail!("the query has a factory");
    };
    assert!(
        !specification.dependencies.contains_key("scheduling"),
        "{:?}",
        specification.dependencies
    );

    core.start().await?;
    for name in ["items", "held", "watch"] {
        core.graph_control()?
            .component_handle_by_name(&drasi_lib::ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    let mut output = application.output("watch");
    let inserted = Instant::now();
    application
        .input("items")
        .send_node_insert(
            "one",
            vec!["Item"],
            PropertyMapBuilder::new()
                .with_string("id", "one")
                .with_bool("ready", true)
                .build(),
        )
        .await?;
    assert_ne!(next_held(&mut output).await?, json!(true));
    // No further input arrives: only the query's wakeup can produce this.
    assert_eq!(next_held(&mut output).await?, json!(true));
    assert!(
        inserted.elapsed() >= HOLD - Duration::from_millis(10),
        "held after {:?}",
        inserted.elapsed()
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_definition_query_fires_due_work_through_its_wakeup_source() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), wakeup())
        .await
        .context("the query's due work did not fire in time")?
}
