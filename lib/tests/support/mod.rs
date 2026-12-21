// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared fixtures of DrasiLib's integration test programs. Each program
//! includes this module once as `crate::support`.

#![allow(dead_code)]

pub mod definition;
pub mod feed;
pub mod graph_fixtures;
pub mod graph_run;
pub mod metrics;
pub mod persistent_faults;
pub mod pipe_profiles;
pub mod query;
pub mod results;
pub mod runtime;
pub mod scripted;

use drasi_lib::{
    config::{ComponentId, ComponentName},
    definition::GraphDefinition,
    graph::{
        ComponentAddition, ComponentBatch, ComponentBatchBuilder, ComponentFactory,
        ComponentHandle, ComponentSpecification, ContinuousModel, GraphBuilder, Reaction, Service,
        Source,
    },
    management::Request,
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
    fn fixture_source(self, source: Box<dyn Source>) -> Self;
    fn fixture_model(self, model: Box<dyn ContinuousModel>) -> Self;
    fn fixture_reaction(self, reaction: Box<dyn Reaction>) -> Self;
    fn fixture_service(self, service: Box<dyn Service>) -> Self;
}

impl FixtureGraphBuilderExt for GraphBuilder {
    fn fixture_component(
        self,
        specification: ComponentSpecification,
        factory: std::sync::Arc<dyn ComponentFactory>,
    ) -> Self {
        let name = component_name();
        self.component(name, specification, factory)
    }

    fn fixture_source(self, source: Box<dyn Source>) -> Self {
        let name = component_name();
        self.source(name, source)
    }

    fn fixture_model(self, model: Box<dyn ContinuousModel>) -> Self {
        let name = component_name();
        self.continuous_model(name, model)
    }

    fn fixture_reaction(self, reaction: Box<dyn Reaction>) -> Self {
        let name = component_name();
        self.reaction(name, reaction)
    }

    fn fixture_service(self, service: Box<dyn Service>) -> Self {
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

    fn fixture_source(self, source: Box<dyn Source>) -> Self {
        let name = component_name();
        self.source(name, source)
    }

    fn fixture_model(self, model: Box<dyn ContinuousModel>) -> Self {
        let name = component_name();
        self.continuous_model(name, model)
    }

    fn fixture_reaction(self, reaction: Box<dyn Reaction>) -> Self {
        let name = component_name();
        self.reaction(name, reaction)
    }

    fn fixture_service(self, service: Box<dyn Service>) -> Self {
        let name = component_name();
        self.service(name, service)
    }
}

/// Replaces the instance's whole desired state with `desired` through the
/// kept graph-level interface: the operations that change the configuration
/// at `expected_revision` into `desired`
/// ([`drasi_lib::management::diff`]), applied with
/// [`DrasiLib::apply_operations`].
pub async fn apply_desired(
    core: &DrasiLib,
    expected_revision: u64,
    request_id: impl Into<String>,
    desired: drasi_lib::management::DesiredInstance,
) -> drasi_lib::Result<drasi_lib::management::AcceptanceReceipt> {
    let current = core.configuration()?;
    let operations = drasi_lib::management::diff(&current.desired, &desired)?;
    core.apply_operations(expected_revision, request_id, &operations, Vec::new())
        .await
}

/// The ID of the component `name` in the accepted configuration, which an
/// accepted request has before the graph publishes it.
pub fn declared_id(core: &DrasiLib, name: &str) -> anyhow::Result<ComponentId> {
    core.configuration()?
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .ok_or_else(|| anyhow::anyhow!("nothing is declared as {name}"))
}

/// A partial definition with one entry: `entry`, named `name`, in `section`.
pub fn one_entry(
    section: drasi_lib::definition::RoleSection,
    name: &str,
    entry: drasi_lib::definition::ComponentEntry,
) -> GraphDefinition {
    let mut definition = GraphDefinition::new();
    definition
        .section_mut(section)
        .insert(name.to_owned(), entry);
    definition
}

/// The handle of the component `name`, once the graph has settled the
/// accepted revision `revision`.
pub async fn settled_handle(
    core: &DrasiLib,
    revision: u64,
    name: &str,
) -> anyhow::Result<ComponentHandle> {
    tokio::time::timeout(std::time::Duration::from_secs(30), core.settled(revision)).await??;
    Ok(core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?)
}

/// Removes the component `name` (`remove_component`, the request
/// `Request::removal(name)`), and waits until the graph has carried the
/// removal out: the component is gone with everything it held.
pub async fn remove(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    let outcome = core.remove_component(name).await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        core.settled(outcome.revision()),
    )
    .await??;
    Ok(())
}

/// Supplies `addition`, a component built in the process, with a request
/// that provides it (`Request::merge(GraphDefinition::new())` and
/// `provide`), and returns its handle once the graph declares it. The
/// instance must allow external IDs.
pub async fn add_component(
    core: &DrasiLib,
    addition: ComponentAddition,
) -> anyhow::Result<ComponentHandle> {
    let id = addition.definition.descriptor.id().clone();
    let mut batch = ComponentBatch::builder().build()?;
    batch.definition.components.push(addition.definition);
    batch.definition.resources = addition.resources;
    batch.bindings = addition.bindings;
    let mut publications = core.inspect_graph()?.subscribe();
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(batch)
        .await?;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if publications
                .borrow_and_update()
                .desired
                .component_by_id(&id)
                .is_some()
            {
                return Ok::<_, anyhow::Error>(());
            }
            publications.changed().await?;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("the graph did not declare {id}"))??;
    Ok(core.graph_control()?.component_handle_by_id(&id)?)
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
    drasi_lib::graph::ComponentHandle,
    tokio::sync::mpsc::Receiver<drasi_lib::graph::InputEnvelope>,
)> {
    use drasi_lib::graph::{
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
        .reaction(ComponentName::try_new(name)?, Box::new(reaction));
    for query in queries {
        let query = core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new(*query)?)?;
        batch = batch.connect(
            EdgeDefinition::new(
                Endpoint::new(query.id().clone(), PortId::try_new("out")?),
                input.clone(),
            ),
            Box::new(BoundedPipeConfig { capacity: 64 }),
        );
    }
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(batch.build()?)
        .await?;
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(status.converged(), "{status:?}");
    let component = core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?;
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
    drasi_lib::graph::ComponentHandle,
    drasi_lib::application::ApplicationSourceHandle,
)> {
    use drasi_lib::graph::{ConstructedComponent, PortId, StreamId};
    let id = ComponentId::generate();
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let (source, handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )?;
    let component = add_component(
        core,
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

/// Waits on the instance's status stream until the component `name` is in
/// one of the states `expected`, and returns that state. Fails after
/// `deadline`, naming the last state seen.
pub async fn wait_state(
    core: &DrasiLib,
    name: &str,
    expected: &[drasi_lib::graph::LifecycleState],
    deadline: std::time::Duration,
) -> anyhow::Result<drasi_lib::graph::LifecycleState> {
    use futures::StreamExt as _;
    let mut updates = Box::pin(core.watch());
    let mut last = None;
    let waited = tokio::time::timeout(deadline, async {
        loop {
            if let Ok(component) = core.component(name).await {
                if expected.contains(&component.state) {
                    return Ok(component.state);
                }
                last = Some(component.state);
            }
            if updates.next().await.is_none() {
                anyhow::bail!("the instance stopped reporting its status");
            }
        }
    })
    .await;
    match waited {
        Ok(state) => state,
        Err(_) => anyhow::bail!("{name} did not reach {expected:?}; last {last:?}"),
    }
}
