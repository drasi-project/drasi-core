// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, fmt, future::IntoFuture, marker::PhantomData, sync::Arc};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};

use super::{
    graph_side::{GraphSide, StepWrites},
    state::encode,
    Changes, Error, GraphTime, PushError, Result, State, StateView,
};

/// What a source sends with. A clone sends to the same ports.
#[derive(Clone)]
pub struct Outputs {
    graph: Arc<dyn GraphSide>,
    state: StateView,
}

impl Outputs {
    pub(super) fn new(graph: Arc<dyn GraphSide>) -> Self {
        Self {
            state: StateView::new(graph.clone()),
            graph,
        }
    }

    /// Sends a record to an OUT port when it is awaited. It never waits for a
    /// reader (Rule S3). No changes send nothing. Changes without a time get the
    /// Graph Time of the push (Rule C8).
    pub fn push(&self, port: &str, changes: impl Into<Changes>) -> Push {
        Push {
            graph: self.graph.clone(),
            writes: StepWrites::default(),
            refused: None,
        }
        .and(port, changes)
    }

    /// The state of the source, to read. A push writes it, with
    /// [`Push::with_state`] or [`Push::and_state`].
    pub fn state(&self) -> &StateView {
        &self.state
    }

    /// The state of the source, to write as in a step: maps, `put` and
    /// `remove`. Nothing is stored until a push takes it, with
    /// [`Push::and_state`].
    pub fn state_to_write(&self) -> State {
        State::new(self.graph.clone())
    }

    /// One OUT port, to look at its readers and to change the size of its buffer.
    ///
    /// # Errors
    ///
    /// Returns [`PushError::NoSuchPort`] for a port that the component does not
    /// declare. The calls of the port that it gives have no such error.
    pub fn port(&self, port: &str) -> Result<OutPort, PushError> {
        OutPort::new(self.graph.clone(), port)
    }
}

/// One step of a source: the records and the state that go together, all or
/// nothing (Rule C6). It is sent when it is awaited.
#[must_use = "a push is sent when it is awaited"]
pub struct Push {
    graph: Arc<dyn GraphSide>,
    writes: StepWrites,
    refused: Option<PushError>,
}

impl Push {
    /// Sends to another OUT port in the same step.
    pub fn and(mut self, port: &str, changes: impl Into<Changes>) -> Self {
        if self.writes.records.iter().any(|(sent, _)| sent == port) {
            let port = port.to_owned();
            self.refused.get_or_insert(PushError::SecondPush { port });
        } else {
            self.writes.records.push((port.to_owned(), changes.into()));
        }
        self
    }

    /// Says where this push stands in the log of the outside system that the
    /// source reads. It is for every OUT port of the push.
    ///
    /// The position is one number that never goes down. The first push to an OUT
    /// port decides for the port: every push to it has a position, or none has. Two
    /// pushes may have the same one, such as two parts of one commit. The graph
    /// refuses any other push with [`PushError::WrongPosition`].
    ///
    /// A source whose `present_state` answers with [`super::Present::as_of`] says
    /// it on every push: the graph compares the two, so that a reader that starts
    /// gets each change once.
    pub fn as_of(mut self, position: u64) -> Self {
        self.writes.log_position = Some(position);
        self
    }

    /// Stores a value in the state of the source in the same step. It takes the
    /// value itself or a reference to it, as [`State::put`] does.
    pub fn with_state(mut self, key: &str, value: impl Serialize) -> Self {
        match encode(&value) {
            Ok(bytes) => {
                let place = (String::new(), key.to_owned());
                self.writes.state.insert(place, Some(bytes));
            }
            Err(reason) => {
                let key = key.to_owned();
                self.refused
                    .get_or_insert(PushError::NotStorable { key, reason });
            }
        }
        self
    }

    /// Stores everything that `state` wrote in the same step. For one place that
    /// is written twice in a push, the later one counts.
    pub fn and_state(mut self, state: State) -> Self {
        self.writes.state.extend(state.into_writes());
        self
    }
}

impl IntoFuture for Push {
    type Output = Result<(), PushError>;
    type IntoFuture = BoxFuture<'static, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        match self.refused {
            Some(error) => Box::pin(std::future::ready(Err(error))),
            None => self.graph.push(self.writes),
        }
    }
}

/// What a component has while it processes one record. Everything that it
/// writes is one transaction (Rule C6), which the graph takes when the step
/// has succeeded.
pub struct Step<'a> {
    graph: Arc<dyn GraphSide>,
    records: Vec<(String, Changes)>,
    state: State,
    notices: BTreeMap<(String, String), Option<GraphTime>>,
    graph_time: GraphTime,
    /// A step does not outlive the graph's hold on the record that it is for.
    held: PhantomData<&'a ()>,
}

impl<'a> Step<'a> {
    pub(super) fn new(graph: &'a Arc<dyn GraphSide>) -> Self {
        Self {
            graph: graph.clone(),
            records: Vec::new(),
            state: State::new(graph.clone()),
            notices: BTreeMap::new(),
            graph_time: graph.graph_time(),
            held: PhantomData,
        }
    }

    pub(super) fn into_writes(self) -> StepWrites {
        StepWrites {
            records: {
                let mut records = self.records;
                records.retain(|(_, changes)| !changes.is_empty());
                records
            },
            state: self.state.into_writes(),
            notices: self.notices,
            log_position: None,
        }
    }

    /// Sends a record to an OUT port when the step has succeeded. A step sends
    /// at most one record to each OUT port (Rule C6). A push of no changes sends
    /// nothing, and it is the one push of its port all the same.
    ///
    /// In a step for starting data the record is checked, and then it is dropped:
    /// what a component starts with builds its state only (Rule B2). See
    /// [`super::Record::is_starting_data`].
    ///
    /// # Errors
    ///
    /// Returns the refusal at once: a record that does not fit the port (Rule
    /// C3), a port that does not exist, or a second push to the port.
    pub fn push(&mut self, port: &str, changes: impl Into<Changes>) -> Result<(), PushError> {
        if self.records.iter().any(|(sent, _)| sent == port) {
            let port = port.to_owned();
            return Err(PushError::SecondPush { port });
        }
        let changes = self.graph.check(port, changes.into())?;
        self.records.push((port.to_owned(), changes));
        Ok(())
    }

    /// The state of the component, as this step has it.
    pub fn state(&mut self) -> &mut State {
        &mut self.state
    }

    /// The Graph Time of this step (Rule C8). It does not move during a step.
    pub fn graph_time(&self) -> GraphTime {
        self.graph_time
    }

    /// Asks for a notice at a time (Rule C10). It comes as a record through
    /// `port`, whose change has the id `key`, and [`super::Record::is_notice`] says that
    /// it is one: an input of the definition can have the same name. A second notice with the same
    /// key replaces the first. This is how the graph wakes a component when a time
    /// comes; what a query has to do then is in [`super::IndexHandle::delayed`].
    ///
    /// When it comes:
    ///
    /// - A time that has already passed is allowed. The notice comes as soon as
    ///   the component can take a record.
    /// - A notice that is asked for while starting data is loaded comes after the
    ///   load.
    /// - A notice passes through the join as every input does. With a window of
    ///   zero, the default, nothing waits for it.
    /// - The notices that a component has asked for are kept and lost together
    ///   with its state. They survive a stop and a failure, and they go when the
    ///   component begins again.
    /// - A notice says "look at your due work". At most one for each port is on its way,
    ///   and that one still comes when a step withdraws it. The component must then find
    ///   nothing to do. So a component
    ///   keeps its due work in its state.
    ///
    /// # Errors
    ///
    /// Returns a permanent error for a port that `ports` did not declare with
    /// [`super::Ports::notice`].
    pub async fn notify_at(&mut self, port: &str, key: &str, at: GraphTime) -> Result<()> {
        self.write_notice(port, key, Some(at))
    }

    /// Takes back a notice that has not come yet. There may be none. The notice
    /// may still come once: see [`Step::notify_at`].
    ///
    /// # Errors
    ///
    /// Returns a permanent error for a port that `ports` did not declare with
    /// [`super::Ports::notice`].
    pub async fn withdraw_notice(&mut self, port: &str, key: &str) -> Result<()> {
        self.write_notice(port, key, None)
    }

    fn write_notice(&mut self, port: &str, key: &str, at: Option<GraphTime>) -> Result<()> {
        if !self.graph.has_notice_port(port) {
            return Err(Error::permanent(format!(
                "no notices come through `{port}`"
            )));
        }
        self.notices.insert((port.to_owned(), key.to_owned()), at);
        Ok(())
    }

    /// One OUT port, to look at its readers and to change the size of its buffer.
    ///
    /// # Errors
    ///
    /// Returns [`PushError::NoSuchPort`] for a port that the component does not
    /// declare.
    pub fn port(&self, port: &str) -> Result<OutPort, PushError> {
        OutPort::new(self.graph.clone(), port)
    }
}

/// An OUT port at run time: its readers and its buffer.
pub struct OutPort {
    graph: Arc<dyn GraphSide>,
    port: String,
}

impl OutPort {
    fn new(graph: Arc<dyn GraphSide>, port: &str) -> Result<Self, PushError> {
        graph.check_port(port)?;
        Ok(Self {
            graph,
            port: port.to_owned(),
        })
    }

    /// Returns whether the next push would make a reader lose its place (Rule
    /// S9).
    pub fn would_lose_a_reader(&self) -> bool {
        self.graph.would_lose_a_reader(&self.port)
    }

    /// Where each reader is, and what it is doing (Rule S7).
    pub fn readers(&self) -> Vec<Reader> {
        self.graph.readers(&self.port)
    }

    /// The most records that the buffer holds (Rule S8).
    pub fn size(&self) -> usize {
        self.graph.size(&self.port)
    }

    /// Makes the buffer larger or smaller (Rule S8). A smaller buffer can make
    /// a reader lose its place.
    ///
    /// # Errors
    ///
    /// Returns an error for a size that the graph does not allow, and when the
    /// component does not run any more.
    pub async fn resize(&self, records: usize) -> Result<()> {
        self.graph.resize(&self.port, records).await
    }
}

/// A reader of an OUT port, as its sender can see it (Rule S7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reader {
    /// The name of the component that reads.
    pub name: String,
    /// Its IN port.
    pub port: String,
    /// The records in the buffer that it has not processed.
    pub behind: usize,
    /// The records that it processes in a second.
    pub records_per_second: f64,
    /// Whether the graph calls it slow (Rule S4).
    pub slow: bool,
    /// What it is doing.
    pub activity: Activity,
}

/// What a reader is doing (Rule S7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Activity {
    /// It processes records.
    Processing,
    /// It loads its starting data (Rule B5), or it waits to take its place on its inputs until
    /// each of its senders has an object (Rule G10).
    Loading,
    /// It waits for another of its senders (Rule S1).
    WaitingForSender,
    /// It is stopped.
    Stopped,
    /// It has failed.
    Failed,
}

impl fmt::Display for Activity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Processing => "processing",
            Self::Loading => "loading",
            Self::WaitingForSender => "waiting for a sender",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        })
    }
}
