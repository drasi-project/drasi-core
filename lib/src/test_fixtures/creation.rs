// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{
    config::{ComponentId, ComponentName, ComponentReference},
    graph::ComponentHandle,
    DrasiLib, DrasiLibBuilder,
};
use std::collections::HashMap;

/// A test-built graph component with a caller-chosen ID, added by name.
pub(crate) trait ComponentFixture: Send + 'static {
    /// The component as a one-member batch, for builder declaration.
    fn batch(self) -> crate::graph::ComponentBatch;
    /// The component as a run-time addition.
    fn addition(self) -> crate::graph::ComponentAddition;
}

/// Graph-application input that a query can read through its graph output port.
pub(crate) fn application_source(
    name: &str,
) -> (
    crate::graph::ComponentBatch,
    ComponentId,
    crate::application::ApplicationSourceHandle,
) {
    use crate::graph::{ComponentBatch, StreamId};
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
    /// Declare a [`ComponentFixture`]; preconstructed components need external IDs.
    fn with_component_fixture(self, fixture: impl ComponentFixture) -> Self;
    /// Build the instance and declare `queries` in it with
    /// [`DrasiLib::add_continuous_model`].
    async fn build_with_queries(
        self,
        queries: impl IntoIterator<Item = crate::config::QueryConfig>,
    ) -> crate::Result<DrasiLib>;
}

impl BuilderFixtures for DrasiLibBuilder {
    fn with_component_fixture(self, fixture: impl ComponentFixture) -> Self {
        self.with_allow_external_component_ids(true)
            .with_components(fixture.batch())
    }

    async fn build_with_queries(
        self,
        queries: impl IntoIterator<Item = crate::config::QueryConfig>,
    ) -> crate::Result<DrasiLib> {
        let core = self.build().await?;
        for query in queries {
            core.add_continuous_model(query).await?;
        }
        Ok(core)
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
}

/// A query's output as an application reaction receives it.
pub(crate) struct QueryOutput(tokio::sync::mpsc::Receiver<crate::graph::InputEnvelope>);

impl QueryOutput {
    /// The next result the query published.
    pub(crate) async fn recv(
        &mut self,
    ) -> anyhow::Result<std::sync::Arc<crate::channels::QueryResult>> {
        let input = self
            .0
            .recv()
            .await
            .ok_or_else(|| anyhow::anyhow!("the query output reaction closed"))?;
        Ok(std::sync::Arc::new(
            crate::graph::QueryChangeCodec::to_query_result(&input.envelope)?,
        ))
    }
}

pub(crate) trait CoreFixtures {
    /// Add a started application reaction `<query>-output` that receives
    /// the output of the query named `query`.
    async fn query_output(&self, query: &str) -> anyhow::Result<QueryOutput>;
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
    async fn add_application_reaction(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
    ) -> crate::Result<(
        ComponentHandle,
        tokio::sync::mpsc::Receiver<crate::graph::InputEnvelope>,
    )>;
    /// Add `reaction`, whose input port is `input`, reading the outputs of `queries`.
    async fn add_graph_reaction(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
        reaction: Box<dyn crate::graph::EnvelopeReaction>,
        input: crate::graph::Endpoint,
    ) -> crate::Result<ComponentHandle>;
    /// Remove the referenced source, erasing what it holds, and add
    /// `fixture` in its place.
    async fn replace_component_fixture(
        &self,
        reference: ComponentReference,
        fixture: impl ComponentFixture,
    ) -> crate::Result<ComponentHandle>;
}

impl CoreFixtures for DrasiLib {
    async fn query_output(&self, query: &str) -> anyhow::Result<QueryOutput> {
        let (handle, receiver) = self
            .add_application_reaction(&format!("{query}-output"), &[query], true)
            .await?;
        handle.wait_started().await?;
        Ok(QueryOutput(receiver))
    }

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
        self.add_component(fixture.addition()).await
    }

    async fn add_application_reaction(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
    ) -> crate::Result<(
        ComponentHandle,
        tokio::sync::mpsc::Receiver<crate::graph::InputEnvelope>,
    )> {
        let (reaction, receiver) = crate::application::ApplicationReaction::channel(
            ComponentId::generate(),
            crate::graph::QueryChangeCodec::schema()
                .descriptor()
                .clone(),
            std::num::NonZeroUsize::new(64).expect("reaction capacity"),
        )
        .expect("application reaction");
        let reaction = reaction.with_properties(HashMap::new());
        let input = reaction.input();
        let handle = self
            .add_graph_reaction(name, queries, auto_start, Box::new(reaction), input)
            .await?;
        Ok((handle, receiver))
    }

    async fn add_graph_reaction(
        &self,
        name: &str,
        queries: &[&str],
        auto_start: bool,
        reaction: Box<dyn crate::graph::EnvelopeReaction>,
        input: crate::graph::Endpoint,
    ) -> crate::Result<ComponentHandle> {
        use crate::graph::{
            BoundedPipeConfig, ComponentBatch, EdgeDefinition, Endpoint, LifecyclePolicy, PortId,
        };
        let mut batch = ComponentBatch::builder()
            .lifecycle_policy(input.component.clone(), LifecyclePolicy { auto_start })
            .reaction(
                ComponentName::try_new(name).expect("fixture component name"),
                reaction,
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
        self.remove_source_by_id(&id).await?;
        self.add_component_fixture(fixture).await
    }
}

fn fixture_identity(core: &DrasiLib, reference: ComponentReference) -> crate::Result<ComponentId> {
    if let Some(id) = reference.as_id() {
        return Ok(id.clone());
    }
    let name = reference.as_name().expect("explicit name reference");
    Ok(core.component_by_name(name)?.id().clone())
}
