// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Instances of the scripted component types of `drasi-scripted-components`: a
//! [`Scripts`] says how each hook of each component ends, and has every call.

use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use drasi_contracts::{
    contract::{
        self, component, Build, Component, ComponentType, Data, Error, Need, Ports, Reaction,
        Record, Settings, Step,
    },
    FlowSettings, StartsFrom,
};
use drasi_scripted_components::{
    Hook, Script, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts, With,
};

use crate::{
    config::ComponentName,
    definition::{Entry, ObjectEntry},
    graph::{
        component_type::{ContractType, TypeDescription},
        ComponentHandle, ComponentId, ComponentSpecification, ConfigurationValue, DesiredMutation,
        EdgeDefinition, Endpoint, GraphControl, GraphSelection, LifecycleState, PortId, ResourceId,
    },
    management::ApplyOutcome,
    Bootstrap, DrasiLib, DrasiLibBuilder,
};

pub(crate) const SOURCE: &str = "test.source/scripted";
pub(crate) const MODEL: &str = "test.continuous-model/scripted";
pub(crate) const REACTION: &str = "test.reaction/scripted";

/// A builder with the three scripted types, for the instance of `scripts`.
pub(crate) fn builder(scripts: &Scripts) -> DrasiLibBuilder {
    DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedReaction>()
}

/// The entry of a scripted source.
pub(crate) fn source(auto_start: bool) -> Entry {
    Entry::kind(SOURCE).auto_start(auto_start)
}

/// The entry of a scripted continuous model that starts empty.
pub(crate) fn model(inputs: &[&str], auto_start: bool) -> Entry {
    reader(MODEL, inputs, auto_start)
}

/// The entry of a scripted reaction that starts empty.
pub(crate) fn reaction(inputs: &[&str], auto_start: bool) -> Entry {
    reader(REACTION, inputs, auto_start)
}

fn reader(kind: &str, inputs: &[&str], auto_start: bool) -> Entry {
    let entry = Entry::kind(kind)
        .bootstrap(Bootstrap::None)
        .auto_start(auto_start);
    inputs
        .iter()
        .fold(entry, |entry, input| entry.input(*input))
}

/// A failure of a hook that trying again does not help.
pub(crate) fn failure(text: &str) -> Error {
    Error::permanent(text.to_owned())
}

/// How often the graph told an object of the component to erase its data.
pub(crate) fn erased(script: &Script) -> usize {
    let calls = script.calls().into_iter();
    calls
        .filter(|call| call.hook == Hook::Dispose && call.with == With::Dispose(Data::Erase))
        .count()
}

/// The handle of the component `name`.
pub(crate) fn handle(core: &DrasiLib, name: &str) -> ComponentHandle {
    core.graph_control()
        .expect("the graph")
        .component_handle_by_name(&ComponentName::try_new(name).expect("a name"))
        .expect("a component")
}

/// The handle of the component `name` of an accepted request, once the graph
/// has the component. It does not wait for its build.
pub(crate) async fn declared(
    core: &DrasiLib,
    name: &str,
    accepted: impl std::future::IntoFuture<Output = crate::Result<ApplyOutcome>>,
) -> crate::Result<ComponentHandle> {
    accepted.await?;
    let id = core
        .configuration()?
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .expect("the accepted configuration has the component");
    core.management()?.wait_declared(&id).await?;
    Ok(core
        .graph_control()?
        .component_handle_by_id(&id)
        .map_err(anyhow::Error::from)?)
}

/// Adds the scripted source `name`, as [`declared`].
pub(crate) async fn add_source(
    core: &DrasiLib,
    name: &str,
    auto_start: bool,
) -> crate::Result<ComponentHandle> {
    declared(core, name, core.add_source(name, source(auto_start))).await
}

/// Adds the scripted continuous model `name`, as [`declared`].
pub(crate) async fn add_model(
    core: &DrasiLib,
    name: &str,
    inputs: &[&str],
    auto_start: bool,
) -> crate::Result<ComponentHandle> {
    let entry = model(inputs, auto_start);
    declared(core, name, core.add_continuous_model(name, entry)).await
}

/// Adds the scripted reaction `name`, as [`declared`].
pub(crate) async fn add_reaction(
    core: &DrasiLib,
    name: &str,
    inputs: &[&str],
    auto_start: bool,
) -> crate::Result<ComponentHandle> {
    let entry = reaction(inputs, auto_start);
    declared(core, name, core.add_reaction(name, entry)).await
}

/// Waits until the graph publishes `state` for the component `name`.
pub(crate) async fn wait_state(core: &DrasiLib, name: &str, state: LifecycleState) {
    let component = handle(core, name);
    let mut publications = core
        .graph_control()
        .expect("the graph")
        .subscribe_registry();
    let reached = publications.wait_for(|publication| {
        let observed = publication.observed.components.get(component.id());
        observed.is_some_and(|observed| observed.state() == state)
    });
    tokio::time::timeout(Duration::from_secs(20), reached)
        .await
        .unwrap_or_else(|_| panic!("{name} is not {state:?}: {:?}", component.observed()))
        .expect("the graph");
}

/// The change to what the graph has, without these components and resources.
pub(crate) fn without(
    control: &GraphControl,
    components: &[&ComponentId],
    resources: &[&ResourceId],
) -> DesiredMutation {
    let mut desired = control
        .desired_snapshot()
        .select(GraphSelection::All)
        .expect("what the graph has");
    let stays = |id: &ComponentId| !components.contains(&id);
    desired.components.retain(|it| stays(it.descriptor.id()));
    desired.component_resources.retain(|id, _| stays(id));
    desired.component_plugins.retain(|id, _| stays(id));
    let stays = |id: &ResourceId| !resources.contains(&id);
    desired.resources.retain(|it| stays(&it.id));
    desired.resource_configurations.retain(|id, _| stays(id));
    desired.resource_dependencies.retain(|id, _| stays(id));
    DesiredMutation::SetTopology(desired)
}

/// The specification of a component and its type, for a graph that a
/// test builds without DrasiLib. The scripts of that graph are those of its ID
/// ([`Scripts::of`]).
pub(crate) type GraphComponent = (ComponentSpecification, Arc<dyn TypeDescription>);

/// A component of the type `C` with this ID and these settings.
pub(crate) fn graph_component<C: Component>(
    id: ComponentId,
    settings: serde_json::Value,
) -> GraphComponent {
    let component = ComponentType::of::<C>().expect("the type of the component");
    let component_type = ContractType::new(component, None).expect("the description of the type");
    let settings = ConfigurationValue::Literal(settings);
    let specification = component_type
        .specification(id, settings, &[])
        .expect("the specification of the component");
    (specification, Arc::new(component_type))
}

/// A scripted source with this ID.
pub(crate) fn graph_source(id: ComponentId) -> GraphComponent {
    graph_component::<ScriptedSource>(id, serde_json::json!({}))
}

/// A scripted continuous model with this ID that starts empty.
pub(crate) fn graph_model(id: ComponentId) -> GraphComponent {
    starts_empty(graph_component::<ScriptedModel>(id, serde_json::json!({})))
}

/// A scripted reaction with this ID that starts empty.
pub(crate) fn graph_reaction(id: ComponentId) -> GraphComponent {
    starts_empty(graph_component::<ScriptedReaction>(
        id,
        serde_json::json!({}),
    ))
}

fn starts_empty((mut specification, component_type): GraphComponent) -> GraphComponent {
    specification.descriptor = specification.descriptor.with_flow(FlowSettings {
        starts_from: StartsFrom::Nothing,
        ..Default::default()
    });
    (specification, component_type)
}

/// The connection of the port `out` of `from` with the port `in` of `to`.
pub(crate) fn graph_edge(from: &ComponentId, to: &ComponentId) -> EdgeDefinition {
    let end =
        |id: &ComponentId, port| Endpoint::new(id.clone(), PortId::try_new(port).expect("a port"));
    EdgeDefinition::new(end(from, "out"), end(to, "in"))
}

/// A reaction that a program builds itself, and that says when it is dropped.
pub(crate) struct Supplied {
    pub(crate) dropped: Arc<AtomicUsize>,
    pub(crate) hooks: Arc<AtomicUsize>,
}

impl Supplied {
    /// The entry of such a reaction, with the count of its drops and that of its hooks.
    pub(crate) fn entry() -> (ObjectEntry, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let [dropped, hooks] = [(), ()].map(|()| Arc::new(AtomicUsize::new(0)));
        let object = Self {
            dropped: dropped.clone(),
            hooks: hooks.clone(),
        };
        (Entry::object(object), dropped, hooks)
    }
}

impl Drop for Supplied {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

#[component("test/supplied")]
impl Reaction for Supplied {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> contract::Result<()> {
        ports.input("in");
        ports.accepts(Need::IndexStore);
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> contract::Result<Self> {
        Err(Error::permanent("only the program builds it"))
    }

    async fn initialize(&mut self) -> contract::Result<()> {
        self.hooks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn dispose(&mut self, _: Data) -> contract::Result<()> {
        self.hooks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> contract::Result<()> {
        Ok(())
    }
}

/// The settings of a component that has none.
#[derive(Settings)]
pub(crate) struct NoSettings {}
