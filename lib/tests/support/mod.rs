// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared fixtures of DrasiLib's integration test programs. Each program
//! includes this module once as `crate::support`.

#![allow(dead_code)]

pub mod computation;
pub mod feed;
pub mod graph_run;
pub mod lifecycle_contexts;
pub mod metrics;
pub mod persistent_faults;
pub mod pipe_profiles;
pub mod query;
pub mod runtime;

use drasi_lib::{
    computation::v1::{
        ComponentBatchBuilder, ComponentFactory, ComponentSpecification, ComputationGraphBuilder,
        ComputationService, EnvelopeSink, EnvelopeSource, Transformer,
    },
    config::{ComponentId, ComponentName},
    DrasiLib,
};
use std::sync::atomic::{AtomicU64, Ordering};

/// The libtest name of test function `name` declared in the module whose
/// `module_path!()` is `module_path`, for tests that run one test of their own
/// program in a child process (`--exact`).
pub fn test_name(module_path: &str, name: &str) -> String {
    match module_path.split_once("::") {
        Some((_, module)) => format!("{module}::{name}"),
        None => name.to_owned(),
    }
}

/// Stable fixture UUID selected independently of the component's name.
pub fn component_id(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

/// Allocate an independent name for cases that do not exercise name selection.
pub fn component_name() -> ComponentName {
    static NEXT_NAME: AtomicU64 = AtomicU64::new(1);
    ComponentName::try_new(format!(
        "fixture-{}",
        NEXT_NAME.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("valid fixture component name")
}

/// Adds low-level test components whose editable names are irrelevant to the
/// assertion. Tests that exercise naming must call the production builder
/// methods with an explicit `ComponentName` instead.
pub trait FixtureGraphBuilderExt: Sized {
    fn fixture_component(
        self,
        specification: ComponentSpecification,
        factory: std::sync::Arc<dyn ComponentFactory>,
    ) -> Self;
    fn fixture_source(self, source: Box<dyn EnvelopeSource>) -> Self;
    fn fixture_transformer(self, transformer: Box<dyn Transformer>) -> Self;
    fn fixture_sink(self, sink: Box<dyn EnvelopeSink>) -> Self;
    fn fixture_service(self, service: Box<dyn ComputationService>) -> Self;
}

impl FixtureGraphBuilderExt for ComputationGraphBuilder {
    fn fixture_component(
        self,
        specification: ComponentSpecification,
        factory: std::sync::Arc<dyn ComponentFactory>,
    ) -> Self {
        let name = component_name();
        self.component(name, specification, factory)
    }

    fn fixture_source(self, source: Box<dyn EnvelopeSource>) -> Self {
        let name = component_name();
        self.source(name, source)
    }

    fn fixture_transformer(self, transformer: Box<dyn Transformer>) -> Self {
        let name = component_name();
        self.transformer(name, transformer)
    }

    fn fixture_sink(self, sink: Box<dyn EnvelopeSink>) -> Self {
        let name = component_name();
        self.sink(name, sink)
    }

    fn fixture_service(self, service: Box<dyn ComputationService>) -> Self {
        let name = component_name();
        self.service(name, service)
    }
}

impl FixtureGraphBuilderExt for ComponentBatchBuilder {
    fn fixture_component(
        self,
        specification: ComponentSpecification,
        factory: std::sync::Arc<dyn ComponentFactory>,
    ) -> Self {
        let name = component_name();
        self.component(name, specification, factory)
    }

    fn fixture_source(self, source: Box<dyn EnvelopeSource>) -> Self {
        let name = component_name();
        self.source(name, source)
    }

    fn fixture_transformer(self, transformer: Box<dyn Transformer>) -> Self {
        let name = component_name();
        self.transformer(name, transformer)
    }

    fn fixture_sink(self, sink: Box<dyn EnvelopeSink>) -> Self {
        let name = component_name();
        self.sink(name, sink)
    }

    fn fixture_service(self, service: Box<dyn ComputationService>) -> Self {
        let name = component_name();
        self.service(name, service)
    }
}

/// Add a built-in [`ApplicationReaction`](drasi_lib::application::ApplicationReaction)
/// named `name` to a running or stopped instance and connect the output of
/// each query in `queries` to it. The instance must allow external IDs.
pub async fn add_application_reaction(
    core: &DrasiLib,
    name: &str,
    queries: &[&str],
    auto_start: bool,
) -> anyhow::Result<(
    drasi_lib::computation::v1::ComponentHandle,
    tokio::sync::mpsc::Receiver<drasi_lib::computation::v1::InputEnvelope>,
)> {
    use drasi_lib::computation::v1::{
        BoundedPipeConfig, ComponentBatch, EdgeDefinition, Endpoint, LifecyclePolicy, PortId,
        QueryChangeCodec,
    };
    let (reaction, receiver) = drasi_lib::application::ApplicationReaction::channel(
        ComponentId::generate(),
        QueryChangeCodec::schema().descriptor().clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let reaction = reaction.with_properties(Default::default());
    let input = reaction.input();
    let mut batch = ComponentBatch::builder()
        .lifecycle_policy(input.component.clone(), LifecyclePolicy { auto_start })
        .sink(ComponentName::try_new(name)?, Box::new(reaction));
    for query in queries {
        let query = core.component_by_name(&ComponentName::try_new(*query)?)?;
        batch = batch.connect(
            EdgeDefinition::new(
                Endpoint::new(query.id().clone(), PortId::try_new("out")?),
                input.clone(),
            ),
            Box::new(BoundedPipeConfig { capacity: 64 }),
        );
    }
    core.add_components(batch.build()?).await?;
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(status.converged(), "{status:?}");
    let component = core.component_by_name(&ComponentName::try_new(name)?)?;
    component.wait_created().await?;
    Ok((component, receiver))
}

/// Add a built-in [`ApplicationSource`](drasi_lib::application::ApplicationSource)
/// named `name` to an instance that allows external IDs.
pub async fn add_application_source(
    core: &DrasiLib,
    name: &str,
    auto_start: bool,
) -> anyhow::Result<(
    drasi_lib::computation::v1::ComponentHandle,
    drasi_lib::application::ApplicationSourceHandle,
)> {
    use drasi_lib::computation::v1::{
        ComponentAddition, ComponentBatch, ConstructedComponent, PortId, StreamId,
    };
    let id = ComponentId::generate();
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let (source, handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let component = core
        .add_computation_component(
            ComponentAddition::new(
                ComponentName::try_new(name)?,
                ConstructedComponent::source(Box::new(source)),
            )
            .auto_start(auto_start)
            .bind_stream(PortId::try_new("out")?, stream),
        )
        .await?;
    Ok((component, handle))
}
