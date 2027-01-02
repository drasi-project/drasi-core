// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The flow of a memory graph or of a logged one (M1), chosen once, when the runner is made.
//!
//! The two have the same actions and the same questions, so the [`World`](super::World) knows
//! one flow and is one type. A generic world would make the runner, the sides and the work of
//! each component generic too, for a choice that nobody makes twice. The price is one look at
//! the kind of the flow in each call.

use std::{collections::BTreeSet, num::NonZeroUsize, sync::Arc};

use drasi_contracts::contract::GraphTime;
use drasi_graph_flow::{
    self as flow, Change, Command, ComponentDefinition, ComponentId as Place, Connection, Doing,
    Due, FlowError, Graph, GraphError, GraphFlow, Joint, Logged, LoggedGraphError, Logging,
    NextRecord, Output, PortId, ReaderStatus, Report, Switch, Ticket,
};

use super::Stored;
use crate::{
    stored_form::{CallersPart, FormError},
    RunnerError,
};

type MemoryFlow = GraphFlow<Stored>;
pub(super) type LoggedFlow = GraphFlow<Stored, Logged<Stored, CallersPart>>;

#[derive(Clone)]
pub(super) enum Flow {
    Memory(MemoryFlow),
    Logged(Box<LoggedFlow>),
}

/// The same call to either flow.
macro_rules! either {
    ($self:expr, $flow:ident => $call:expr) => {
        match $self {
            Flow::Memory($flow) => $call,
            Flow::Logged($flow) => $call,
        }
    };
}

/// Methods that both flows have.
macro_rules! of_the_flow {
    ($(mut fn $action:ident($($a:ident: $a_type:ty),*) -> $done:ty;)* $(fn $question:ident($($q:ident: $q_type:ty),*) -> $answer:ty;)*) => {
        impl Flow {
            $(#[inline]
            pub(super) fn $action(&mut self, $($a: $a_type),*) -> $done {
                either!(self, flow => flow.$action($($a),*))
            })*
            $(#[inline]
            pub(super) fn $question(&self, $($q: $q_type),*) -> $answer {
                either!(self, flow => flow.$question($($q),*))
            })*
        }
    };
}

/// Questions about the data.
macro_rules! of_the_data {
    ($(fn $question:ident($($q:ident: $q_type:ty),*) -> $answer:ty;)*) => {
        impl Flow {
            $(#[inline]
            pub(super) fn $question(&self, $($q: $q_type),*) -> $answer {
                either!(self, flow => flow.flow().$question($($q),*))
            })*
        }
    };
}

of_the_flow! {
    mut fn remove_component(at: Place) -> Result<(), GraphError>;
    mut fn add_connection(connection: Connection) -> Result<(), GraphError>;
    mut fn remove_connection(connection: Connection) -> Result<(), GraphError>;
    mut fn change_component(at: Place, change: Change) -> Result<(), GraphError>;
    mut fn changed(at: Place, report: Report) -> Result<Due, FlowError>;
    mut fn leaves(at: Place) -> Result<(), FlowError>;
    mut fn stays(at: Place) -> Result<(), FlowError>;
    mut fn command(at: Place, command: Command) -> Result<(), FlowError>;
    mut fn create(at: Place, source_time: u64, outputs: Vec<Output<Stored>>) -> Result<(), FlowError>;
    mut fn take(connection: Connection) -> Result<Ticket, FlowError>;
    mut fn process(ticket: Ticket, outputs: Vec<Output<Stored>>) -> Result<(), FlowError>;
    mut fn hold(at: Place) -> Result<(), FlowError>;
    mut fn begin(at: Place) -> Result<(), FlowError>;
    mut fn open_streams(at: Place) -> Result<(), FlowError>;
    mut fn finish_load(at: Place) -> Result<(), FlowError>;
    mut fn restart(at: Place) -> Result<(), FlowError>;
    mut fn finish_drain(at: Place) -> Result<(), FlowError>;
    mut fn resize(port: PortId, size: NonZeroUsize) -> Result<(), FlowError>;
    mut fn tick_by(ticks: u64) -> Result<u64, FlowError>;
    fn joint(at: Place) -> Result<&Joint, FlowError>;
    fn switch(at: Place) -> Result<Switch, FlowError>;
    fn drains(at: Place) -> Result<bool, FlowError>;
    fn is_in_error(at: Place) -> Result<bool, FlowError>;
    fn holds_nothing(at: Place) -> bool;
    fn has_run(at: Place) -> bool;
    fn senders_without_an_object(at: Place) -> Result<BTreeSet<Place>, FlowError>;
    fn window_left(at: Place) -> Result<Option<u64>, FlowError>;
}

of_the_data! {
    fn graph() -> &Graph;
    fn world() -> &flow::World<Stored>;
    fn doing(at: Place) -> Result<Doing, FlowError>;
    fn next_record(at: Place) -> Option<NextRecord<'_, Stored>>;
    fn next_to_take(at: Place) -> Option<Connection>;
    fn readers(port: PortId) -> Result<Vec<ReaderStatus>, FlowError>;
    fn would_lose(port: PortId) -> Result<Vec<Connection>, FlowError>;
    fn push_waits(at: Place, ports: &[usize]) -> Result<bool, FlowError>;
    fn inputs_in_error(at: Place) -> Result<Vec<Connection>, FlowError>;
}

impl Flow {
    pub(super) fn memory() -> Result<Self, RunnerError> {
        let graph = Graph::new(Vec::new(), [])?;
        Ok(Self::Memory(GraphFlow::new(graph)?))
    }

    /// The flow of a logged graph, from what its store has.
    pub(super) fn logged(
        graph: Graph,
        logging: Logging,
        stored: &flow::Stored<Stored, CallersPart>,
        now: GraphTime,
        in_graph: &BTreeSet<Place>,
    ) -> Result<Self, RunnerError> {
        let flow = GraphFlow::logged(graph, logging, stored, now.as_millis(), in_graph);
        let flow = flow.map_err(|error| match error {
            // The flow says so of a store that lacks something of the graph.
            LoggedGraphError::Flow(FlowError::StoreFailed) => {
                let why = "the store does not have the whole graph".to_owned();
                let row = "a graph";
                RunnerError::LogNotRead(Arc::new(FormError::Damaged { row, why }))
            }
            LoggedGraphError::Graph(error) => RunnerError::Graph(error),
            LoggedGraphError::Flow(error) => RunnerError::Flow(error),
        })?;
        Ok(Self::Logged(Box::new(flow)))
    }

    #[inline]
    pub(super) fn as_logged(&self) -> Option<&LoggedFlow> {
        match self {
            Self::Memory(_) => None,
            Self::Logged(flow) => Some(flow),
        }
    }

    pub(super) fn as_logged_mut(&mut self) -> Option<&mut LoggedFlow> {
        match self {
            Self::Memory(_) => None,
            Self::Logged(flow) => Some(flow),
        }
    }

    /// As if the store had taken every write that waits for it. Returns whether there was one.
    /// Only for a copy that nobody keeps.
    pub(super) fn stores_all(&mut self) -> Result<bool, FlowError> {
        let Some(flow) = self.as_logged_mut() else {
            return Ok(false);
        };
        let mut written = false;
        loop {
            let log = flow.flow().log();
            // The store can have the first one, and has not answered.
            let out = log.line().next().filter(|_| log.write_is_out());
            let number = out.map(|write| write.number);
            let Some(number) = number.or_else(|| Some(flow.next_write()?.number)) else {
                return Ok(written);
            };
            flow.store(number)?;
            written = true;
        }
    }

    pub(super) fn add_component(
        &mut self,
        definition: ComponentDefinition,
        is_reaction: bool,
    ) -> Result<Place, GraphError> {
        match self {
            Self::Memory(flow) => flow.add_component(definition),
            // L3: a reaction is given only what the store has.
            Self::Logged(flow) => flow.add_component(definition, is_reaction),
        }
    }

    /// One component that the flow has not followed yet.
    pub(super) fn is_behind(&self) -> Option<Place> {
        either!(self, flow => flow.behind().next())
    }

    /// Each of them.
    pub(super) fn all_behind(&self) -> Vec<Place> {
        either!(self, flow => flow.behind().collect())
    }

    /// L2: no action is half done, so one that is not stored can happen.
    #[inline]
    pub(super) fn is_free(&self) -> bool {
        self.as_logged()
            .is_none_or(|flow| !flow.flow().is_in_an_action() && !flow.flow().log().has_failed())
    }

    /// L2: an action that is stored can happen.
    #[inline]
    pub(super) fn has_room(&self) -> bool {
        self.as_logged().is_none_or(|flow| {
            let log = flow.flow().log();
            self.is_free() && log.line().len() < log.logging().ahead.max(1)
        })
    }
}

/// The action can happen only when the store has gone on.
pub(super) fn waits(error: &FlowError) -> bool {
    error.waits_for_the_store()
}
