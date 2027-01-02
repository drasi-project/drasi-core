// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support::ExternalIds as _;
use crate::support::{self as fixture_support, query, REACTION, SOURCE};

use drasi_lib::{
    graph::LifecycleState, internals::ComponentHandle, management::Request, status::LogSelector,
    DrasiError, DrasiLib, DrasiLibBuilder, Entry, Query,
};
use drasi_scripted_components::{Hook, Scripts};

/// The scripted source `name`, which is not started.
async fn add_source(core: &DrasiLib, name: &str) -> anyhow::Result<ComponentHandle> {
    let source = Entry::kind(SOURCE).auto_start(false);
    let added = core.add_source(name, source).await?;
    fixture_support::settled_handle(core, added.revision, name).await
}

/// The scripted kinds and the real query.
fn builder(scripts: &Scripts) -> DrasiLibBuilder {
    query::builder().with_id(scripts.instance().as_str())
}

#[tokio::test]
async fn exact_names_include_uuid_looking_text_and_ids_are_explicit() -> anyhow::Result<()> {
    let core = builder(&Scripts::new()).build().await?;
    core.start().await?;

    let plain = add_source(&core, "plain").await?;
    plain.wait_created().await?;
    let uuid_looking_name = plain.id().to_string();
    let uuid_looking_name =
        drasi_core_types::ComponentName::try_new(uuid_looking_name).expect("UUID-shaped name");
    let uuid_named = add_source(&core, uuid_looking_name.as_str()).await?;
    uuid_named.wait_created().await?;

    assert_eq!(
        core.component("plain").await?.state,
        LifecycleState::Stopped
    );
    core.start_component(uuid_looking_name.as_str()).await?;
    uuid_named.wait_started().await?;
    let uuid_named_info = core.component(uuid_looking_name.as_str()).await?;
    assert_eq!(uuid_named_info.state, LifecycleState::Running);
    assert_eq!(&uuid_named_info.id, uuid_named.id());
    assert_eq!(
        core.component("plain").await?.state,
        LifecycleState::Stopped
    );

    core.start_component("plain").await?;
    plain.wait_started().await?;
    assert_eq!(core.component("plain").await?.name, "plain");
    assert_eq!(uuid_named_info.name, uuid_looking_name.as_str());
    assert!(core.component_schema("plain").await?.is_empty());
    assert!(core
        .component_schema(uuid_looking_name.as_str())
        .await?
        .is_empty());
    drop(core.logs(LogSelector::Component("plain".into())).await?);

    let added = core
        .add_continuous_model(
            "view",
            Query::cypher("MATCH (n) RETURN n")
                .input("plain")
                .bootstrap(drasi_lib::Bootstrap::None)
                .auto_start(false),
        )
        .await?;
    let query = fixture_support::settled_handle(&core, added.revision, "view").await?;
    query.wait_created().await?;
    let error = core.component("absent").await.unwrap_err();
    assert!(matches!(error, DrasiError::NotFound { ref name } if name == "absent"));

    core.shutdown().await.result?;
    Ok(())
}

const INPUT: &str = "00000000-0000-0000-0000-0000000006a1";

#[tokio::test]
async fn query_reaction_and_graph_selectors_support_names_and_ids() -> anyhow::Result<()> {
    let input = format!(
        "version: 1\nsources:\n  input: {{ id: {INPUT}, kind: {SOURCE}, autoStart: false }}"
    );
    let core = builder(&Scripts::new())
        .with_external_component_ids()
        .with_definition_yaml(input)
        .build()
        .await?;
    let added = core
        .add_continuous_model(
            "view",
            Query::cypher("MATCH (n) RETURN n")
                .input("input")
                .bootstrap(drasi_lib::Bootstrap::None)
                .auto_start(false),
        )
        .await?;
    let source = fixture_support::settled_handle(&core, added.revision, "input").await?;
    assert_eq!(source.id().to_string(), INPUT);
    source.wait_created().await?;
    let query = fixture_support::settled_handle(&core, added.revision, "view").await?;
    query.wait_created().await?;
    let output = Entry::kind(REACTION)
        .input("view")
        .bootstrap(drasi_lib::Bootstrap::None)
        .auto_start(false);
    let added = core.add_reaction("output", output).await?;
    let reaction = fixture_support::settled_handle(&core, added.revision, "output").await?;
    reaction.wait_created().await?;

    core.start().await?;
    core.start_component("input").await?;
    source.wait_started().await?;
    core.start_component("view").await?;
    query.wait_started().await?;
    core.start_component("output").await?;
    reaction.wait_started().await?;

    let view = core.component("view").await?;
    assert_eq!(view.state, LifecycleState::Running);
    assert_eq!(&view.id, query.id());
    assert_eq!(view.name, "view");
    assert_eq!(
        core.component_entry("view")?.0,
        drasi_lib::definition::RoleSection::ContinuousModels
    );
    drop(core.logs(LogSelector::Component("view".into())).await?);

    let output = core.component("output").await?;
    assert_eq!(output.state, LifecycleState::Running);
    assert_eq!(&output.id, reaction.id());
    assert_eq!(output.name, "output");
    drop(core.logs(LogSelector::Component("output".into())).await?);

    assert_eq!(view.dependencies, vec![source.id().clone()]);
    assert_eq!(
        core.component("input").await?.dependents,
        vec![query.id().clone()]
    );
    // A removal is never refused for what a reader requires
    // (`graph_topology.qnt`, T3): the query would wait for `input`.
    let preview = core.preview(Request::removal("input")).await?;
    assert!(
        preview.findings.will_wait.iter().any(
            |cause| cause.component == "input" && cause.holds_back.contains(&"view".to_owned())
        ),
        "{:?}",
        preview.findings
    );

    core.stop_component("output").await?;
    core.stop_component("view").await?;

    // A query without a text is refused.
    let error = core
        .update_component("view", |entry| entry.setting("query", ""))
        .await
        .unwrap_err();
    // A definition the kind refuses is refused at the query's entry.
    let DrasiError::Refused(refused) = &error else {
        panic!("a refused update: {error:#}");
    };
    assert!(
        refused
            .issues
            .iter()
            .any(|issue| issue.location.starts_with("continuousModels.view")),
        "{error:#}"
    );

    crate::support::remove(&core, "output").await?;
    crate::support::remove(&core, "view").await?;
    crate::support::remove(&core, "input").await?;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolved_identity_survives_rename_and_name_reuse() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts).build().await?;
    core.start().await?;

    let script = scripts.script("reused");
    let gate = script.hold(Hook::Start);
    let original = add_source(&core, "reused").await?;
    original.wait_created().await?;
    let resolved = core.component("reused").await?.id;

    let admitted_core = core.clone();
    let admitted = tokio::spawn(async move { admitted_core.start_component("reused").await });
    gate.entered().await.map_err(anyhow::Error::msg)?;
    assert_eq!(script.count(Hook::Start), 1);

    // The entry with its id under another name: the same component.
    let (section, entry) = core.component_entry("reused")?;
    assert_eq!(entry.id.as_ref(), Some(&resolved));
    let renamed = fixture_support::one_entry(section, "renamed", entry);
    let renamed = core.apply(Request::merge(renamed));
    tokio::time::timeout(std::time::Duration::from_secs(5), renamed).await??;
    // The graph has work as long as the start waits, so this waits for the state and
    // not for the end of the change.
    let source = Entry::kind(SOURCE).auto_start(false);
    core.add_source("reused", source).await?;
    let created = &[LifecycleState::Stopped];
    let limit = std::time::Duration::from_secs(5);
    fixture_support::wait_state(&core, "reused", created, limit).await?;
    let replacement = core.component("reused").await?.id;
    assert_ne!(replacement, resolved);
    assert_eq!(replacement, fixture_support::declared_id(&core, "reused")?);

    gate.release();
    admitted.await??;
    original.wait_started().await?;
    assert_eq!(script.count(Hook::Start), 1);
    let renamed = core.component("renamed").await?;
    assert_eq!(renamed.id, resolved);
    assert_eq!(renamed.state, LifecycleState::Running);
    assert_eq!(
        core.component("reused").await?.state,
        LifecycleState::Stopped
    );

    core.start_component("reused").await?;
    fixture_support::wait_status(&core, "reused", LifecycleState::Running).await;
    assert_eq!(
        core.component("reused").await?.state,
        LifecycleState::Running
    );

    crate::support::remove(&core, "renamed").await?;
    assert!(core.stop_component("renamed").await.is_err());
    assert_eq!(core.component("reused").await?.id, replacement);
    assert_eq!(
        core.component("reused").await?.state,
        LifecycleState::Running
    );

    crate::support::remove(&core, "reused").await?;
    core.shutdown().await.result?;
    Ok(())
}
