// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one choice for the whole graph (M1): a memory graph or a logged graph, as `graph` of a
//! definition and as `with_graph` of the builder, through the public API. Data flows only in the
//! last test.

use std::sync::Arc;

use anyhow::Context;
use drasi_contracts::contract::prelude::Change;
use drasi_core::graph::InMemoryStateStore;
use drasi_lib::{
    definition::{DefinitionIssue, ExportOptions, GraphDefinition, GraphDefinitionExt},
    management::{HostChange, Request, SeedOutcome},
    DrasiError, DrasiLib, DrasiLibBuilder, Graph,
};
use drasi_scripted_components::{Hook, Scripts};

use super::{
    real_query::{self, in_time, lines, order, push},
    stores::{on_disk, STORE},
};
use crate::support::{kept_store::KeptStore, query};

/// `orders`, `big-orders` and `email`, with this text before them and these fields of
/// `big-orders`.
fn text(first: &str, big_orders: &str) -> String {
    format!(
        "
version: 1
{first}
stateStores:
  disk: {{ kind: drasi.state-store/application }}
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  big-orders:
    {{
      kind: drasi.continuous-model/query,
      {big_orders}
      config: {{ query: 'MATCH (o:Order) RETURN o.id AS id' }},
      inputs: [orders],
    }}
reactions:
  email: {{ kind: test.reaction/scripted, inputs: [big-orders] }}
"
    )
}

const LOGGED: &str = "graph: { kind: logged, stateStore: disk, stepsBehind: 100 }";
const MEMORY: &str = "graph: { kind: memory }";
const HOST: &str = "drasi-server";

fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

/// A builder with the kinds of the graph and the store `disk`, and no definition.
fn builder() -> DrasiLibBuilder {
    query::builder()
        .with_state_store("disk", Arc::new(InMemoryStateStore))
        .with_host_owner(HOST)
}

async fn built(text: &str) -> anyhow::Result<DrasiLib> {
    Ok(builder().with_definition_yaml(text).build().await?)
}

async fn exported(core: &DrasiLib) -> anyhow::Result<GraphDefinition> {
    Ok(core.export_definition(ExportOptions::default()).await?)
}

async fn shut_down(core: DrasiLib) -> anyhow::Result<()> {
    Ok(core.shutdown().await.result?)
}

/// The faults of a refused request or build.
fn faults(error: &DrasiError) -> Vec<DefinitionIssue> {
    let cause = match error {
        DrasiError::Refused(cause) => Some(cause),
        other => std::error::Error::source(other).and_then(|source| source.downcast_ref()),
    };
    let cause = cause.unwrap_or_else(|| panic!("not a refused definition: {error:#}"));
    cause.issues.clone()
}

fn places(faults: &[DefinitionIssue]) -> Vec<&str> {
    faults.iter().map(|it| it.location.as_str()).collect()
}

async fn build_refused(builder: DrasiLibBuilder) -> anyhow::Result<Vec<DefinitionIssue>> {
    let error = builder
        .build()
        .await
        .err()
        .context("the build is refused")?;
    Ok(faults(&error))
}

/// The one fault that `validate` answers, which is at `place`.
async fn one_fault(core: &DrasiLib, text: &str, place: &str) -> anyhow::Result<String> {
    let mut faults = core.validate(&yaml(text)?).await?.faults;
    assert_eq!(places(&faults), [place], "{faults:?}");
    Ok(faults.remove(0).message)
}

#[tokio::test]
async fn m1_a_graph_is_a_memory_graph_when_nothing_is_said() -> anyhow::Result<()> {
    let core = built(&text("", "")).await?;
    let nothing_said = exported(&core).await?;
    assert_eq!(nothing_said.graph, None);
    // To say it is the same graph: no component changes, and the export has the word.
    let before = core.configuration()?;
    let said = yaml(&text(MEMORY, ""))?;
    let revision = core.apply(said).await?.revision;
    core.settled(revision).await?;
    let after = core.configuration()?;
    assert_eq!(
        after.desired.topology.components,
        before.desired.topology.components
    );
    let export = exported(&core).await?;
    assert_eq!(export.graph, Some(Graph::memory().into()));
    assert!(export.to_yaml().contains("graph:\n  kind: memory\n"));
    assert_eq!(
        GraphDefinition {
            graph: None,
            ..export
        },
        nothing_said
    );
    shut_down(core).await
}

#[tokio::test]
async fn m1_the_builder_and_the_yaml_say_the_same() -> anyhow::Result<()> {
    let in_yaml = built(&text(MEMORY, "")).await?;
    let in_code = builder()
        .with_graph(Graph::memory())
        .with_definition_yaml(text("", ""))
        .build()
        .await?;
    assert_eq!(exported(&in_code).await?, exported(&in_yaml).await?);
    let stored = |core: &DrasiLib| anyhow::Ok(core.configuration()?.desired.graph.clone());
    assert_eq!(stored(&in_code)?, stored(&in_yaml)?);
    assert_eq!(stored(&in_code)?, Some(Graph::memory().into()));
    shut_down(in_yaml).await?;
    shut_down(in_code).await?;

    // Alone it makes a definition.
    let alone = builder().with_graph(Graph::memory()).build().await?;
    assert!(matches!(alone.seed_outcome(), SeedOutcome::Seeded { .. }));
    assert_eq!(stored(&alone)?, Some(Graph::memory().into()));
    shut_down(alone).await?;

    let logged = || Graph::logged("disk").steps_behind(100);
    let kept = || builder().with_configuration_store(Arc::new(KeptStore::default()));
    let in_yaml = kept()
        .with_definition_yaml(text(LOGGED, ""))
        .build()
        .await?;
    let in_code = kept()
        .with_definition_yaml(text("", ""))
        .with_graph(logged());
    let in_code = in_code.build().await?;
    assert_eq!(exported(&in_code).await?, exported(&in_yaml).await?);
    assert_eq!(stored(&in_code)?, Some(logged().into()));
    shut_down(in_yaml).await?;
    shut_down(in_code).await
}

/// The log has the data of each component under its ID, and only a configuration that is kept
/// has the same IDs at the next start.
#[tokio::test]
async fn m1_a_logged_graph_is_refused_with_a_configuration_in_memory() -> anyhow::Result<()> {
    let faults = build_refused(builder().with_definition_yaml(text(LOGGED, ""))).await?;
    assert_eq!(places(&faults), ["graph.kind"], "{faults:?}");
    let message = &faults[0].message;
    assert!(message.contains("`with_configuration_store`"), "{message}");
    Ok(())
}

#[tokio::test]
async fn m1_with_graph_beside_graph_is_refused() -> anyhow::Result<()> {
    let written = text(MEMORY, "");
    let graph_first = builder()
        .with_graph(Graph::memory())
        .with_definition_yaml(&written);
    let graph_last = builder()
        .with_definition_yaml(&written)
        .with_graph(Graph::memory());
    for builder in [graph_first, graph_last] {
        let faults = build_refused(builder).await?;
        assert_eq!(places(&faults), ["graph"], "{faults:?}");
        assert!(faults[0].message.contains("with_graph"), "{faults:?}");
    }
    Ok(())
}

#[tokio::test]
async fn m1_l1_a_state_store_of_a_component_is_refused_in_a_logged_graph() -> anyhow::Result<()> {
    let core = built(&text("", "")).await?;
    let place = "continuousModels.big-orders.stateStore";
    for store in ["disk", "memory"] {
        let text = text(LOGGED, &format!("stateStore: {store},"));
        let message = one_fault(&core, &text, place).await?;
        assert!(message.contains("take it out"), "{message}");
        assert!(message.contains("`graph` names"), "{message}");
    }
    shut_down(core).await
}

#[tokio::test]
async fn m1_l1_a_state_store_in_defaults_is_refused_in_a_logged_graph() -> anyhow::Result<()> {
    let core = built(&text("", "")).await?;
    for store in ["disk", "memory", "{ continuousModels: disk }"] {
        let first = format!("{LOGGED}\ndefaults: {{ stateStore: {store} }}");
        let message = one_fault(&core, &text(&first, ""), "defaults.stateStore").await?;
        assert!(message.contains("take it out"), "{message}");
        assert!(message.contains("`graph` names"), "{message}");
    }
    shut_down(core).await
}

#[tokio::test]
async fn m1_a_component_of_a_memory_graph_can_name_a_store() -> anyhow::Result<()> {
    let core = built(&text(MEMORY, "stateStore: disk,")).await?;
    let export = exported(&core).await?;
    let big_orders = &export.continuous_models["big-orders"];
    assert_eq!(big_orders.state_store.as_deref(), Some("disk"));
    for first in ["", MEMORY] {
        let own = text(first, "stateStore: disk,");
        let default = text(&format!("{first}\ndefaults: {{ stateStore: disk }}"), "");
        for definition in [own, default] {
            let validation = core.validate(&yaml(&definition)?).await?;
            assert_eq!(validation.faults, [], "{definition}");
        }
    }
    shut_down(core).await
}

#[tokio::test]
async fn m1_a_merge_and_a_host_cannot_choose_the_kind() -> anyhow::Result<()> {
    let core = built(&text("", "")).await?;
    let before = core.configuration()?;
    let only_graph = |graph: Graph| GraphDefinition {
        graph: Some(graph.into()),
        ..GraphDefinition::new()
    };
    let merge = Request::merge(only_graph(Graph::logged("disk")));
    let error = core.apply(merge).await.err().context("another choice")?;
    assert_eq!(places(&faults(&error)), ["graph"]);
    for graph in [Graph::memory(), Graph::logged("disk")] {
        let change = HostChange {
            owner: HOST.into(),
            put: only_graph(graph),
            remove: Vec::new(),
        };
        let error = core.apply(Request::host(change)).await;
        let error = error.err().context("a host does not choose")?;
        assert_eq!(places(&faults(&error)), ["put.graph"]);
    }
    // The choice that the graph has is no change, also in other words.
    core.apply(Request::merge(only_graph(Graph::memory())))
        .await?;
    let after = core.configuration()?;
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.desired, before.desired);
    shut_down(core).await
}

#[tokio::test]
async fn m1_a_logged_graph_names_its_store() -> anyhow::Result<()> {
    let core = built(&text("", "")).await?;
    let no_store = text("graph: { kind: logged }", "");
    let message = one_fault(&core, &no_store, "graph.stateStore").await?;
    assert!(message.contains("needs `stateStore`"), "{message}");
    shut_down(core).await
}

#[tokio::test]
async fn m1_a_memory_graph_takes_no_store_and_no_steps() -> anyhow::Result<()> {
    let core = built(&text("", "")).await?;
    for (key, place) in [
        ("stateStore: disk", "graph.stateStore"),
        ("stepsBehind: 0", "graph.stepsBehind"),
    ] {
        let first = format!("graph: {{ kind: memory, {key} }}");
        let message = one_fault(&core, &text(&first, ""), place).await?;
        assert!(message.contains("memory graph"), "{message}");
    }
    shut_down(core).await
}

/// A host logs its graph on its disk. The graph runs and ends, and the next instance counts on
/// (L4, LG5): the query has its count in the log, and `email` gets no record again.
#[tokio::test]
async fn m1_a_host_gets_a_logged_graph() -> anyhow::Result<()> {
    let folder = tempfile::tempdir()?;
    let configuration = KeptStore::default();
    let scripts = Scripts::new();
    let query = real_query::definition("MATCH (o:Order) RETURN count(o) AS orders");
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    for count in 1..=2 {
        let core = real_query::builder(&scripts, &format!("{query}{STORE}\n{LOGGED}\n"))
            .with_state_store("disk", on_disk(folder.path(), false)?)
            .with_configuration_store(Arc::new(configuration.clone()))
            .build()
            .await?;
        in_time("the start", core.start()).await?;
        in_time("the graph", core.idle()).await?;
        assert_eq!(core.status().await?.steps_behind, Some(0));
        // Before that the script has the `Outputs` of the instance before.
        let runs = orders.wait_count(Hook::Run, count).await;
        runs.map_err(anyhow::Error::msg)?;
        push(&orders, Change::insert(order(&count.to_string(), 250))).await?;
        in_time("the order", core.idle()).await?;
        let counted = lines(&email);
        assert_eq!(counted.len(), count, "{counted:?}");
        let last = counted.last().context("a count")?;
        assert!(last.ends_with(&format!("{{\"orders\":{count}}}")), "{last}");
        shut_down(core).await?;
    }
    Ok(())
}
