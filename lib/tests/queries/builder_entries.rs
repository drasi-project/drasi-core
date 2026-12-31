// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `DrasiLibBuilder::with_source`, `with_continuous_model` and
//! `with_reaction`: components written in code join the graph definition, so
//! `build` refuses what it would refuse in a written definition, an
//! unregistered kind included.

use std::time::Duration;

use anyhow::Context;
use drasi_lib::definition::ComponentEntry;
use drasi_lib::{DrasiLib, DrasiLibBuilder, Entry, Query};
use drasi_scripted_components::{ScriptedReaction, ScriptedSource};
use serde_json::json;

use crate::support::query;

const QUERY: &str = "MATCH (s:Sensor) WHERE s.temperature > 75 RETURN s.id AS id";

fn sensors() -> Entry {
    Entry::kind("test.source/scripted")
}

fn hot() -> Entry {
    Entry::kind("drasi.continuous-model/query")
        .input("sensors")
        .config(json!({"query": QUERY}))
}

/// A reaction reading `hot`, written as a whole entry.
fn alerts() -> ComponentEntry {
    ComponentEntry {
        kind: "test.reaction/scripted".into(),
        inputs: vec![drasi_lib::definition::InputEntry::Name("hot".into())],
        ..ComponentEntry::default()
    }
}

/// The message `build` fails with.
async fn refusal(builder: DrasiLibBuilder) -> String {
    match builder.build().await {
        Ok(core) => {
            let _ = core.shutdown().await;
            "the build succeeded".into()
        }
        Err(error) => format!("{error:#}"),
    }
}

#[tokio::test]
async fn a_setting_the_schema_refuses_fails_the_build_of_a_settings_struct() -> anyhow::Result<()> {
    let message = refusal(
        query::builder()
            .with_source("sensors", sensors())
            .with_continuous_model(
                "hot",
                Query::cypher(QUERY)
                    .input("sensors")
                    .setting("outboxCapacity", "many"),
            )
            .with_reaction("alerts", alerts()),
    )
    .await;
    assert!(message.contains("continuousModels.hot"), "{message}");
    assert!(message.contains("outboxCapacity"), "{message}");
    Ok(())
}

#[tokio::test]
async fn entries_join_a_definition_given_before_or_after_them() -> anyhow::Result<()> {
    const DEFINITION: &str = r#"
version: 1
sources:
  sensors: {kind: test.source/scripted}
"#;
    for order in ["before", "after"] {
        let builder = query::builder();
        let builder = match order {
            "before" => builder
                .with_definition_yaml(DEFINITION)
                .with_continuous_model("hot", hot())
                .with_reaction("alerts", alerts()),
            _ => builder
                .with_continuous_model("hot", hot())
                .with_reaction("alerts", alerts())
                .with_definition_yaml(DEFINITION),
        };
        let core = builder
            .build()
            .await
            .with_context(|| format!("the definition given {order} the entries"))?;
        let mut names: Vec<_> = core
            .configuration()?
            .desired
            .topology
            .components
            .iter()
            .map(|component| component.name.to_string())
            .collect();
        core.shutdown().await.result?;
        names.sort();
        anyhow::ensure!(
            names == ["alerts", "hot", "sensors"],
            "definition given {order}: {names:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_kind_no_registered_plugin_provides_fails_the_build() {
    let message = refusal(query::builder().with_source(
        "web",
        Entry::kind("drasi.source/http").config(json!({"port": 9000})),
    ))
    .await;
    assert!(
        message.contains("sources.web.kind")
            && message.contains("kind `drasi.source/http` is not registered"),
        "{message}"
    );
}

#[tokio::test]
async fn a_query_without_the_query_plugin_fails_the_build() {
    let message = refusal(
        DrasiLib::builder()
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedReaction>()
            .with_source("sensors", sensors())
            .with_continuous_model("hot", hot())
            .with_reaction("alerts", alerts()),
    )
    .await;
    assert!(
        message.contains("continuousModels.hot.kind")
            && message.contains("kind `drasi.continuous-model/query` is not registered"),
        "{message}"
    );
}

#[tokio::test]
async fn a_kind_of_another_role_is_refused_in_its_section() {
    let message =
        refusal(query::builder().with_source("hot", Entry::kind("drasi.continuous-model/query")))
            .await;
    assert!(message.contains("sources.hot"), "{message}");
}

/// An input naming no component is a wait, not a fault
/// (`lib/spec/graph_topology.qnt`, T2): the build succeeds, and what needs
/// fixing names `missing`, holding back `alerts`.
#[tokio::test]
async fn an_input_naming_no_component_waits() {
    let core = query::builder()
        .with_source("sensors", sensors())
        .with_continuous_model("hot", hot())
        .with_reaction(
            "alerts",
            ComponentEntry {
                inputs: vec![drasi_lib::definition::InputEntry::Name("missing".into())],
                ..alerts()
            },
        )
        .build()
        .await
        .expect("an absent producer is not a fault");
    core.start().await.expect("a wait is not a start error");
    let revision = core.configuration().expect("configuration").revision;
    tokio::time::timeout(Duration::from_secs(30), core.settled(revision))
        .await
        .expect("the change settles")
        .expect("settled");
    let causes = core.needs_fixing().await.expect("what needs fixing");
    assert!(
        causes
            .iter()
            .any(|cause| cause.component == "missing"
                && cause.holds_back.contains(&"alerts".to_owned())),
        "{causes:?}"
    );
    core.shutdown().await.result.expect("shutdown");
}

#[tokio::test]
async fn a_name_the_definition_declares_is_refused() {
    let message = refusal(
        DrasiLib::builder()
            .with_definition_yaml("version: 1\nsources:\n  sensors: {kind: test.source/scripted}\n")
            .with_reaction("sensors", alerts()),
    )
    .await;
    assert!(
        message.contains("invalid graph definition")
            && message.contains("reactions.sensors")
            && message.contains("already declares `sensors` in `sources`"),
        "{message}"
    );
}

/// An instance without the query plugin runs, and a query that comes later is refused
/// and leaves nothing.
#[tokio::test]
async fn an_instance_without_the_query_plugin_refuses_a_later_query() -> anyhow::Result<()> {
    let core = DrasiLib::builder().build().await?;
    let query = Query::cypher("MATCH (n:Item) RETURN n.value AS value").input("items");
    let error = core
        .add_continuous_model("query", query)
        .await
        .expect_err("a query needs its plugin");
    let error = format!("{error:#}");
    assert!(
        error.contains("kind `drasi.continuous-model/query` is not registered"),
        "{error}"
    );
    let role = drasi_lib::status::ComponentFilter::role(drasi_lib::ComponentRole::ContinuousModel);
    assert!(core.components(role).await?.is_empty());
    core.shutdown().await.result?;
    Ok(())
}
