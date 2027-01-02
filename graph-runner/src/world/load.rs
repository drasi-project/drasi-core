// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The starting data of a component (B2 to B5), as the flow sees it. The work
//! that carries it is in `work/load.rs`.
//!
//! In a logged graph a load is one transaction. Its steps change only what is in memory and the
//! one open session of the index. What they changed is kept in [`Loading`], and the write of the
//! end of the load has all of it (A14). So a load that is given up has nothing in the store.

use std::{sync::Arc, time::Duration};

use drasi_contracts::contract::{
    graph_side::{self, MarkRecord, ReadInPort, ReadOutPort, ReadPorts, StepWrites},
    Change, ChangeStream, Error, InPort, Present, PushError, Record, Result, SourceTime,
    StartRequest,
};
use drasi_graph_flow::{
    ComponentId as Place, Connection, Doing, FlowError, NextRecord, Reason, Switch,
};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{with_times, NotYet, Stored, With, World};
use crate::{
    session::Session, shared::drop_caught, watch::LoadOutcome, Failure, Observed, RunnerError,
    Start, StateRead,
};

/// What a reader that starts asks of a sender or of a bootstrap provider.
pub(crate) struct Ask {
    pub(super) reader: Place,
    pub(crate) what: Asked,
    /// It is closed when the reader does not need the answer any more.
    pub(crate) answer: oneshot::Sender<Result<Given>>,
}

/// The starting data that a reader got. The stream is code of its giver, so a panic
/// of its drop is no panic of the work that has it.
pub(crate) struct Given {
    pub(crate) log_position: Option<u64>,
    pub(crate) changes: Option<ChangeStream>,
}

impl From<Present> for Given {
    fn from(present: Present) -> Self {
        let (log_position, changes) = graph_side::parts_of(present);
        Self {
            log_position,
            changes: Some(changes),
        }
    }
}

impl Drop for Given {
    fn drop(&mut self) {
        drop_caught(self.changes.take());
    }
}

pub(crate) enum Asked {
    /// B2: the present state of this OUT port, which belongs to the state of the
    /// sender as it was at the call.
    State {
        port: String,
        state: Arc<dyn StateRead>,
    },
    /// B3: the data of a bootstrap provider.
    Data(StartRequest),
}

impl Asked {
    pub(crate) fn is_a_stream(&self) -> bool {
        matches!(self, Self::Data(_))
    }
}

/// What a source said of the log of the outside system that it reads, for one OUT
/// port (B4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PortLog {
    /// The position of its last record that had one.
    end: Option<u64>,
    /// The position of its last starting data that had one.
    data_at: Option<u64>,
    /// Whether its pushes have positions: all of them, or none. The first push or
    /// the first starting data with a position decides, until the source begins
    /// again.
    has_positions: Option<bool>,
}

impl PortLog {
    pub(super) fn pushed(&mut self, position: Option<u64>) {
        self.end = position.or(self.end);
        self.has_positions = Some(position.is_some());
    }

    /// Refuses a record of `port` that cannot come next with this position: a reader
    /// that compares it with its starting data would get a change twice or not at all.
    fn require(&self, port: &str, position: Option<u64>) -> Result<(), PushError> {
        let last = match (position, self.has_positions) {
            (Some(_), Some(false)) => None,
            (None, Some(true)) => self.end.or(self.data_at),
            (Some(position), _) if self.end.is_some_and(|end| position < end) => self.end,
            _ => return Ok(()),
        };
        Err(PushError::WrongPosition {
            port: port.to_owned(),
            last,
            position,
        })
    }
}

/// A load that its component has to do.
pub(crate) struct Load {
    /// No two loads of a graph have the same number.
    pub(crate) number: u64,
    /// One for each input that gives data.
    pub(crate) parts: Vec<Part>,
}

/// The starting data for one IN port.
pub(crate) struct Part {
    pub(crate) connection: Connection,
    pub(crate) port: Arc<str>,
    /// The number of the port, for who hears of the load.
    pub(crate) number: usize,
    pub(crate) answer: oneshot::Receiver<Result<Given>>,
    /// The end of the sender's log in its records from before the call.
    log_end: Option<u64>,
}

/// The last load that began.
pub(super) struct Loading {
    number: u64,
    /// None: the work of the component has it.
    load: Option<Load>,
    /// All of the data is in the state of the component. It takes its place when it can (G10),
    /// and its work has nothing to do for the load any more.
    is_read: bool,
    /// A14: what the write of its end will have. The session is here when all of the data is
    /// read. None in a memory graph, and when the load has ended or was given up.
    with: Option<With>,
}

impl Loading {
    /// The work of the component has taken it.
    pub(super) fn has_begun(&self) -> bool {
        self.load.is_none()
    }
}

impl World {
    /// B2, B4: the component takes its place at the end of the buffer of each
    /// sender, and asks for the state that goes with it, in one moment. B3: or it
    /// asks its bootstrap provider. Returns whether it began.
    pub(super) fn begins_to_load(&mut self, at: Place) -> Result<bool, FlowError> {
        match self.flow.open_streams(at) {
            Ok(()) => self.observe(|| Observed::OpenStreams(at)),
            Err(FlowError::Refused {
                reason: Reason::SenderHasNoState,
                ..
            }) => return Ok(false),
            // A15: a reaction takes the state of its senders with its place.
            Err(FlowError::Refused {
                reason: Reason::SenderNotStored,
                ..
            }) => {
                self.node_mut(at)?.not_yet = Some(NotYet::SendersNotStored);
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        self.tells_load_began(at);
        // What a load that was given up had written goes.
        if let Err(error) = self.empties(at)? {
            self.broken.push((at, error));
        }
        self.numbers_anew(at)?;
        self.node_mut(at)?.has_up_to.clear();
        let number = self.number();
        let mut parts = Vec::new();
        let inputs: Vec<Connection> = self.flow.graph().connections().collect();
        // C10: no starting data comes through a port for notices.
        let inputs = inputs.into_iter().filter(|k| !self.is_for_notices(*k));
        let inputs: Vec<Connection> = inputs.collect();
        for connection in inputs.into_iter().filter(|k| k.reader == at) {
            if let Some(answer) = self.ask_for(connection)? {
                let sender = self.node(connection.from.component)?;
                let number = self.in_ports.get(&connection);
                parts.push(Part {
                    connection,
                    port: self.in_port(connection),
                    number: number.map_or(0, |port| port.number),
                    answer,
                    log_end: sender
                        .logs
                        .get(connection.from.port)
                        .and_then(|log| log.end),
                });
            }
        }
        let load = Some(Load { number, parts });
        let loading = Loading {
            number,
            load,
            is_read: false,
            with: match self.is_logged() {
                true => Some(With::of(self.node(at)?.id.clone())),
                false => None,
            },
        };
        let old = self.node_mut(at)?.loading.replace(loading);
        self.thrown_away.push(Box::new(old));
        Ok(true)
    }

    /// Asks for the starting data that comes through a connection. None: the port
    /// gives none.
    pub(crate) fn ask_for(
        &mut self,
        connection: Connection,
    ) -> Result<Option<oneshot::Receiver<Result<Given>>>, FlowError> {
        let reader = self.node(connection.reader)?;
        let (giver, what) = if let Start::FromProvider(provider) = &reader.start {
            let port = self.in_port(connection);
            let mut ports = reader.inputs.iter();
            let declared = ports.find(|declared| *declared.name() == *port);
            let request = StartRequest {
                port: port.to_string(),
                labels: declared.map_or_else(Vec::new, |port| port.wanted_labels().to_vec()),
            };
            // `remove` refuses a provider that a component names.
            let giver = self.places.get(provider).copied();
            let giver = giver.ok_or(FlowError::UnknownComponent(connection.reader))?;
            (giver, Asked::Data(request))
        } else {
            let sender = self.node(connection.from.component)?;
            let port = sender.ports.out_ports().get(connection.from.port);
            let port = port.ok_or(FlowError::UnknownPort(connection.from))?;
            if !port.gives_state() {
                return Ok(None);
            }
            let port = port.name().to_owned();
            let sender = connection.from.component;
            match self.node(sender)?.state.snapshot() {
                Ok(state) => (sender, Asked::State { port, state }),
                Err(error) => {
                    // The sender fails, and then this load is given up (A8).
                    self.broken.push((sender, error));
                    return Ok(Some(oneshot::channel().1));
                }
            }
        };
        let (answer, given) = oneshot::channel();
        let giver = self.node_mut(giver)?;
        // The state in an ask is code of the host.
        let asks = std::mem::take(&mut giver.asks).into_iter();
        let (closed, open): (Vec<_>, Vec<_>) = asks.partition(|ask| ask.answer.is_closed());
        giver.asks = open;
        let reader = connection.reader;
        giver.asks.push(Ask {
            reader,
            what,
            answer,
        });
        giver.turn.send_replace(());
        self.thrown_away.push(Box::new(closed));
        Ok(Some(given))
    }

    /// What the work of a sender or of a provider has to answer now. A component
    /// whose switch is off gives nothing (F1), and what is asked of it waits.
    pub(crate) fn asks_of(&mut self, at: Place) -> Result<Vec<Ask>, FlowError> {
        // A component that has begun again gives nothing of its old index.
        let clears = self.index_to_clear(at)?.is_some();
        if self.flow.switch(at)? == Switch::Off || clears {
            return Ok(Vec::new());
        }
        let node = self.node_mut(at)?;
        node.answering += node.asks.len();
        node.streams += node
            .asks
            .iter()
            .filter(|ask| ask.what.is_a_stream())
            .count();
        Ok(std::mem::take(&mut node.asks))
    }

    /// The work has answered one of the asks, or need not any more.
    pub(crate) fn answered(&mut self, at: Place, a_stream: bool) -> Result<(), FlowError> {
        let node = self.node_mut(at)?;
        node.answering = node.answering.saturating_sub(1);
        if a_stream {
            node.streams = node.streams.saturating_sub(1);
            // It can be the last one of a drain.
            node.turn.send_replace(());
        }
        Ok(())
    }

    /// A reader waits for an answer of this component.
    pub(crate) fn is_asked(&self, at: Place) -> bool {
        self.node(at).is_ok_and(|node| {
            node.answering > 0 || node.asks.iter().any(|ask| !ask.answer.is_closed())
        })
    }

    pub(super) fn require_no_start_from(&self, provider: Place) -> Result<(), RunnerError> {
        let provider = self.node(provider)?;
        let is_its = |start: &Start| matches!(start, Start::FromProvider(id) if *id == provider.id);
        match self.nodes.iter().flatten().find(|node| is_its(&node.start)) {
            None => Ok(()),
            Some(reader) => Err(RunnerError::GivesStartingData {
                provider: provider.name.to_string(),
                reader: reader.name.to_string(),
            }),
        }
    }

    /// The IN ports of a component, with the inputs that it has now.
    pub(super) fn inputs_of(&self, at: Place) -> Result<Vec<InPort>, RunnerError> {
        let inputs = self.in_ports.iter();
        let inputs = inputs.filter(|(k, _)| k.reader == at && !self.is_for_notices(**k));
        let names: Vec<&str> = inputs.map(|(_, name)| &**name).collect();
        let node = self.node(at)?;
        let ports = node.ports.in_ports_for(&names);
        ports.map_err(|error| RunnerError::Inputs {
            component: node.name.to_string(),
            error,
        })
    }

    /// Refuses a push whose place in the log of the source cannot be right.
    pub(super) fn require_right_position(
        &self,
        at: Place,
        writes: &StepWrites,
    ) -> Result<(), PushError> {
        for (name, changes) in &writes.records {
            let port = self.port(at, name)?.port;
            let log = self.node(at).ok().and_then(|node| node.logs.get(port));
            if let Some(log) = log.filter(|_| !changes.is_empty()) {
                log.require(name, writes.log_position)?;
            }
        }
        Ok(())
    }

    /// The load that the work of the component has not begun.
    pub(super) fn load_to_do(&mut self, at: Place) -> Result<Option<Load>, FlowError> {
        if self.flow.doing(at)? != Doing::Loads {
            return Ok(None);
        }
        let loading = self.node_mut(at)?.loading.as_mut();
        Ok(loading.and_then(|loading| loading.load.take()))
    }

    /// The component has not given up this load (A8), lost its place (S3) or
    /// begun another one.
    pub(crate) fn loads(&self, at: Place, number: u64) -> Result<bool, FlowError> {
        let loading = self.node(at)?.loading.as_ref();
        let is_this = loading.is_some_and(|loading| loading.number == number);
        Ok(is_this && self.flow.doing(at)? == Doing::Loads)
    }

    /// B4: the starting data stands at `position` in the log of its sender, so
    /// the component passes over what the sender sent up to there.
    ///
    /// S3: when it needs a record from before its place in the buffer, it has
    /// lost its place. The flow has no step for that, so the runner keeps the error (G9).
    /// A record that a full buffer dropped during the load put it in error at the push.
    pub(crate) fn data_stands_at(
        &mut self,
        (at, load): (Place, u64),
        part: &Part,
        position: u64,
    ) -> Result<(), Failure> {
        let runner = |error: FlowError| Failure::Runner(error.into());
        // The sender of a load that was given up can have begun a new log.
        if !self.loads(at, load).map_err(runner)? {
            return Ok(());
        }
        let from = part.connection.from;
        let sender = self.node_mut(from.component).map_err(runner)?;
        if let Some(log) = sender.logs.get_mut(from.port) {
            if log.has_positions == Some(false) {
                let error = "its starting data has a position in its log, and its pushes have none";
                return Err(Failure::StartingData {
                    port: part.port.to_string(),
                    from: sender.name.to_string(),
                    error: Error::permanent(error),
                });
            }
            log.has_positions = Some(true);
            log.data_at = Some(position);
        }
        if part.log_end.is_some_and(|end| end > position) {
            self.tells_lost(part.connection);
            // In one moment with the look at the load, so that it is told.
            let lost = vec![part.connection];
            self.node_mut(at).map_err(runner)?.lost_at_the_load = lost.clone();
            let lost = Failure::LostItsPlace(self.named_inputs(lost).map_err(runner)?);
            self.fails(at, lost.clone()).map_err(Failure::Runner)?;
            return Err(lost);
        }
        let reader = self.node_mut(at).map_err(runner)?;
        reader.has_up_to.insert(part.connection, position);
        Ok(())
    }

    /// The starting data has the changes of this record.
    pub(super) fn has_already(
        &self,
        at: Place,
        next: &NextRecord<'_, Stored>,
    ) -> Result<bool, FlowError> {
        let has = self.node(at)?.has_up_to.get(&next.connection);
        let stands = next.record.payload.log_position;
        Ok(has.is_some_and(|has| stands.is_some_and(|stands| stands <= *has)))
    }

    /// The record number `n` of a load. C9: a sender gave no number to it, so its id
    /// names the IN port that it comes through.
    pub(crate) fn record_of_starting_data(
        &self,
        part: &Part,
        (load, n): (u64, u64),
        changes: Vec<Change>,
    ) -> Result<Record, FlowError> {
        let reader = self.node(part.connection.reader)?.id.clone();
        let place = self.epochs.of_load(load, n);
        let id = graph_side::record_id(reader, &*part.port, place, None);
        // B2: 0 when the time of a change is not known.
        let changes = with_times(changes, SourceTime::default());
        let time = changes.first().and_then(Change::time).unwrap_or_default();
        let record = graph_side::record(id, part.port.clone(), changes, time).starting_data();
        Ok(self.with_schema(record, part.connection))
    }

    /// The name of what gives the data of this part.
    pub(crate) fn giver(&self, part: &Part) -> Result<String, FlowError> {
        let start = &self.node(part.connection.reader)?.start;
        let giver = match start {
            Start::FromProvider(provider) => self.places.get(provider).copied(),
            _ => Some(part.connection.from.component),
        };
        let giver = giver.ok_or(FlowError::UnknownComponent(part.connection.reader))?;
        Ok(self.node(giver)?.name.to_string())
    }

    /// Returns whether the component starts from a bootstrap provider.
    pub(crate) fn has_a_provider(&self, at: Place) -> Result<bool, FlowError> {
        Ok(matches!(self.node(at)?.start, Start::FromProvider(_)))
    }

    /// A step with starting data has succeeded. Its state is kept. A load sends
    /// nothing: the component has no place in its output yet, and a reader of it
    /// gets the result as its present state (A7). `part` and `commit` are for the watcher:
    /// the number of the IN port with the count of the changes, and the time of the commit.
    /// Returns whether the load still goes on.
    pub(crate) fn finish_starting_data(
        &mut self,
        (at, load): (Place, u64),
        writes: StepWrites,
        part: (usize, usize),
        commit: Option<Duration>,
    ) -> Result<bool, Failure> {
        let runner = |error: FlowError| Failure::Runner(error.into());
        let goes_on = self.loads(at, load).map_err(runner)?;
        if goes_on {
            let loading = self.node_mut(at).map_err(runner)?.loading.as_mut();
            if let Some(with) = loading.and_then(|loading| loading.with.as_mut()) {
                let (state, notices) = (writes.state.clone(), writes.notices.clone());
                with.data.adds_a_step(state, notices);
            }
            let written = self.writes(at, writes.state).map_err(runner)?;
            written.map_err(Failure::State)?;
            self.takes_notices(at, writes.notices).map_err(runner)?;
            self.tells_load_went_on(at, part, commit);
        }
        Ok(goes_on)
    }

    /// B2, B3: the component has all of its starting data. It takes its place in the same
    /// moment, or waits until each of its senders has an object (G10), and in a logged graph
    /// for the store (L2, A15).
    ///
    /// A14: the session of a logged graph is here until the write of that moment takes it. One
    /// that stays in `session` is the caller's to roll back.
    ///
    /// Returns whether the load went on until now.
    pub(crate) fn finish_load(
        &mut self,
        at: Place,
        load: u64,
        session: &mut Option<Session>,
    ) -> Result<bool, RunnerError> {
        self.require_a_store()?;
        if !self.loads(at, load)? {
            return Ok(false);
        }
        if let Some(loading) = &mut self.node_mut(at)?.loading {
            loading.is_read = true;
            if let Some(with) = &mut loading.with {
                with.session = session.take();
            }
        }
        self.tells_load_ended(at, LoadOutcome::Done);
        self.settle().map(|()| true)
    }

    /// A14: the load has just ended in the flow. Its write has everything that the load made,
    /// and what the data has of the log of each sender (B4).
    pub(super) fn load_is_written(&mut self, at: Place, before: usize) -> Result<(), FlowError> {
        let loading = self.node_mut(at)?.loading.as_mut();
        let Some(mut with) = loading.and_then(|loading| loading.with.take()) else {
            return Ok(());
        };
        for (connection, position) in &self.node(at)?.has_up_to {
            with.data
                .has_up_to
                .push((self.in_port(*connection), *position));
            let sender = self.node(connection.from.component)?;
            let port = connection.from.port;
            let ports = sender.ports.out_ports();
            if let (Some(declared), Some(log)) = (ports.get(port), sender.logs.get(port)) {
                let log = (sender.id.clone(), declared.name().to_owned(), *log);
                with.data.logs_of_senders.push(log);
            }
        }
        self.goes_with(at, before, with)
    }

    /// A8, S3, S5: a load that was given up has an open session no more, so the next one of its
    /// component can begin.
    pub(super) fn gives_back_what_no_load_ends(&mut self) {
        if !self.is_logged() {
            return;
        }
        for at in (0..self.nodes.len()).map(Place) {
            if self.flow.doing(at) != Ok(Doing::Loads) {
                self.gives_back_its_load(at);
            }
        }
    }

    /// The same for one component, whose work has ended.
    pub(crate) fn gives_back_its_load(&mut self, at: Place) {
        let loading = self
            .node_mut(at)
            .ok()
            .and_then(|node| node.loading.as_mut());
        if let Some(with) = loading.and_then(|loading| loading.with.take()) {
            self.thrown_away.push(Box::new(with));
        }
    }

    /// The component has all the data of its load, and not its place yet.
    pub(super) fn has_read_its_data(&self, at: Place) -> Result<bool, FlowError> {
        let loading = self.node(at)?.loading.as_ref();
        let is_read = loading.is_some_and(|loading| loading.is_read);
        Ok(is_read && self.flow.doing(at)? == Doing::Loads)
    }
}

#[cfg(test)]
mod tests;
