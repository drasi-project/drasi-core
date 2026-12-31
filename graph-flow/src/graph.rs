// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a graph is made of, for the flow: its components, their OUT ports and
//! the connections. The constants of an example graph of the model are the
//! content of a [`Graph`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::NonZeroUsize;

/// A component of one graph: its place in the list that the graph was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ComponentId(pub usize);

/// An OUT port of a component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortId {
    /// The component that sends on the port.
    pub component: ComponentId,
    /// The place of the port in the component's list of OUT ports.
    pub port: usize,
}

/// A connection: one IN port of the reader, which subscribes to one OUT port (C1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Connection {
    /// The OUT port of the sender.
    pub from: PortId,
    /// The component that reads the port.
    pub reader: ComponentId,
}

impl Connection {
    /// The connection after a change in place of `changed`. None: its port goes.
    pub(crate) fn after_change(
        mut self,
        changed: ComponentId,
        stay: &BTreeMap<usize, usize>,
    ) -> Option<Self> {
        if self.from.component == changed {
            self.from.port = *stay.get(&self.from.port)?;
        }
        Some(self)
    }
}

/// How a component that has inputs starts. A source has no inputs, and its value here means nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Start {
    /// B1: it starts empty.
    Empty,
    /// B2: it loads the state of each sender.
    #[default]
    FromInputs,
    /// B3: it loads from a bootstrap provider.
    FromProvider,
}

/// What the flow must know of a component before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentDefinition {
    /// B1 to B3: its way to start.
    pub start: Start,
    /// F1: whether its switch is on at first.
    pub switched_on: bool,
    /// S9: whether it checks before each push, and makes the buffer one record
    /// larger when the push would make a reader lose its place.
    pub grows_before_push: bool,
    /// C5: how many ticks a record waits at most in its join for a sender that lags,
    /// from when the record arrived.
    pub window: u64,
    /// C5: how many records its join reads ahead into the inside buffer.
    pub read_ahead: NonZeroUsize,
    /// C2: its OUT ports, each with the size of its buffer at first.
    pub ports: Vec<NonZeroUsize>,
}

/// Why a graph cannot be made from a list of components and connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphError {
    /// The connection names a component that is not in the list.
    UnknownReader(Connection),
    /// The connection names an OUT port that no component has.
    UnknownPort(Connection),
    /// The same connection is there twice.
    Repeated(Connection),
    /// K6: the connections make a cycle.
    Cycle,
    /// The graph has no such component.
    UnknownComponent(ComponentId),
    /// The graph has no such connection.
    UnknownConnection(Connection),
    /// The component has an object, so it cannot leave the flow.
    HasAnObject(ComponentId),
    /// A component that has an object cannot get or lose an input. It gets a
    /// new object and begins again (G6): no model says that a component keeps
    /// its data with other inputs.
    ReaderHasAnObject(Connection),
    /// A reader is still connected to the component that is to leave the flow.
    HasAReader(Connection),
    /// LG2: a logged graph keeps the data of this reader, which has run, also
    /// when it has no object. No model says that a component goes on with other
    /// inputs. Report it as not in the graph first, so that its data is erased
    /// (LG3). It begins again when it is reported as in the graph again.
    ReaderKeepsItsData(Connection),
    /// LG3: a logged graph keeps data of the component. Report it as not in the
    /// graph first, and again after each answer of the store that the report
    /// waits for, until the flow has followed it.
    IsNotErased(ComponentId),
    /// L2: a logged graph is in the middle of an action
    /// ([`Flow::is_in_an_action`](crate::Flow::is_in_an_action)). Ask again after the answer of the store.
    WaitsForTheStore,
    /// The store of a logged graph has failed. Only a crash goes on.
    StoreFailed,
    /// S9: the component grows its buffer before a push. No model joins that
    /// with the states of the components.
    GrowsBeforePush(ComponentId),
    /// The OUT port is to stay when its component changes in place, and the
    /// component has not such a port before and after the change, or another
    /// one gets its place.
    PortCannotStay(PortId),
    /// LG2: a logged graph keeps the data of a component. No model says what a
    /// component that changes in place keeps of it.
    ChangesInALoggedGraph(ComponentId),
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownReader(at) => write!(f, "the reader of {at:?} is not in the graph"),
            Self::UnknownPort(at) => write!(f, "the OUT port of {at:?} is not in the graph"),
            Self::Repeated(at) => write!(f, "{at:?} is there twice"),
            Self::Cycle => write!(f, "the connections make a cycle"),
            Self::UnknownComponent(at) => write!(f, "the graph has no {at:?}"),
            Self::UnknownConnection(at) => write!(f, "the graph has no {at:?}"),
            Self::HasAnObject(at) => write!(f, "{at:?} has an object"),
            Self::ReaderHasAnObject(at) => write!(f, "the reader of {at:?} has an object"),
            Self::HasAReader(at) => write!(f, "the sender of {at:?} has a reader"),
            Self::ReaderKeepsItsData(at) => write!(
                f,
                "the graph keeps the data of the reader of {at:?}: report the reader as not in the graph first"
            ),
            Self::IsNotErased(at) => write!(
                f,
                "the graph keeps data of {at:?}: report it as not in the graph first, until the flow has followed that"
            ),
            Self::WaitsForTheStore => {
                write!(f, "the graph waits for the answer of its store to a write")
            }
            Self::StoreFailed => write!(f, "the store of the graph failed"),
            Self::GrowsBeforePush(at) => {
                write!(
                    f,
                    "{at:?} grows its buffer, and no model of a graph with states has that"
                )
            }
            Self::PortCannotStay(at) => write!(
                f,
                "{at:?} is not one port before and after the change of its component"
            ),
            Self::ChangesInALoggedGraph(at) => write!(
                f,
                "{at:?} cannot change in place: the graph logs its data"
            ),
        }
    }
}

impl std::error::Error for GraphError {}

/// The components of one graph and how they are connected. Only a
/// [`GraphFlow`](crate::GraphFlow) can change it while data flows.
///
/// Inside the crate a component, a port and a connection are known by their
/// places in the lists here. The lists of the [`World`](crate::World) have the
/// same order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graph {
    components: Vec<Node>,
    ports: Vec<Port>,
    connections: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    /// None: the component was removed, and the next one that is added gets this place.
    definition: Option<ComponentDefinition>,
    /// Its connections, in the order of their senders and ports.
    inputs: Vec<usize>,
    /// Its OUT ports, in their order.
    outputs: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Port {
    pub(crate) id: PortId,
    pub(crate) first_size: NonZeroUsize,
    pub(crate) readers: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) id: Connection,
    pub(crate) sender: usize,
    pub(crate) port: usize,
    pub(crate) reader: usize,
}

impl Graph {
    /// Makes a graph. The place of a component in the list is its
    /// [`ComponentId`], and the place of a size in its list of ports is the
    /// number of that port.
    pub fn new(
        components: Vec<ComponentDefinition>,
        connections: impl IntoIterator<Item = Connection>,
    ) -> Result<Self, GraphError> {
        // In the order of the senders and their ports, so each list of inputs has that order too.
        let mut sorted = BTreeSet::new();
        for connection in connections {
            if !sorted.insert(connection) {
                return Err(GraphError::Repeated(connection));
            }
        }
        Self::build(components.into_iter().map(Some).collect(), sorted)
    }

    fn build(
        components: Vec<Option<ComponentDefinition>>,
        connections: BTreeSet<Connection>,
    ) -> Result<Self, GraphError> {
        let mut graph = Self {
            components: Vec::with_capacity(components.len()),
            ports: Vec::new(),
            connections: Vec::new(),
        };
        for (at, definition) in components.into_iter().enumerate() {
            let first = graph.ports.len();
            for (port, size) in definition.iter().flat_map(|d| &d.ports).enumerate() {
                graph.ports.push(Port {
                    id: PortId {
                        component: ComponentId(at),
                        port,
                    },
                    first_size: *size,
                    readers: Vec::new(),
                });
            }
            graph.components.push(Node {
                definition,
                inputs: Vec::new(),
                outputs: (first..graph.ports.len()).collect(),
            });
        }
        for id in connections {
            let port = graph.port(id.from).ok_or(GraphError::UnknownPort(id))?;
            let at = graph.connections.len();
            let reader = graph
                .components
                .get_mut(id.reader.0)
                .filter(|node| node.definition.is_some())
                .ok_or(GraphError::UnknownReader(id))?;
            reader.inputs.push(at);
            if let Some(port) = graph.ports.get_mut(port) {
                port.readers.push(at);
            }
            graph.connections.push(Link {
                id,
                sender: id.from.component.0,
                port,
                reader: id.reader.0,
            });
        }
        if graph.has_cycle() {
            return Err(GraphError::Cycle);
        }
        Ok(graph)
    }

    /// K6. Takes away, again and again, the components that read none of those that are left.
    fn has_cycle(&self) -> bool {
        let mut waits_for: Vec<usize> = self.components.iter().map(|c| c.inputs.len()).collect();
        let mut free: Vec<usize> = (0..waits_for.len())
            .filter(|c| waits_for.get(*c) == Some(&0))
            .collect();
        let mut gone = 0;
        while let Some(component) = free.pop() {
            gone += 1;
            for port in self.outputs(component) {
                for link in self.readers(*port) {
                    let Some(reader) = self.link(*link).map(|link| link.reader) else {
                        continue;
                    };
                    if let Some(left) = waits_for.get_mut(reader) {
                        *left = left.saturating_sub(1);
                        if *left == 0 {
                            free.push(reader);
                        }
                    }
                }
            }
        }
        gone < self.components.len()
    }

    // ---- A graph that changes. Each of these gives the graph as it is after the change.

    fn definitions(&self) -> Vec<Option<ComponentDefinition>> {
        self.components
            .iter()
            .map(|node| node.definition.clone())
            .collect()
    }

    /// The graph with this many places. Those that it adds are free, as the
    /// place of a component that was removed.
    pub(crate) fn with_places(mut self, places: usize) -> Self {
        let free = Node {
            definition: None,
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        self.components.resize(self.len().max(places), free);
        self
    }

    /// The component takes the first free place.
    pub(crate) fn with_component(
        &self,
        definition: ComponentDefinition,
    ) -> Result<(Self, ComponentId), GraphError> {
        let mut components = self.definitions();
        let free = components.iter().position(Option::is_none);
        let at = free.unwrap_or(components.len());
        match components.get_mut(at) {
            Some(place) => *place = Some(definition),
            None => components.push(Some(definition)),
        }
        let graph = Self::build(components, self.connections().collect())?;
        Ok((graph, ComponentId(at)))
    }

    /// The component goes, with the connections that it reads.
    pub(crate) fn without_component(&self, id: ComponentId) -> Result<Self, GraphError> {
        let mut components = self.definitions();
        match components.get_mut(id.0) {
            Some(place) if place.is_some() => *place = None,
            _ => return Err(GraphError::UnknownComponent(id)),
        }
        if let Some(read) = self.connections().find(|k| k.from.component == id) {
            return Err(GraphError::HasAReader(read));
        }
        let left = self.connections().filter(|k| k.reader != id).collect();
        Self::build(components, left)
    }

    /// The component gets another definition and these inputs. Its readers stay at the
    /// ports that stay: each has its place before, and then its place after.
    pub(crate) fn with_change(
        &self,
        id: ComponentId,
        definition: ComponentDefinition,
        stay: &BTreeMap<usize, usize>,
        inputs: &[PortId],
    ) -> Result<Self, GraphError> {
        let mut components = self.definitions();
        match components.get_mut(id.0) {
            Some(place) if place.is_some() => *place = Some(definition),
            _ => return Err(GraphError::UnknownComponent(id)),
        }
        let others = self.connections().filter(|k| k.reader != id);
        let mut connections: BTreeSet<Connection> =
            others.filter_map(|k| k.after_change(id, stay)).collect();
        for from in inputs {
            let input = Connection {
                from: *from,
                reader: id,
            };
            if !connections.insert(input) {
                return Err(GraphError::Repeated(input));
            }
        }
        Self::build(components, connections)
    }

    pub(crate) fn with_connection(&self, id: Connection) -> Result<Self, GraphError> {
        let mut connections: BTreeSet<Connection> = self.connections().collect();
        if !connections.insert(id) {
            return Err(GraphError::Repeated(id));
        }
        Self::build(self.definitions(), connections)
    }

    pub(crate) fn without_connection(&self, id: Connection) -> Result<Self, GraphError> {
        let mut connections: BTreeSet<Connection> = self.connections().collect();
        if !connections.remove(&id) {
            return Err(GraphError::UnknownConnection(id));
        }
        Self::build(self.definitions(), connections)
    }

    /// The components, in the order of their ids. The id of a component is its
    /// place in [`World::components`](crate::World::components).
    pub fn components(&self) -> impl Iterator<Item = (ComponentId, &ComponentDefinition)> {
        self.components
            .iter()
            .enumerate()
            .filter_map(|(at, node)| Some((ComponentId(at), node.definition.as_ref()?)))
    }

    /// The OUT ports, in the order of [`World::buffers`](crate::World::buffers).
    pub fn ports(&self) -> impl Iterator<Item = PortId> + '_ {
        self.ports.iter().map(|port| port.id)
    }

    /// The connections, in the order of [`World::readings`](crate::World::readings).
    pub fn connections(&self) -> impl Iterator<Item = Connection> + '_ {
        self.connections.iter().map(|link| link.id)
    }

    /// The places of the components, with those of components that were removed.
    pub(crate) fn len(&self) -> usize {
        self.components.len()
    }

    pub(crate) fn definition(&self, component: usize) -> Option<&ComponentDefinition> {
        self.components.get(component)?.definition.as_ref()
    }

    /// The place of a port.
    pub(crate) fn port(&self, id: PortId) -> Option<usize> {
        self.outputs(id.component.0).get(id.port).copied()
    }

    /// The place of a connection.
    pub(crate) fn connection(&self, id: Connection) -> Option<usize> {
        let inputs = self.inputs(id.reader.0);
        inputs
            .binary_search_by_key(&Some(id.from), |at| self.link(*at).map(|link| link.id.from))
            .ok()
            .and_then(|at| inputs.get(at).copied())
    }

    pub(crate) fn all_ports(&self) -> &[Port] {
        &self.ports
    }

    pub(crate) fn link(&self, at: usize) -> Option<&Link> {
        self.connections.get(at)
    }

    pub(crate) fn inputs(&self, component: usize) -> &[usize] {
        self.components
            .get(component)
            .map_or(&[], |node| &node.inputs)
    }

    pub(crate) fn outputs(&self, component: usize) -> &[usize] {
        self.components
            .get(component)
            .map_or(&[], |node| &node.outputs)
    }

    pub(crate) fn readers(&self, port: usize) -> &[usize] {
        self.ports.get(port).map_or(&[], |port| &port.readers)
    }

    /// The senders of a component. One that it reads on two ports is there twice.
    pub(crate) fn senders(&self, component: usize) -> impl Iterator<Item = usize> + '_ {
        self.inputs(component)
            .iter()
            .filter_map(|at| self.link(*at))
            .map(|link| link.sender)
    }

    pub(crate) fn is_source(&self, component: usize) -> bool {
        self.inputs(component).is_empty()
    }

    /// The way of a component that has inputs. A source has none.
    pub(crate) fn start(&self, component: usize) -> Option<Start> {
        if self.is_source(component) {
            return None;
        }
        self.definition(component)
            .map(|definition| definition.start)
    }
}
