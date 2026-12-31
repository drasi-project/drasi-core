// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Future, IntoFuture},
    pin::Pin,
};

use drasi_contracts::{
    contract::{
        graph_side::{ReadInPort, ReadOutPort, ReadPorts},
        Component, ComponentType, Error, Result,
    },
    Role,
};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use drasi_scripted_components::{
    ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts,
};
use serde_json::{json, Map, Value};

use crate::{clock::TestClock, TestGraph};

/// The name of the component under test in the graph of [`TestGraph::of`].
pub const UNDER_TEST: &str = "under-test";

type HostStep = Box<dyn FnOnce(DrasiLibBuilder) -> DrasiLibBuilder + Send>;

/// How a [`TestGraph`] is built. `.await` builds and starts it, and waits until it is
/// settled.
///
/// ```
/// use drasi_test_graph::prelude::*;
/// use drasi_continuous_model_query::continuous_query::ContinuousQuery;
///
/// # #[tokio::main]
/// # async fn main() -> Result<()> {
/// let graph = TestGraph::from_yaml(
///     "
/// version: 1
/// sources: { orders: { kind: test.source/scripted } }
/// continuousModels:
///   big-orders:
///     kind: drasi.continuous-model/query
///     config: { query: 'MATCH (o:Order) WHERE o.total > 100 RETURN o.total AS total' }
///     inputs: [orders]
/// reactions: { email: { kind: test.reaction/scripted, inputs: [big-orders] } }
/// ",
/// )
/// .with_component::<ContinuousQuery>()
/// .await?;
/// let order = Node::new("Order", "1").set("total", 250);
/// graph.send("orders", Change::insert(order)).await?;
/// graph.settled().await?;
/// assert_eq!(graph.sent("email")[0].number("total"), Some(250.0));
/// # Ok(())
/// # }
/// ```
#[must_use = "`.await` builds the graph"]
pub struct Setup {
    around: Around,
    host: Vec<HostStep>,
    is_started: bool,
}

/// What the graph is made of.
enum Around {
    Definition(String),
    Component {
        component: Result<ComponentType>,
        settings: Value,
        inputs: Vec<String>,
    },
}

impl Setup {
    pub(crate) fn of<C: Component>(settings: Value) -> Self {
        let around = Around::Component {
            component: ComponentType::of::<C>(),
            settings,
            inputs: Vec::new(),
        };
        Self::new(around).with_component::<C>()
    }

    pub(crate) fn from_yaml(definition: String) -> Self {
        Self::new(Around::Definition(definition))
    }

    fn new(around: Around) -> Self {
        Self {
            around,
            host: Vec::new(),
            is_started: true,
        }
    }

    /// The definition can have components of this type.
    pub fn with_component<C: Component>(self) -> Self {
        self.with_host(DrasiLibBuilder::with_component::<C>)
    }

    /// Does what a host does with the builder of DrasiLib, such as give it a state store:
    /// `.with_host(|builder| builder.with_state_store("disk", store))`. The instance ID and
    /// the clock are those of the test graph.
    pub fn with_host(
        mut self,
        step: impl FnOnce(DrasiLibBuilder) -> DrasiLibBuilder + Send + 'static,
    ) -> Self {
        self.host.push(Box::new(step));
        self
    }

    /// The names of the inputs, for a component under test that takes the inputs of the
    /// definition (`ports.inputs()`). Each gets a test source.
    pub fn with_inputs<N: Into<String>>(mut self, names: impl IntoIterator<Item = N>) -> Self {
        if let Around::Component { inputs, .. } = &mut self.around {
            *inputs = names.into_iter().map(Into::into).collect();
        }
        self
    }

    /// The graph is built and not started, so that a test can write the scripts of the
    /// first start. [`TestGraph::start`] starts it.
    pub fn not_started(mut self) -> Self {
        self.is_started = false;
        self
    }

    async fn build(self) -> Result<TestGraph> {
        let definition = match self.around {
            Around::Definition(definition) => definition,
            Around::Component {
                component,
                settings,
                inputs,
            } => around(&component?, settings, &inputs)?.to_string(),
        };
        let (scripts, clock) = (Scripts::new(), TestClock::new());
        let mut builder = DrasiLib::builder()
            .with_component::<ScriptedSource>()
            .with_component::<ScriptedModel>()
            .with_component::<ScriptedReaction>()
            .with_component::<ScriptedBootstrapProvider>()
            .with_definition_yaml(definition);
        for step in self.host {
            builder = step(builder);
        }
        let builder = builder
            .with_id(scripts.instance().as_str())
            .with_graph_clock(clock.for_the_graph());
        let graph = TestGraph::new(builder.build().await?, scripts, clock);
        if self.is_started {
            graph.start().await?;
        }
        Ok(graph)
    }
}

impl IntoFuture for Setup {
    type Output = Result<TestGraph>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.build())
    }
}

/// The definition with a test source on each IN port of the component and a test reaction
/// on each OUT port, each with the name of its port.
fn around(component: &ComponentType, settings: Value, inputs: &[String]) -> Result<Value> {
    let kind = component.kind();
    let section = match kind.role() {
        Role::Source => "sources",
        Role::ContinuousModel => "continuousModels",
        Role::Reaction => "reactions",
        role => {
            return Err(Error::permanent(format!(
                "`{}` is a {}, which has no ports to put test components on: use \
                 `TestGraph::from_yaml`",
                kind.as_str(),
                role.words()
            )))
        }
    };
    let ports = component.ports(&settings)?;
    if ports.has_inputs_of_definition() && inputs.is_empty() {
        return Err(Error::permanent(
            "the component takes the inputs of the definition: name them, as in \
             `.with_inputs([\"orders\", \"payments\"])`",
        ));
    }
    let names: Vec<&str> = inputs.iter().map(String::as_str).collect();
    let ins = ports.in_ports_for(&names)?;
    let ins: Vec<&str> = ins.iter().map(ReadInPort::name).collect();
    let outs = ports.out_ports().iter().map(ReadOutPort::name);

    let mut names = BTreeSet::from([UNDER_TEST]);
    let mut entries: BTreeMap<&str, Map<String, Value>> = BTreeMap::new();
    let mut put = |section: &'static str, name: &str, entry: Value| {
        let entries = entries.entry(section).or_default();
        entries.insert(name.to_owned(), entry);
    };
    let connections = ins
        .iter()
        .map(|port| json!({ "from": port, "toPort": port }));
    let mut entry = json!({ "kind": kind.as_str(), "config": settings });
    if !ins.is_empty() {
        entry["inputs"] = connections.collect();
    }
    put(section, UNDER_TEST, entry);
    let sources = ins.iter().map(|port| {
        let source = json!({ "kind": "test.source/scripted" });
        ("sources", *port, source)
    });
    let reactions = outs.map(|port| {
        let inputs = json!([{ "from": UNDER_TEST, "port": port }]);
        let reaction = json!({ "kind": "test.reaction/scripted", "inputs": inputs });
        ("reactions", port, reaction)
    });
    for (section, port, entry) in sources.chain(reactions) {
        if !names.insert(port) {
            return Err(Error::permanent(format!(
                "two test components would have the name `{port}`, that of a port: use \
                 `TestGraph::from_yaml` with names of your own"
            )));
        }
        put(section, port, entry);
    }
    let mut definition = json!({ "version": 1 });
    for (section, entries) in entries {
        if !entries.is_empty() {
            definition[section] = Value::Object(entries);
        }
    }
    Ok(definition)
}
