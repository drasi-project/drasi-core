// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use drasi_lib::{
    computation::v1::{ComponentId, FactoryRegistry, ImplementationIdentity},
    config::ComponentReference,
    ComponentStatus, DrasiError, DrasiLib, DrasiLibBuilder, Query,
};

#[derive(Default)]
struct StartGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    starts: AtomicUsize,
}

struct GatedSource {
    descriptor: drasi_lib::computation::v1::ComponentDescriptor,
    gate: Arc<StartGate>,
}

#[async_trait]
impl drasi_lib::computation::v1::ComputationComponent for GatedSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &drasi_lib::computation::v1::ComponentDescriptor {
        &self.descriptor
    }
    async fn start(
        &mut self,
        _context: &drasi_lib::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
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
impl drasi_lib::computation::v1::EnvelopeSource for GatedSource {
    async fn next(&mut self) -> anyhow::Result<Option<drasi_lib::computation::v1::OutputEnvelope>> {
        std::future::pending().await
    }
}

/// A source named `name` whose start waits for `gate`.
async fn add_gated_source(
    core: &DrasiLib,
    name: &str,
    gate: Arc<StartGate>,
) -> anyhow::Result<drasi_lib::computation::v1::ComponentHandle> {
    use drasi_lib::computation::v1::{
        ComponentAddition, ComponentDescriptor, ComponentSemanticKind, ConstructedComponent,
        GraphChangeCodec, PipeRequirements, PortDescriptor, PortDirection, PortId, StreamId,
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
        )?
        .with_semantic_kind(ComponentSemanticKind::Source),
        gate,
    };
    Ok(core
        .add_computation_component(
            ComponentAddition::new(
                drasi_lib::ComponentName::try_new(name)?,
                ConstructedComponent::source(Box::new(source)),
            )
            .auto_start(false)
            .bind_stream(port, stream),
        )
        .await?)
}

async fn add_source(
    core: &DrasiLib,
    name: &drasi_core_types::ComponentName,
) -> anyhow::Result<drasi_lib::computation::v1::ComponentHandle> {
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
    drasi_lib::computation::v1::ComponentBatch,
    drasi_lib::application::ApplicationSourceHandle,
) {
    use drasi_lib::computation::v1::{ComponentBatch, ComponentId, LifecyclePolicy, StreamId};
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
    DrasiLib::builder().with_query_factory(query_support::query_factory())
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

    let ordinary = add_source(
        &core,
        &drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name"),
    )
    .await?;
    ordinary.wait_created().await?;
    let uuid_looking_name = ordinary.id().to_string();
    let uuid_looking_name =
        drasi_core_types::ComponentName::try_new(uuid_looking_name).expect("UUID-shaped name");
    let uuid_named = add_source(&core, &uuid_looking_name).await?;
    uuid_named.wait_created().await?;

    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Added
    );
    core.start_source_by_name(&uuid_looking_name).await?;
    uuid_named.wait_started().await?;
    assert_eq!(
        core.get_source_status_by_id(uuid_named.id()).await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_source_status_by_id(ordinary.id()).await?,
        ComponentStatus::Added
    );

    core.start_source_by_id(ordinary.id()).await?;
    ordinary.wait_started().await?;
    assert_eq!(
        core.get_source_info_by_name(
            &drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name")
        )
        .await?
        .name,
        drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name")
    );
    assert_eq!(
        core.get_source_info_by_id(uuid_named.id()).await?.name,
        uuid_looking_name
    );
    assert!(core
        .get_source_schema_by_name(
            &drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name")
        )
        .await?
        .is_none());
    assert!(core
        .get_source_schema_by_id(uuid_named.id())
        .await?
        .is_none());
    drop(
        core.get_source_events_by_name(
            &drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name"),
        )
        .await?,
    );
    drop(core.get_source_events_by_id(uuid_named.id()).await?);
    drop(
        core.subscribe_source_logs_by_name(
            &drasi_core_types::ComponentName::try_new("ordinary").expect("fixture component name"),
        )
        .await?,
    );
    drop(core.subscribe_source_events_by_id(uuid_named.id()).await?);

    let query = core
        .add_query_with_handle(
            Query::cypher(
                drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
            )
            .query("MATCH (n) RETURN n")
            .from_input_by_name(
                drasi_core_types::ComponentName::try_new("ordinary")
                    .expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .auto_start(false)
            .build()?,
        )
        .await?;
    query.wait_created().await?;
    let error = core
        .get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        DrasiError::ComponentNotFound {
            ref component_type,
            subject: drasi_lib::error::OperationSubject::Name(ref name),
        } if component_type == "source" && name == &drasi_lib::ComponentName::try_new("view").unwrap()
    ));

    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn query_reaction_and_graph_selectors_support_names_and_ids() -> anyhow::Result<()> {
    let query_config = Query::cypher(
        drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("input").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()?;
    let (input, _input) = graph_source("input", "00000000-0000-0000-0000-0000000006a1", false);
    let core = builder()
        .with_allow_external_component_ids(true)
        .with_components(input)
        .with_query(query_config)
        .build()
        .await?;
    let source = core.component_by_name(
        &drasi_core_types::ComponentName::try_new("input").expect("fixture component name"),
    )?;
    source.wait_created().await?;
    let query = core.component_by_name(
        &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
    )?;
    query.wait_created().await?;
    let (reaction, _output) =
        fixture_support::add_application_reaction(&core, "output", &["view"], false).await?;
    reaction.wait_created().await?;

    core.start().await?;
    core.start_source_by_name(
        &drasi_core_types::ComponentName::try_new("input").expect("fixture component name"),
    )
    .await?;
    source.wait_started().await?;
    core.start_query_by_id(query.id()).await?;
    query.wait_started().await?;
    core.start_reaction_by_name(
        &drasi_core_types::ComponentName::try_new("output").expect("fixture component name"),
    )
    .await?;
    reaction.wait_started().await?;

    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_query_status_by_id(query.id()).await?,
        ComponentStatus::Running
    );
    assert!(core
        .get_query_results_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
        )
        .await?
        .is_empty());
    assert!(core.get_query_results_by_id(query.id()).await?.is_empty());
    assert!(core
        .subscribe_query_results_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
        )
        .await?
        .snapshot
        .is_empty());
    assert_eq!(
        core.get_query_info_by_id(query.id()).await?.name,
        drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
    );
    assert_eq!(
        core.get_query_config_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
        )
        .await?
        .name,
        drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
    );
    drop(core.get_query_events_by_id(query.id()).await?);
    drop(
        core.subscribe_query_logs_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
        )
        .await?,
    );
    drop(core.subscribe_query_events_by_id(query.id()).await?);
    let _ = core
        .get_query_output_metrics_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
        )
        .await?;
    let _ = core.get_query_output_metrics_by_id(query.id()).await?;

    assert_eq!(
        core.get_reaction_status_by_id(reaction.id()).await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_reaction_info_by_name(
            &drasi_core_types::ComponentName::try_new("output").expect("fixture component name")
        )
        .await?
        .name,
        drasi_core_types::ComponentName::try_new("output").expect("fixture component name")
    );
    drop(
        core.get_reaction_events_by_name(
            &drasi_core_types::ComponentName::try_new("output").expect("fixture component name"),
        )
        .await?,
    );
    drop(core.subscribe_reaction_logs_by_id(reaction.id()).await?);
    drop(
        core.subscribe_reaction_events_by_name(
            &drasi_core_types::ComponentName::try_new("output").expect("fixture component name"),
        )
        .await?,
    );

    assert_eq!(
        core.get_dependencies_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name")
        )
        .await?
        .len(),
        1
    );
    assert_eq!(core.get_dependencies_by_id(query.id()).await?.len(), 1);
    assert_eq!(
        core.get_dependents_by_name(
            &drasi_core_types::ComponentName::try_new("input").expect("fixture component name")
        )
        .await?
        .len(),
        1
    );
    assert_eq!(core.get_dependents_by_id(source.id()).await?.len(), 1);
    assert!(core
        .can_remove_component_by_name(
            &drasi_core_types::ComponentName::try_new("input").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(core.can_remove_component_by_id(source.id()).await.is_err());

    core.stop_reaction_by_id(reaction.id()).await?;
    core.stop_query_by_name(
        &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
    )
    .await?;

    let mut update = core
        .get_query_config_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
        )
        .await?
        .into_authoring();
    // The query plugin accepts valid semantic updates; an unparsable one fails.
    update.query = "MATCH (n RETURN n AS first_update".into();
    let error = core
        .update_query_by_name(
            &drasi_core_types::ComponentName::try_new("view").expect("fixture component name"),
            update,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        error.classification(),
        DrasiError::OperationFailed {
            component_type,
            subject: drasi_lib::error::OperationSubject::Id(component_id),
            operation,
            ..
        } if component_type == "query"
            && component_id == query.id()
            && operation == "update"
    ));

    let mut update = core
        .get_query_config_by_id(query.id())
        .await?
        .into_authoring();
    // The query plugin accepts valid semantic updates; an unparsable one fails.
    update.query = "MATCH (n RETURN n AS second_update".into();
    let error = core
        .update_query_by_id(query.id(), update)
        .await
        .unwrap_err();
    assert!(matches!(
        error.classification(),
        DrasiError::OperationFailed {
            component_type,
            subject: drasi_lib::error::OperationSubject::Id(component_id),
            operation,
            ..
        } if component_type == "query"
            && component_id == query.id()
            && operation == "update"
    ));

    core.remove_reaction_by_name(
        &drasi_core_types::ComponentName::try_new("output").expect("fixture component name"),
        false,
    )
    .await?;
    core.remove_query_by_id(query.id()).await?;
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("input").expect("fixture component name"),
        false,
    )
    .await?;
    core.shutdown().await?;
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
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name"),
        )?
        .id()
        .clone();

    let admitted_core = core.clone();
    let admitted = tokio::spawn(async move {
        admitted_core
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("reused")
                    .expect("fixture component name"),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered.notified()).await?;
    assert_eq!(gate.starts.load(Ordering::SeqCst), 1);

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        core.rename_component_by_id(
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
    assert_eq!(
        core.get_source_status_by_id(replacement.id()).await?,
        ComponentStatus::Added
    );

    gate.release.notify_one();
    admitted.await??;
    original.wait_started().await?;
    assert_eq!(gate.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        core.get_source_status_by_id(&resolved).await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_source_status_by_id(replacement.id()).await?,
        ComponentStatus::Added
    );

    core.start_source_by_name(
        &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name"),
    )
    .await?;
    replacement.wait_started().await?;
    assert_eq!(
        core.get_source_status_by_id(replacement.id()).await?,
        ComponentStatus::Running
    );

    core.remove_source_by_id(&resolved, false).await?;
    assert!(core.stop_source_by_id(&resolved).await.is_err());
    assert_eq!(
        core.component_by_name(
            &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name")
        )?
        .id(),
        replacement.id()
    );
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );

    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("reused").expect("fixture component name"),
        false,
    )
    .await?;
    core.shutdown().await?;
    Ok(())
}
