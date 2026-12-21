// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support as fixture_support;
use crate::support::query as query_support;
use crate::support::results;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use async_trait::async_trait;
use drasi_lib::{
    graph::{ComponentId, LifecycleState},
    management::Request,
    status::LogSelector,
    DrasiError, DrasiLib, DrasiLibBuilder, Query,
};

#[derive(Default)]
struct StartGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    starts: AtomicUsize,
}

struct GatedSource {
    descriptor: drasi_lib::graph::ComponentDescriptor,
    gate: Arc<StartGate>,
}

#[async_trait]
impl drasi_lib::graph::Component for GatedSource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &drasi_lib::graph::ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &drasi_lib::graph::StartContext) -> anyhow::Result<()> {
        self.gate.starts.fetch_add(1, Ordering::SeqCst);
        self.gate.entered.notify_one();
        self.gate.release.notified().await;
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    drasi_lib::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait]
impl drasi_lib::graph::Source for GatedSource {
    async fn next(&mut self) -> anyhow::Result<Option<drasi_lib::graph::OutputEnvelope>> {
        std::future::pending().await
    }
}

/// A source named `name` whose start waits for `gate`.
async fn add_gated_source(
    core: &DrasiLib,
    name: &str,
    gate: Arc<StartGate>,
) -> anyhow::Result<drasi_lib::graph::ComponentHandle> {
    use drasi_lib::graph::{
        ComponentAddition, ComponentDescriptor, ConstructedComponent, GraphChangeCodec,
        PipeRequirements, PortDescriptor, PortDirection, PortId, StreamId,
    };
    let id = ComponentId::generate();
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let port = PortId::try_new("out")?;
    let source = GatedSource {
        descriptor: ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::new(
                port.clone(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        gate,
    };
    fixture_support::add_component(
        core,
        ComponentAddition::new(
            drasi_lib::ComponentName::try_new(name)?,
            ConstructedComponent::source(Box::new(source)),
        )
        .auto_start(false)
        .bind_stream(port, stream),
    )
    .await
}

async fn add_source(
    core: &DrasiLib,
    name: &drasi_core_types::ComponentName,
) -> anyhow::Result<drasi_lib::graph::ComponentHandle> {
    Ok(
        fixture_support::add_application_source(core, name.as_str(), false)
            .await?
            .0,
    )
}

/// A built-in application source named `name`, ready to add to an instance.
fn graph_source(
    name: &str,
    id: &str,
    auto_start: bool,
) -> (
    drasi_lib::graph::ComponentBatch,
    drasi_lib::application::ApplicationSourceHandle,
) {
    use drasi_lib::graph::{ComponentBatch, ComponentId, LifecyclePolicy, StreamId};
    let id = ComponentId::try_new(id).expect("fixture UUID");
    let stream = StreamId::try_new(format!("{id}/out")).expect("source stream");
    let (source, handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id.clone(),
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )
    .expect("application source");
    let output = source.output();
    let batch = ComponentBatch::builder()
        .source(
            drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(output, stream)
        .lifecycle_policy(id, LifecyclePolicy { auto_start })
        .build()
        .expect("source batch");
    (batch, handle)
}

fn builder() -> DrasiLibBuilder {
    query_support::builder()
}

async fn core() -> anyhow::Result<DrasiLib> {
    Ok(builder()
        .with_allow_external_component_ids(true)
        .build()
        .await?)
}

#[tokio::test]
async fn exact_names_include_uuid_looking_text_and_ids_are_explicit() -> anyhow::Result<()> {
    let core = core().await?;
    core.start().await?;

    let plain = add_source(
        &core,
        &drasi_core_types::ComponentName::try_new("plain").expect("fixture component name"),
    )
    .await?;
    plain.wait_created().await?;
    let uuid_looking_name = plain.id().to_string();
    let uuid_looking_name =
        drasi_core_types::ComponentName::try_new(uuid_looking_name).expect("UUID-shaped name");
    let uuid_named = add_source(&core, &uuid_looking_name).await?;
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
    assert!(core.component_schema("plain").await?.is_none());
    assert!(core
        .component_schema(uuid_looking_name.as_str())
        .await?
        .is_none());
    drop(core.logs(LogSelector::Component("plain".into())).await?);

    let added = core
        .add_continuous_model(
            "view",
            Query::cypher("MATCH (n) RETURN n")
                .input("plain")
                .bootstrap(false)
                .auto_start(false),
        )
        .await?;
    let query = fixture_support::settled_handle(&core, added.revision(), "view").await?;
    query.wait_created().await?;
    let error = core.component("absent").await.unwrap_err();
    assert!(matches!(error, DrasiError::NotFound { ref name } if name == "absent"));

    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn query_reaction_and_graph_selectors_support_names_and_ids() -> anyhow::Result<()> {
    let (input, _input) = graph_source("input", "00000000-0000-0000-0000-0000000006a1", false);
    let core = builder()
        .with_allow_external_component_ids(true)
        .with_components(input)
        .build()
        .await?;
    let added = core
        .add_continuous_model(
            "view",
            Query::cypher("MATCH (n) RETURN n")
                .input("input")
                .bootstrap(false)
                .auto_start(false),
        )
        .await?;
    let source = core.graph_control().unwrap().component_handle_by_name(
        &drasi_core_types::ComponentName::try_new("input").expect("fixture component name"),
    )?;
    source.wait_created().await?;
    let query = fixture_support::settled_handle(&core, added.revision(), "view").await?;
    query.wait_created().await?;
    let (reaction, _output) =
        fixture_support::add_application_reaction(&core, "output", &["view"], false).await?;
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
    assert!(results::snapshot(&core, "view").await?.is_empty());
    assert_eq!(view.name, "view");
    assert_eq!(
        core.component_entry("view")?.0,
        drasi_lib::definition::RoleSection::ContinuousModels
    );
    drop(core.logs(LogSelector::Component("view".into())).await?);
    let _ = core.component_metrics("view").await?;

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

    // The query plugin accepts valid semantic updates; an unparsable one fails.
    let error = core
        .update_component("view", |entry| {
            entry.setting("query", "MATCH (n RETURN n AS first_update")
        })
        .await
        .unwrap_err();
    // A definition the plugin refuses is refused at the query's entry.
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
    let core = core().await?;
    core.start().await?;

    let gate = Arc::new(StartGate::default());
    let original = add_gated_source(&core, "reused", gate.clone()).await?;
    original.wait_created().await?;
    let resolved = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name"),
        )?
        .id()
        .clone();

    let admitted_core = core.clone();
    let admitted = tokio::spawn(async move { admitted_core.start_component("reused").await });
    tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered.notified()).await?;
    assert_eq!(gate.starts.load(Ordering::SeqCst), 1);

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        core.graph_control().unwrap().rename_component(
            original.id(),
            drasi_core_types::ComponentName::try_new("renamed").expect("fixture component name"),
        ),
    )
    .await??;
    let replacement = add_source(
        &core,
        &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name"),
    )
    .await?;
    replacement.wait_created().await?;
    assert_ne!(replacement.id(), &resolved);
    let reused = core.component("reused").await?;
    assert_eq!(&reused.id, replacement.id());
    assert_eq!(reused.state, LifecycleState::Stopped);

    gate.release.notify_one();
    admitted.await??;
    original.wait_started().await?;
    assert_eq!(gate.starts.load(Ordering::SeqCst), 1);
    let renamed = core.component("renamed").await?;
    assert_eq!(renamed.id, resolved);
    assert_eq!(renamed.state, LifecycleState::Running);
    assert_eq!(
        core.component("reused").await?.state,
        LifecycleState::Stopped
    );

    core.start_component("reused").await?;
    replacement.wait_started().await?;
    assert_eq!(
        core.component("reused").await?.state,
        LifecycleState::Running
    );

    crate::support::remove(&core, "renamed").await?;
    assert!(core.stop_component("renamed").await.is_err());
    assert_eq!(
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("reused")
                    .expect("fixture component name")
            )?
            .id(),
        replacement.id()
    );
    assert_eq!(
        core.component("reused").await?.state,
        LifecycleState::Running
    );

    crate::support::remove(&core, "reused").await?;
    core.shutdown().await.result?;
    Ok(())
}
