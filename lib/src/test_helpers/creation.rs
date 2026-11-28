// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{
    computation::v1::ComponentHandle,
    config::{ComponentId, ComponentName, ComponentReference},
    DrasiLib, DrasiLibBuilder, Reaction, Source,
};
use std::collections::HashMap;

pub(crate) struct SourceFixture<S> {
    name: ComponentName,
    auto_start: bool,
    create: Box<dyn FnOnce(ComponentId) -> anyhow::Result<S> + Send>,
}

impl<S> SourceFixture<S> {
    pub(crate) fn new(
        name: ComponentName,
        auto_start: bool,
        create: impl FnOnce(ComponentId) -> anyhow::Result<S> + Send + 'static,
    ) -> Self {
        Self {
            name,
            auto_start,
            create: Box::new(create),
        }
    }

    pub(crate) fn auto_start(&self) -> bool {
        self.auto_start
    }

    pub(crate) fn name(&self) -> &ComponentName {
        &self.name
    }

    pub(crate) fn map(mut self, map: impl FnOnce(S) -> S + Send + 'static) -> Self
    where
        S: 'static,
    {
        let create = self.create;
        self.create = Box::new(move |id| create(id).map(map));
        self
    }
}

pub(crate) struct ReactionFixture<R> {
    name: ComponentName,
    inputs: Vec<ComponentReference>,
    auto_start: bool,
    create: Box<dyn FnOnce(ComponentId, Vec<ComponentId>) -> anyhow::Result<R> + Send>,
}

impl<R> ReactionFixture<R> {
    pub(crate) fn new(
        name: ComponentName,
        inputs: Vec<ComponentReference>,
        auto_start: bool,
        create: impl FnOnce(ComponentId, Vec<ComponentId>) -> anyhow::Result<R> + Send + 'static,
    ) -> Self {
        Self {
            name,
            inputs,
            auto_start,
            create: Box::new(create),
        }
    }
    pub(crate) fn auto_start(&self) -> bool {
        self.auto_start
    }
}

/// A test-built graph component with a caller-chosen ID, added by name.
pub(crate) trait ComponentFixture: Send + 'static {
    /// The component as a one-member batch, for builder declaration.
    fn batch(self) -> crate::computation::v1::ComponentBatch;
    /// The component as a run-time addition.
    fn addition(self) -> crate::computation::v1::ComponentAddition;
}

/// Graph-native application input that a query can read through its graph output port.
pub(crate) fn application_source(
    name: &str,
) -> (
    crate::computation::v1::ComponentBatch,
    ComponentId,
    crate::application::ApplicationSourceHandle,
) {
    use crate::computation::v1::{ComponentBatch, StreamId};
    let id = ComponentId::generate();
    let stream = StreamId::try_new(format!("{id}/out")).expect("application source stream");
    let (source, handle) = crate::application::ApplicationSource::channel(
        "drasi-lib-unit-test",
        ComponentBatch::GRAPH_ID,
        id.clone(),
        stream.clone(),
        std::num::NonZeroUsize::new(1024).expect("application source capacity"),
    )
    .expect("application source");
    let output = source.output();
    let batch = ComponentBatch::builder()
        .source(
            ComponentName::try_new(name).expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(output, stream)
        .build()
        .expect("application source batch");
    graph_sources()
        .lock()
        .expect("graph source registry")
        .insert(id.clone(), handle.clone());
    (batch, id, handle)
}

fn graph_sources(
) -> &'static std::sync::Mutex<HashMap<ComponentId, crate::application::ApplicationSourceHandle>> {
    static SOURCES: std::sync::OnceLock<
        std::sync::Mutex<HashMap<ComponentId, crate::application::ApplicationSourceHandle>>,
    > = std::sync::OnceLock::new();
    SOURCES.get_or_init(Default::default)
}

/// The input handle of an [`application_source`] created by these fixtures.
pub(crate) fn graph_source_handle(
    id: &ComponentId,
) -> Option<crate::application::ApplicationSourceHandle> {
    graph_sources()
        .lock()
        .expect("graph source registry")
        .get(id)
        .cloned()
}

pub(crate) trait BuilderFixtures {
    fn with_source_fixture<S: Source + 'static>(self, fixture: SourceFixture<S>) -> Self;
    /// Declare an [`application_source`]; preconstructed components need external IDs.
    fn with_application_source(
        self,
        name: &str,
    ) -> (Self, crate::application::ApplicationSourceHandle)
    where
        Self: Sized;
    /// Like `with_application_source`; the handle is available from [`graph_source_handle`].
    fn with_graph_source(self, name: &str) -> Self
    where
        Self: Sized,
    {
        self.with_application_source(name).0
    }
    fn with_reaction_fixture<R: Reaction + 'static>(self, fixture: ReactionFixture<R>) -> Self;
    /// Declare a [`ComponentFixture`]; preconstructed components need external IDs.
    fn with_component_fixture(self, fixture: impl ComponentFixture) -> Self;
}

impl BuilderFixtures for DrasiLibBuilder {
    fn with_component_fixture(self, fixture: impl ComponentFixture) -> Self {
        self.with_allow_external_component_ids(true)
            .with_components(fixture.batch())
    }

    fn with_application_source(
        self,
        name: &str,
    ) -> (Self, crate::application::ApplicationSourceHandle) {
        let (batch, _, handle) = application_source(name);
        (
            self.with_allow_external_component_ids(true)
                .with_components(batch),
            handle,
        )
    }

    fn with_source_fixture<S: Source + 'static>(self, fixture: SourceFixture<S>) -> Self {
        let auto_start = fixture.auto_start();
        self.with_source_factory(fixture.name, auto_start, fixture.create)
    }

    fn with_reaction_fixture<R: Reaction + 'static>(self, fixture: ReactionFixture<R>) -> Self {
        self.with_reaction_inputs_factory(
            fixture.name,
            fixture.inputs,
            fixture.auto_start,
            fixture.create,
        )
    }
}

pub(crate) trait CoreFixtures {
    /// Add an [`application_source`]; the instance must permit external IDs.
    async fn add_application_source(
        &self,
        name: &str,
    ) -> crate::Result<crate::application::ApplicationSourceHandle>;
    /// Like `add_application_source`, returning the graph component handle.
    async fn add_graph_source(&self, name: &str) -> crate::Result<ComponentHandle>;
    /// Add a [`ComponentFixture`]; the instance must permit external IDs.
    async fn add_component_fixture(
        &self,
        fixture: impl ComponentFixture,
    ) -> crate::Result<ComponentHandle>;
    /// Add a built-in application reaction named `name` reading the outputs of
    /// `queries`; the instance must permit external IDs.
    async fn add_graph_reaction(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
    ) -> crate::Result<(
        ComponentHandle,
        tokio::sync::mpsc::Receiver<crate::computation::v1::InputEnvelope>,
    )>;
    /// Add `sink`, whose input port is `input`, reading the outputs of `queries`.
    async fn add_graph_sink(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
        sink: Box<dyn crate::computation::v1::EnvelopeSink>,
        input: crate::computation::v1::Endpoint,
    ) -> crate::Result<ComponentHandle>;
    /// Remove the referenced source and add `fixture` in its place.
    async fn replace_component_fixture(
        &self,
        reference: ComponentReference,
        fixture: impl ComponentFixture,
    ) -> crate::Result<ComponentHandle>;
    async fn add_source_fixture<S: Source + 'static>(
        &self,
        fixture: SourceFixture<S>,
    ) -> crate::Result<()>;
    async fn add_source_fixture_with_handle<S: Source + 'static>(
        &self,
        fixture: SourceFixture<S>,
    ) -> crate::Result<ComponentHandle>;
    async fn add_reaction_fixture<R: Reaction + 'static>(
        &self,
        fixture: ReactionFixture<R>,
    ) -> crate::Result<()>;
    async fn add_reaction_fixture_with_handle<R: Reaction + 'static>(
        &self,
        fixture: ReactionFixture<R>,
    ) -> crate::Result<ComponentHandle>;
}

impl CoreFixtures for DrasiLib {
    async fn add_application_source(
        &self,
        name: &str,
    ) -> crate::Result<crate::application::ApplicationSourceHandle> {
        let (batch, _, handle) = application_source(name);
        self.add_components(batch).await?;
        Ok(handle)
    }

    async fn add_graph_source(&self, name: &str) -> crate::Result<ComponentHandle> {
        let handle = self.add_application_source(name).await?;
        self.component_by_id(handle.source_id())
    }

    async fn add_component_fixture(
        &self,
        fixture: impl ComponentFixture,
    ) -> crate::Result<ComponentHandle> {
        self.add_computation_component(fixture.addition()).await
    }

    async fn add_graph_reaction(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
    ) -> crate::Result<(
        ComponentHandle,
        tokio::sync::mpsc::Receiver<crate::computation::v1::InputEnvelope>,
    )> {
        let (reaction, receiver) = crate::application::ApplicationReaction::channel(
            ComponentId::generate(),
            crate::computation::v1::QueryChangeCodec::schema()
                .descriptor()
                .clone(),
            std::num::NonZeroUsize::new(64).expect("reaction capacity"),
        )
        .expect("application reaction");
        let reaction = reaction.with_properties(HashMap::new());
        let input = reaction.input();
        let handle = self
            .add_graph_sink(name, queries, auto_start, Box::new(reaction), input)
            .await?;
        Ok((handle, receiver))
    }

    async fn add_graph_sink(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
        sink: Box<dyn crate::computation::v1::EnvelopeSink>,
        input: crate::computation::v1::Endpoint,
    ) -> crate::Result<ComponentHandle> {
        use crate::computation::v1::{
            BoundedPipeConfig, ComponentBatch, EdgeDefinition, Endpoint, LifecyclePolicy, PortId,
        };
        let mut batch = ComponentBatch::builder()
            .lifecycle_policy(input.component.clone(), LifecyclePolicy { auto_start })
            .sink(
                ComponentName::try_new(name).expect("fixture component name"),
                sink,
            );
        for query in queries {
            let query =
                self.component_by_name(&ComponentName::try_new(*query).expect("query name"))?;
            batch = batch.connect(
                EdgeDefinition::new(
                    Endpoint::new(query.id().clone(), PortId::try_new("out").expect("port")),
                    input.clone(),
                ),
                Box::new(BoundedPipeConfig { capacity: 64 }),
            );
        }
        self.add_components(batch.build().expect("reaction batch"))
            .await?;
        self.reconcile_desired_state().await?;
        self.component_by_name(&ComponentName::try_new(name).expect("fixture component name"))
    }

    async fn replace_component_fixture(
        &self,
        reference: ComponentReference,
        fixture: impl ComponentFixture,
    ) -> crate::Result<ComponentHandle> {
        let id = fixture_identity(self, reference)?;
        self.remove_source_by_id(&id, false).await?;
        self.add_component_fixture(fixture).await
    }

    async fn add_source_fixture<S: Source + 'static>(
        &self,
        fixture: SourceFixture<S>,
    ) -> crate::Result<()> {
        self.add_source_fixture_with_handle(fixture)
            .await
            .map(|_| ())
    }

    async fn add_source_fixture_with_handle<S: Source + 'static>(
        &self,
        fixture: SourceFixture<S>,
    ) -> crate::Result<ComponentHandle> {
        let auto_start = fixture.auto_start();
        self.create_source(fixture.name, auto_start, fixture.create)
            .await
    }

    async fn add_reaction_fixture<R: Reaction + 'static>(
        &self,
        fixture: ReactionFixture<R>,
    ) -> crate::Result<()> {
        self.add_reaction_fixture_with_handle(fixture)
            .await
            .map(|_| ())
    }

    async fn add_reaction_fixture_with_handle<R: Reaction + 'static>(
        &self,
        fixture: ReactionFixture<R>,
    ) -> crate::Result<ComponentHandle> {
        self.create_reaction_with_inputs(
            fixture.name,
            fixture.inputs,
            fixture.auto_start,
            fixture.create,
        )
        .await
    }
}

fn fixture_identity(core: &DrasiLib, reference: ComponentReference) -> crate::Result<ComponentId> {
    if let Some(id) = reference.as_id() {
        return Ok(id.clone());
    }
    let name = reference.as_name().expect("explicit name reference");
    Ok(core.component_by_name(name)?.id().clone())
}
