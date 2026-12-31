// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The desired topology of an instance, as a selection of it is exported and read back.

use crate::support::HostAccess as _;
use drasi_contracts::contract::Error;
use drasi_lib::{
    graph::{DesiredTopology, GraphSelection, LifecycleState},
    DrasiLib,
};
use drasi_scripted_components::{Hook, Scripts};

use crate::support::{
    declared_id,
    scripted_instance::{builder, in_time, settle, state},
    wait_status,
};

const TWO: &str = "
version: 1
sources:
  source: { kind: test.source/scripted }
reactions:
  reaction: { kind: test.reaction/scripted, bootstrap: none, inputs: [source] }
";

/// The two components, built and not started.
async fn graph(scripts: &Scripts) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, TWO).build().await?;
    settle(&core).await?;
    Ok(core)
}

fn select(core: &DrasiLib, selection: GraphSelection) -> anyhow::Result<DesiredTopology> {
    Ok(core.graph_control()?.desired_snapshot().select(selection)?)
}

fn exported(core: &DrasiLib) -> anyhow::Result<String> {
    Ok(select(core, GraphSelection::All)?.to_json()?)
}

#[tokio::test]
async fn desired_export_is_revision_consistent_and_excludes_all_observed_state(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let source = scripts.script("source");
    source.fail_next(
        Hook::Start,
        Error::permanent("operational failure must not be exported"),
    );
    let core = graph(&scripts).await?;
    let before = exported(&core)?;
    let started = core.start().await;
    assert!(started.is_err(), "a start that is not whole says so");
    assert_eq!(state(&core, "source").await?, LifecycleState::Failed);
    wait_status(&core, "reaction", LifecycleState::Running).await;
    let during = exported(&core)?;
    assert_eq!(before, during);
    for observed in ["operational failure", "health", "generation", "Running"] {
        assert!(!during.contains(observed), "{observed}: {during}");
    }
    let control = core.graph_control()?;
    in_time("the shutdown", core.shutdown()).await.result?;
    let after = control.desired_snapshot().select(GraphSelection::All)?;
    assert_eq!(before, after.to_json()?);
    Ok(())
}

#[tokio::test]
async fn exact_dependency_dependent_and_all_selections_preserve_boundary_relationships(
) -> anyhow::Result<()> {
    let core = graph(&Scripts::new()).await?;
    let source = declared_id(&core, "source")?;
    let reaction = declared_id(&core, "reaction")?;
    let exact = select(&core, GraphSelection::Exact(vec![source.clone()]))?;
    assert_eq!(exact.components.len(), 1);
    assert_eq!(exact.boundary_relationships.len(), 1);
    assert!(exact.relationships.is_empty());
    exact.validate_structure()?;
    let revision = core.graph_control()?.desired_snapshot().revision;
    for selection in [
        GraphSelection::Dependencies(vec![reaction]),
        GraphSelection::Dependents(vec![source]),
        GraphSelection::All,
    ] {
        let selected = select(&core, selection)?;
        assert_eq!(selected.components.len(), 2);
        assert_eq!(selected.relationships.len(), 1);
        assert!(selected.boundary_relationships.is_empty());
        assert_eq!(selected.revision, revision);
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn topology_deserialization_cannot_bypass_identifier_schema_or_duplicate_port_validation(
) -> anyhow::Result<()> {
    let core = graph(&Scripts::new()).await?;
    let json = exported(&core)?;
    DesiredTopology::from_json(&json)?;
    for case in ["id", "schema-version", "duplicate-port", "operational-field"] {
        let mut value: serde_json::Value = serde_json::from_str(&json)?;
        let descriptor = &mut value["components"][0]["descriptor"];
        assert!(descriptor["ports"][0]["schema"]["version"].is_u64());
        match case {
            "id" => descriptor["id"] = serde_json::json!("invalid id"),
            "schema-version" => {
                descriptor["ports"][0]["schema"]["version"] = serde_json::json!(0);
            }
            "duplicate-port" => {
                let port = descriptor["ports"][0].clone();
                descriptor["ports"]
                    .as_array_mut()
                    .expect("ports")
                    .push(port);
            }
            _ => value["observed"] = serde_json::json!({"status":"Running"}),
        }
        assert!(
            DesiredTopology::from_json(&value.to_string()).is_err(),
            "{case}"
        );
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
