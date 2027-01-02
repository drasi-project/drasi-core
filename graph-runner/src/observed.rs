// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
};

use drasi_contracts::contract::{GraphTime, RecordId};
use drasi_graph_flow::{
    Change, Command, ComponentDefinition, ComponentId, Connection, Due, Graph, Logging, PortId,
    Report,
};

use crate::stored_form::Member;

/// One action that the runner took on the flow, with the values that it gave.
///
/// The actions come in the order in which the flow took them, and an action
/// that the flow refused is not there. So the same calls on a new
/// [`GraphFlow`](drasi_graph_flow::GraphFlow) give the same flow. The ids are
/// those of the flow; [`Observed::Added`] says which component has which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    /// `GraphFlow::logged`: a logged graph begins, from an empty store or from one that has the
    /// graph of a process before. It is the first entry of the runner of a logged graph.
    Began(Box<Began>),
    /// `store`: the store has the write with this number of the flow. What the flow does then
    /// comes after it.
    Stored(u64),
    /// `accept`: the store has the last push of this source that was not accepted (L3).
    Accepted(ComponentId),
    /// `add_component`.
    Added {
        /// The id that the flow gave.
        component: ComponentId,
        /// The name of the component.
        name: String,
        /// Its lasting id.
        id: drasi_contracts::contract::ComponentId,
        /// C10: it is the sender of the notices of the component with this id.
        is_for_notices: bool,
        /// The names of its OUT ports.
        out_ports: Vec<String>,
        /// What the flow knows of it.
        definition: ComponentDefinition,
        /// L3: it is a reaction.
        is_reaction: bool,
    },
    /// `remove_component`.
    Removed(ComponentId),
    /// `add_connection`, with the name of the IN port.
    Connected(Connection, String),
    /// `remove_connection`.
    Disconnected(Connection),
    /// `change_component`: the component has another definition and other inputs.
    ChangedInPlace {
        /// The component.
        component: ComponentId,
        /// The names of its OUT ports now, in the order of the flow.
        out_ports: Vec<String>,
        /// The names of its IN ports, in the order of [`Change::inputs`].
        in_ports: Vec<String>,
        /// What it has now.
        change: Change,
    },
    /// `changed`: the flow followed a component.
    Changed {
        /// The component.
        component: ComponentId,
        /// What was reported.
        report: Report,
        /// What the flow answered. None: it waits for the store, has done a part of it perhaps,
        /// and gets the same report again (LG1).
        due: Option<Due>,
    },
    /// `leaves`: the graph has begun to remove the component (P5).
    Leaves(ComponentId),
    /// `stays`: the component stays in the graph after all.
    Stays(ComponentId),
    /// `command`.
    Command(ComponentId, Command),
    /// `writes_no_change`: the write has only what the runner keeps beside the flow.
    WritesNoChange(ComponentId),
    /// `create`: a push of a source.
    Create {
        /// The source.
        source: ComponentId,
        /// The Source Time.
        source_time: u64,
        /// The records, each with the number of its OUT port.
        records: Vec<(usize, RecordId)>,
    },
    /// `take`.
    Take {
        /// The connection.
        connection: Connection,
        /// The number of the record on its port.
        number: u64,
    },
    /// `process`: a finished step.
    Process {
        /// The connection that the record came through.
        connection: Connection,
        /// The number of the record on its port.
        number: u64,
        /// The records that the step sent, each with the number of its OUT port.
        records: Vec<(usize, RecordId)>,
    },
    /// `hold`.
    Hold(ComponentId),
    /// `begin`.
    Begin(ComponentId),
    /// `open_streams`: the component loads its starting data.
    OpenStreams(ComponentId),
    /// `finish_load`.
    FinishLoad(ComponentId),
    /// `tick`, this many times. One tick is one millisecond.
    Tick(u64),
    /// `restart`.
    Restart(ComponentId),
    /// `finish_drain`.
    FinishDrain(ComponentId),
    /// `resize`.
    Resize(PortId, NonZeroUsize),
}

/// How a logged graph begins (L4, LG4): all that the flow is made of but the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Began {
    /// The graph of the plan.
    pub graph: Graph,
    /// L2, L3: how many steps the store may be behind, and the reactions.
    pub logging: Logging,
    /// C8: the Graph Time.
    pub graph_time: GraphTime,
    /// The components that are in the graph. One of `graph` that is not here is erased first
    /// (LG3).
    pub in_graph: BTreeSet<ComponentId>,
    /// How many writes the store has, of all processes.
    pub writes: u64,
    /// Whose place each one is, those too that only the store has.
    pub places: Vec<BeganPlace>,
    /// The IN port that each connection ends at, those too that only the store has.
    pub in_ports: BTreeMap<Connection, String>,
}

/// Whose place this is in a new process. The store has lasting ids and names, and no places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeganPlace {
    /// The place.
    pub component: ComponentId,
    /// The lasting id.
    pub id: drasi_contracts::contract::ComponentId,
    /// C10: it is the sender of the notices of the component with this id.
    pub is_for_notices: bool,
    /// The names of its OUT ports. One that only the store has comes last.
    pub out_ports: Vec<String>,
}

impl From<(ComponentId, &Member, &[String])> for BeganPlace {
    fn from((component, member, out_ports): (ComponentId, &Member, &[String])) -> Self {
        Self {
            component,
            id: member.component.clone(),
            is_for_notices: member.is_for_notices,
            out_ports: out_ports.to_vec(),
        }
    }
}
