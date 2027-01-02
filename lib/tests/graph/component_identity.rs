// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The name and the ID of a component: how they are stored, and that a name has one
//! owner.

use crate::support::ExternalIds as _;
use crate::support::HostAccess as _;
use drasi_contracts::contract::Error;
use drasi_lib::internals::{GraphSelection, DESIRED_TOPOLOGY_VERSION};
use drasi_lib::{
    definition::{ExportOptions, GraphDefinitionExt},
    graph::*,
    management::Request,
    DrasiError, DrasiLib, Entry,
};
use drasi_scripted_components::{Hook, Scripts};

use crate::support::{
    apply_desired, declared_id,
    scripted_instance::{builder, in_time, settle, started, state, yaml},
    wait_status, REACTION, SOURCE,
};

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("component identity fixture")
}

#[tokio::test]
async fn named_topology_and_configuration_roundtrip_without_changing_execution_descriptors(
) -> anyhow::Result<()> {
    let text = format!("version: 1\nsources: {{ orders: {{ kind: {SOURCE} }} }}\n");
    let scripts = Scripts::new();
    let core = builder(&scripts, &text).build().await?;
    settle(&core).await?;
    let id = declared_id(&core, "orders")?;
    let graph = core.graph_control()?.desired_snapshot();
    let encoded = graph.select(GraphSelection::All)?.to_json()?;
    let desired = DesiredTopology::from_json(&encoded)?;
    assert_eq!(desired.version, DESIRED_TOPOLOGY_VERSION);
    assert_eq!(desired.components[0].name, name("orders"));
    assert_eq!(desired.components[0].descriptor.id(), &id);
    assert_eq!(desired, DesiredTopology::from_json(&desired.to_json()?)?);
    assert_eq!(
        graph
            .select(GraphSelection::Exact(vec![id.clone()]))?
            .components,
        desired.components
    );

    // Another instance that is made from the exported definition has the same.
    let exported = core.export_definition(ExportOptions::exact()).await?;
    in_time("the shutdown", core.shutdown()).await.result?;
    let restored = builder(&scripts, &exported.to_yaml())
        .with_external_component_ids()
        .build()
        .await?;
    settle(&restored).await?;
    let again = restored.graph_control()?.desired_snapshot();
    assert_eq!(
        again.component_by_id(&id).expect("the same ID").name,
        name("orders")
    );
    assert_eq!(again.specifications[&id], graph.specifications[&id]);
    in_time("the shutdown", restored.shutdown()).await.result?;

    let mut invalid = desired.clone();
    invalid.version = 1;
    assert!(invalid.validate_structure().is_err());
    assert!(DesiredTopology::from_json(&invalid.to_json()?).is_err());
    let mut missing_name = serde_json::to_value(&desired)?;
    missing_name["components"][0]
        .as_object_mut()
        .expect("component identity fixture")
        .remove("name");
    assert!(serde_json::from_value::<DesiredTopology>(missing_name).is_err());

    // One name of two components, and one ID.
    let other = ComponentId::try_new("00000000-0000-0000-0000-000000000002")?;
    let mut duplicate = desired.components[0].clone();
    duplicate.descriptor = ComponentDescriptor::try_new(other.clone(), Vec::new())?;
    let mut duplicate_name = desired.clone();
    duplicate_name.components.push(duplicate);
    let answer = duplicate_name.validate_structure();
    assert!(
        matches!(&answer, Err(GraphError::DuplicateComponentName { existing }) if existing.id == id),
        "{answer:?}"
    );
    let mut duplicate = desired.components[0].clone();
    duplicate.name = name("purchases");
    let mut duplicate_id = desired.clone();
    duplicate_id.components.push(duplicate);
    let answer = duplicate_id.validate_structure();
    assert!(
        matches!(
            &answer,
            Err(GraphError::DuplicateComponentId { existing })
                if existing.id == id && existing.name == name("orders")
        ),
        "{answer:?}"
    );
    let twice = format!(
        "version: 1
sources: {{ source: {{ id: {id}, kind: {SOURCE} }} }}
reactions: {{ reaction: {{ id: {id}, kind: {REACTION} }} }}
"
    );
    let refused = builder(&Scripts::new(), &twice).build().await.err();
    let refused = format!("{:#}", refused.expect("two components have one ID"));
    assert!(refused.contains(id.as_str()), "{refused}");
    Ok(())
}

/// The error of a refused request, which shows nothing of the settings or of the failure
/// of the owner.
fn refused<T>(name: &str, answer: drasi_lib::Result<T>) -> DrasiError {
    let error = answer
        .err()
        .unwrap_or_else(|| panic!("`{name}` has two owners"));
    let shown = format!("{error:#} {error:?}");
    for hidden in ["must-not-appear", "private-failure-details"] {
        assert!(!shown.contains(hidden), "{shown}");
    }
    error
}

/// The answer to an addition is the name that is taken, and nothing of its owner.
fn name_is_taken<T>(name: &str, answer: drasi_lib::Result<T>) {
    match refused(name, answer) {
        DrasiError::NameTaken { name: taken } => assert_eq!(taken, name),
        other => panic!("{name}: {other:?}"),
    }
}

/// The definition is refused with one issue, at `location`, that has the ID of the owner.
fn owner_is_named<T>(
    name: &str,
    location: &str,
    owner: &ComponentId,
    answer: drasi_lib::Result<T>,
) {
    match refused(name, answer) {
        DrasiError::Refused(error) => {
            let [issue] = &error.issues[..] else {
                panic!("{name}: {error:?}");
            };
            assert_eq!(issue.location, location, "{name}");
            assert!(issue.message.contains(owner.as_str()), "{name}: {issue:?}");
        }
        other => panic!("{name}: {other:?}"),
    }
}

#[tokio::test]
async fn conflicts_reserve_stopped_waiting_and_failed_names_and_fence_old_handles(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let failing = Error::permanent("private-failure-details");
    scripts.script("failed").fail_next(Hook::Start, failing);
    let core = started(&scripts, "version: 1").await?;
    let source = || Entry::kind(SOURCE);
    let secret = serde_json::json!("must-not-appear-in-conflicts");
    let stopped = source().setting("setting", secret).auto_start(false);
    core.add_source("orders", stopped).await?;
    let waiting = Entry::kind(REACTION).input("absent");
    core.add_reaction("waiting", waiting).await?;
    core.add_source("failed", source()).await?;
    settle(&core).await?;
    let states = [
        ("orders", LifecycleState::Stopped),
        ("waiting", LifecycleState::Blocked),
        ("failed", LifecycleState::Failed),
    ];
    let first = declared_id(&core, "orders")?;
    let revision = core.configuration()?.revision;
    // The graph names the first of two as the owner, and this ID is after every other.
    let last = ComponentId::try_new("ffffffff-ffff-4fff-bfff-ffffffffffff")?;
    for (name, expected) in states {
        assert_eq!(state(&core, name).await?, expected, "{name}");
        name_is_taken(name, core.add_source(name, source()).await);
        name_is_taken(name, core.add_reaction(name, Entry::kind(REACTION)).await);
        let owner = declared_id(&core, name)?;
        if name == "orders" {
            // Its ID under a second name.
            let twice = format!(
                "version: 1
sources:
  orders: {{ id: {first}, kind: {SOURCE} }}
  other: {{ id: {first}, kind: {SOURCE} }}
"
            );
            let answer = core.apply(Request::merge(yaml(&twice)?)).await;
            owner_is_named(name, "sources.other.id", &owner, answer);
        } else {
            // The ID of `orders` with the name of another.
            let renamed =
                format!("version: 1\nsources: {{ {name}: {{ id: {first}, kind: {SOURCE} }} }}\n");
            let answer = core.apply(Request::merge(yaml(&renamed)?)).await;
            owner_is_named(name, &format!("sources.{name}"), &owner, answer);
        }
        // The one answer that says what the owner is: a second component of the name, by
        // operations.
        let mut desired = core.configuration()?.desired;
        let nodes = &mut desired.topology.components;
        let node = nodes.iter().find(|node| node.name.as_str() == name);
        let mut second = node.expect("the owner").clone();
        second.descriptor =
            ComponentDescriptor::try_new(last.clone(), second.descriptor.ports().to_vec())?;
        let ComponentConstruction::Factory(specification) = &mut second.construction else {
            anyhow::bail!("{name}: it is made from a definition");
        };
        specification.descriptor = second.descriptor.clone();
        nodes.push(second);
        let answer = apply_desired(&core, revision, name, desired).await;
        let DrasiError::Internal(error) = refused(name, answer) else {
            anyhow::bail!("{name}: the graph refuses it");
        };
        let Some(GraphError::DuplicateComponentName { existing }) = error.downcast_ref() else {
            anyhow::bail!("{name}: {error:?}");
        };
        assert_eq!((&existing.id, existing.name.as_str()), (&owner, name));
        let role = match name {
            "waiting" => ComponentRole::Reaction,
            _ => ComponentRole::Source,
        };
        assert_eq!(existing.role, role, "{name}");
        assert_eq!(core.configuration()?.revision, revision, "{name}");
        assert_eq!(state(&core, name).await?, expected, "{name}");
    }

    core.remove_component("orders").await?;
    settle(&core).await?;
    core.add_source("orders", source().auto_start(false))
        .await?;
    settle(&core).await?;
    let second = declared_id(&core, "orders")?;
    assert_ne!(
        first, second,
        "a name that is used again is another component"
    );
    let control = core.graph_control()?;
    assert!(control.component_handle_by_id(&first).is_err());
    assert_eq!(
        control.component_handle_by_name(&name("orders"))?.id(),
        &second
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// The names of the components, with their IDs.
fn owners(core: &DrasiLib) -> anyhow::Result<Vec<(String, ComponentId)>> {
    let components = core.configuration()?.desired.topology.components;
    let mut owners: Vec<_> = components
        .iter()
        .map(|node| (node.name.to_string(), node.descriptor.id().clone()))
        .collect();
    owners.sort();
    Ok(owners)
}

#[tokio::test]
async fn concurrent_add_and_rename_have_one_owner_per_name() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), "version: 1").await?;
    let (left, right) = tokio::join!(
        core.add_source("unique", Entry::kind(SOURCE)),
        core.add_reaction("unique", Entry::kind(REACTION)),
    );
    assert_ne!(left.is_ok(), right.is_ok());
    assert_eq!(owners(&core)?.len(), 1);
    core.remove_component("unique").await?;
    core.add_source("winner", Entry::kind(SOURCE)).await?;
    core.add_source("other", Entry::kind(SOURCE)).await?;
    settle(&core).await?;
    let winner = declared_id(&core, "winner")?;
    let other = declared_id(&core, "other")?;
    let with_the_id_of = |id: &ComponentId| {
        yaml(&format!(
            "version: 1\nsources: {{ claimed: {{ id: {id}, kind: {SOURCE} }} }}\n"
        ))
    };
    let (left, right) = tokio::join!(
        core.apply(Request::merge(with_the_id_of(&winner)?)),
        core.apply(Request::merge(with_the_id_of(&other)?)),
    );
    assert_ne!(left.is_ok(), right.is_ok());
    let (owner, unchanged) = if left.is_ok() {
        (winner, ("other".to_owned(), other))
    } else {
        (other, ("winner".to_owned(), winner))
    };
    settle(&core).await?;
    assert_eq!(owners(&core)?, [("claimed".to_owned(), owner), unchanged]);
    let desired = core
        .graph_control()?
        .desired_snapshot()
        .select(GraphSelection::All)?;
    desired.validate_structure()?;
    assert_eq!(desired.components.len(), 2);
    wait_status(&core, "claimed", LifecycleState::Running).await;
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
