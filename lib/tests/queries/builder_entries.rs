// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `DrasiLibBuilder::with_source`, `with_continuous_model` and
//! `with_reaction`: components written in code join the graph definition, so
//! `build` refuses what it would refuse in a written definition, an
//! unregistered kind included.

use std::time::Duration;

use anyhow::Context;
use drasi_continuous_model_query::settings::ContinuousQuery;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::PropertyMapBuilder;
use drasi_lib::channels::ResultDiff;
use drasi_lib::definition::{Completion, ComponentEntry};
use drasi_lib::graph::QueryChangeCodec;
use drasi_lib::{DrasiLib, DrasiLibBuilder, Entry};
use serde_json::json;

use crate::support::definition::Application;

const QUERY: &str = "MATCH (s:Sensor) WHERE s.temperature > 75 RETURN s.id AS id";

/// A registry with the query plugin, linked statically.
fn query_plugins() -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?)?;
    Ok(plugins)
}

fn sensors() -> Entry {
    Entry::kind("drasi.source/application")
}

fn hot() -> Entry {
    Entry::kind("drasi.continuous-model/query")
        .input("sensors")
        .config(json!({"query": QUERY}))
}

/// An application reaction reading `hot`, written as a whole entry.
fn alerts() -> ComponentEntry {
    ComponentEntry {
        kind: "drasi.reaction/application".into(),
        completion: Some(Completion::Accepted),
        inputs: vec![drasi_lib::definition::InputEntry::Name("hot".into())],
        ..ComponentEntry::default()
    }
}

/// `builder` with the constructors of the application source `sensors` and
/// reaction `alerts`.
fn with_application(application: &Application, builder: DrasiLibBuilder) -> DrasiLibBuilder {
    application.reaction(application.source(builder, "sensors"), "alerts")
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

/// Runs `sensors`, the query `hot` and `alerts`, and checks that a hot
/// sensor reaches the reaction.
async fn run_entries(hot: impl Into<Entry>) -> anyhow::Result<()> {
    let plugins = query_plugins()?;
    let application = Application::default();
    let core = with_application(
        &application,
        DrasiLib::builder()
            .with_plugins(&plugins)
            .with_source("sensors", sensors())
            .with_continuous_model("hot", hot)
            .with_reaction("alerts", alerts()),
    )
    .build()
    .await?;
    let run = async {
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
        anyhow::ensure!(data["id"] == json!("s1"), "unexpected row {data}");
        Ok(())
    }
    .await;
    let stopped = core.shutdown().await.result;
    run?;
    stopped?;
    Ok(())
}

#[tokio::test]
async fn components_added_in_code_run_end_to_end() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), run_entries(hot()))
        .await
        .context("the components did not produce their row in time")?
}

#[tokio::test]
async fn a_plugins_settings_struct_runs_end_to_end() -> anyhow::Result<()> {
    let hot = ContinuousQuery::new(QUERY).input("sensors");
    tokio::time::timeout(Duration::from_secs(60), run_entries(hot))
        .await
        .context("the components did not produce their row in time")?
}

#[tokio::test]
async fn a_setting_the_schema_refuses_fails_the_build_of_a_settings_struct() -> anyhow::Result<()> {
    let plugins = query_plugins()?;
    let application = Application::default();
    let message = refusal(with_application(
        &application,
        DrasiLib::builder()
            .with_plugins(&plugins)
            .with_source("sensors", sensors())
            .with_continuous_model(
                "hot",
                ContinuousQuery::new(QUERY)
                    .input("sensors")
                    .setting("outboxCapacity", "many"),
            )
            .with_reaction("alerts", alerts()),
    ))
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
  sensors: {kind: drasi.source/application}
"#;
    let plugins = query_plugins()?;
    for order in ["before", "after"] {
        let builder = DrasiLib::builder().with_plugins(&plugins);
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
        let core = with_application(&Application::default(), builder)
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
    let plugins = query_plugins().expect("the query plugin registers");
    let message = refusal(DrasiLib::builder().with_plugins(&plugins).with_source(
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
    let message = refusal(with_application(
        &Application::default(),
        DrasiLib::builder()
            .with_plugins(&PluginRegistry::new())
            .with_source("sensors", sensors())
            .with_continuous_model("hot", hot())
            .with_reaction("alerts", alerts()),
    ))
    .await;
    assert!(
        message.contains("continuousModels.hot.kind")
            && message.contains("kind `drasi.continuous-model/query` is not registered"),
        "{message}"
    );
}

#[tokio::test]
async fn a_kind_of_another_role_is_refused_in_its_section() {
    let plugins = query_plugins().expect("the query plugin registers");
    let message = refusal(
        DrasiLib::builder()
            .with_plugins(&plugins)
            .with_source("hot", Entry::kind("drasi.continuous-model/query")),
    )
    .await;
    assert!(message.contains("sources.hot"), "{message}");
}

/// An input naming no component is a wait, not a fault
/// (`lib/spec/graph_topology.qnt`, T2): the build succeeds, and what needs
/// fixing names `missing`, holding back `alerts`.
#[tokio::test]
async fn an_input_naming_no_component_waits() {
    let plugins = query_plugins().expect("the query plugin registers");
    let core = with_application(
        &Application::default(),
        DrasiLib::builder()
            .with_plugins(&plugins)
            .with_source("sensors", sensors())
            .with_continuous_model("hot", hot())
            .with_reaction(
                "alerts",
                ComponentEntry {
                    inputs: vec![drasi_lib::definition::InputEntry::Name("missing".into())],
                    ..alerts()
                },
            ),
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
            .with_definition_yaml(
                "version: 1\nsources:\n  sensors: {kind: drasi.source/application}\n",
            )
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
