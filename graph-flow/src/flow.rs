// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The actions of the flow, one function for each, and the questions that a
//! component and the graph can ask.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::action::{Action, FlowError, Reason};
use crate::graph::{ComponentId, Connection, Graph, GraphError, PortId, Start};
use crate::log::{Log, Logged, Logging, Memory, Switches};
use crate::stored::{Stored, Write};
use crate::world::{ComponentState, Phase, Record, Switch, World};

/// F2: the three commands of the user that set the switch of a component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Data flows again.
    Start,
    /// The component stops processing at once.
    Stop,
    /// The component processes what waited, and then its switch is off.
    Drain,
}

/// What one step of a component sends to one of its OUT ports (C6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output<P> {
    /// The number of the OUT port.
    pub port: usize,
    /// What the component sends.
    pub payload: P,
}

/// S7: what a reader is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    /// It processes.
    Processes,
    /// It loads its starting data.
    Loads,
    /// It waits for a sender.
    Waits,
    /// Its switch is off.
    Stopped,
    /// It has failed, or it is in error.
    Failed,
    /// It has not its starting data or its place yet.
    Starts,
}

/// S7: what a sender can find out about one reader of one of its OUT ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReaderStatus {
    /// The connection of the reader.
    pub connection: Connection,
    /// What the reader is doing.
    pub doing: Doing,
    /// How many records of the port it has still to process. None when it has no position.
    pub to_process: Option<u64>,
    /// S4: the graph calls it slow: it processes, and has not processed the
    /// oldest record of a full buffer. The next push would take its place.
    pub slow: bool,
}

/// Names one take of one record (C5). A component evaluates a record after
/// [`Flow::take`], and [`Flow::process`] needs the ticket: when the component
/// gave the record back meanwhile, the ticket is stale, also when the join has
/// taken the same record again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ticket {
    connection: Connection,
    number: u64,
    taken: u64,
}

impl Ticket {
    /// The connection that the record came through. Its reader is the component that processes it.
    pub fn connection(&self) -> Connection {
        self.connection
    }

    /// The number of the record on its port.
    pub fn number(&self) -> u64 {
        self.number
    }
}

/// G5, G6: what became of the object of a component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectEvent {
    /// The component has no object any more.
    Gone,
    /// The component has an object, and had none.
    New,
    /// UF2: another object is in the place of the old one, and does not keep the data.
    BeginsAgain,
}

/// The record that a component processes next (C5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NextRecord<'a, P> {
    /// The connection that it came through.
    pub connection: Connection,
    /// The ticket that [`Flow::process`] needs.
    pub ticket: Ticket,
    /// The record, in the buffer of its sender.
    pub record: &'a Record<P>,
    /// C5: it comes after its place in the time order has passed.
    pub late: bool,
}

/// The flow of change data between the components of one graph. `L` says what
/// the graph logs of it: nothing ([`Memory`], M1) or all ([`Logged`], L1).
///
/// Each action of the models is one method, and an action of both graphs is one
/// method for both. An action that cannot happen returns an error and changes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow<P, L = Memory> {
    graph: Graph,
    world: World<P>,
    log: L,
    /// The actions so far. No number of the world can go up faster, so none
    /// passes its largest value while this one has not.
    actions: u64,
}

type Outcome = Result<(), FlowError>;

fn refused<T>(action: Action, reason: Reason) -> Result<T, FlowError> {
    Err(FlowError::Refused { action, reason })
}

/// An action whose guards all hold.
struct Entered {
    action: Action,
    /// The component that it is an action of.
    component: Option<ComponentId>,
    /// The Graph Time before it.
    before: u64,
}

/// Refuses the action with the reason unless the condition holds.
fn require(holds: bool, action: Action, reason: Reason) -> Outcome {
    if holds {
        Ok(())
    } else {
        refused(action, reason)
    }
}

impl<P> Flow<P> {
    /// The flow at first: no data has flowed, and no component that has inputs has started.
    pub fn new(graph: Graph) -> Self {
        let world = World::first(&graph);
        Self {
            graph,
            world,
            log: Memory,
            actions: 0,
        }
    }

    /// The flow of a graph whose components do not run yet (G1): every switch is off.
    pub(crate) fn switched_off(graph: Graph) -> Self {
        let mut flow = Self::new(graph);
        flow.world.switch_off();
        flow
    }

    /// M1: the process starts again. Nothing of the data that flowed is left,
    /// and every component starts again by its way. A13: each switch is as the
    /// user left it, and a drain that was running is over.
    pub fn restart_process(&mut self) -> Outcome {
        let entered = self.enter(Action::RestartProcess, None)?;
        self.world.empty_buffers(&self.graph);
        for (at, state) in self.world.components.iter_mut().enumerate() {
            *state = ComponentState {
                switch: state.switch,
                drain_at: state.drain_at,
                since: state.since,
                made: state.made,
                epoch: state.epoch.saturating_add(1),
                failed: false,
                phase: if self.graph.is_source(at) {
                    Phase::Ready
                } else {
                    Phase::New
                },
                held: false,
                leaves: false,
                steps: 0,
                inside: std::collections::VecDeque::new(),
                waited: 0,
                worked: 0,
                passed: 0,
                lates: 0,
            };
        }
        self.leave(entered, true);
        Ok(())
    }
}

/// What only a logged graph does.
///
/// The store is the caller's, and no function here waits for it. Each step
/// that is stored leaves the flow as a [`Write`]: the caller takes it with
/// [`next_write`](Self::next_write), stores it, and answers with
/// [`store`](Self::store) or [`store_failed`](Self::store_failed). `T` is what
/// the caller adds to a write ([`with_part`](Self::with_part)).
impl<P: Clone, T> Flow<P, Logged<P, T>> {
    /// The flow of a logged graph, from what the store has. Nothing happens
    /// before the store has the first write.
    ///
    /// With an empty `stored` it is the graph at first (the models' `init`).
    /// Else it is what [`crash`](Self::crash) makes of the flow that wrote
    /// `stored`: the end of a process is the model's `crash` (L4, A16). What
    /// that flow had in memory only comes from the store and from `graph`, which
    /// is the definition as it is now (LG5):
    ///
    /// - C8: the Graph Time is the later one of `graph_time`, the clock of the
    ///   caller, and [`Stored::graph_time`]. The time without a process has
    ///   passed as any other time.
    /// - L3: a source was answered "accepted" for every change that the store
    ///   has. When the answer was lost with the process, the source finds the
    ///   change in its own state, which is in the same write ([`Part`](crate::Part)).
    /// - A component of `graph` that the store has nothing of begins, with its
    ///   switch as its definition says. C9: when [`Stored::epochs`] has an epoch
    ///   for it, its next one is higher.
    /// - What the store has and `graph` has not leaves the store with the first
    ///   write ([`Write::removed_components`], [`Write::removed_readings`]).
    /// - LG3, G6: a component whose IN ports in the store ([`Stored::readings`])
    ///   are not exactly the connections that `graph` has for it begins again
    ///   with a new epoch, and its readers have lost their place (B7). Its
    ///   [`made`](crate::StoredComponent::made) stays. One that has never run
    ///   has nothing from other inputs: it took no step in its epoch, holds no
    ///   position there, and is no reader with its starting data. It keeps its
    ///   epoch and waits for its start.
    /// - G6: a component whose buffers in the store are not those of the OUT
    ///   ports that `graph` has for it begins again too, whether it has run or
    ///   not. The caller gives an OUT port that went the next number after
    ///   those of `graph`.
    ///
    /// Of a component that begins again so, nothing earlier stays in the store:
    /// it is also in [`Write::removed_components`].
    ///
    /// The caller maps its lasting ids to the places of `graph`: the store has
    /// something of a [`ComponentId`] only when it is of the component with that
    /// id in `graph`. It gives a component that the definition does not have
    /// any more one of the next numbers after those of `graph`, as small as
    /// possible, because each number up to the largest one is a place here.
    ///
    /// A store that is not a whole graph is refused, as at a crash
    /// ([`FlowError::StoreFailed`]).
    ///
    /// The payload is cloned for the line of writes, because a record can leave
    /// its buffer before the store has it. So it should be a handle, such as an `Arc`.
    pub fn logged(
        graph: Graph,
        logging: Logging,
        stored: &Stored<P, T>,
        graph_time: u64,
    ) -> Result<Self, FlowError> {
        Self::log_from(graph, logging, stored, graph_time, Switches::AsDefined)
    }

    /// The flow of a logged graph whose components do not run yet (LG1): the
    /// switch of each one that the store has nothing of is off.
    pub(crate) fn logged_switched_off(
        graph: Graph,
        logging: Logging,
        stored: &Stored<P, T>,
        graph_time: u64,
    ) -> Result<Self, FlowError> {
        Self::log_from(graph, logging, stored, graph_time, Switches::Off)
    }

    fn log_from(
        graph: Graph,
        logging: Logging,
        stored: &Stored<P, T>,
        graph_time: u64,
        switches: Switches,
    ) -> Result<Self, FlowError> {
        // C9: the place of a component that left is as after its removal, so its epoch is not forgotten.
        let graph = graph.with_places(stored.places());
        let mut first = World::first(&graph);
        if switches == Switches::Off {
            first.switch_off();
        }
        let (log, world) = Logged::begin(&graph, first, logging, graph_time, stored, switches)?;
        Ok(Self {
            graph,
            world,
            log,
            actions: 0,
        })
    }

    /// L1: takes the next step of the line of writes out, for the store: the
    /// oldest one that is not out. The line is one line with one order, so the
    /// store gets the writes in the order in which they come from here. None:
    /// every step on the line is out, or the store has failed
    /// ([`Logged::has_a_write_to_give`]).
    ///
    /// Meanwhile the flow goes on as far as the line has room (L2). A write is
    /// one of the line until its answer, so no more of them are out than the
    /// store may be behind.
    pub fn next_write(&mut self) -> Option<Arc<Write<P, T>>> {
        self.log.next_write()
    }

    /// L1: the store has the write with this number: the oldest one that is
    /// out. The model's `store`. Only now does the flow count on it: a reaction
    /// gets its records (L3), and a push may drop them (L6). When the store has
    /// several writes at once, each has its own answer, in their order. An
    /// answer for any other write is refused, also one that comes after a crash.
    pub fn store(&mut self, number: u64) -> Outcome {
        self.log.stored(&self.graph, number)
    }

    /// The store did not take the write with this number, which is out. It can
    /// have those before it, and the next [`crash`](Self::crash) learns that.
    /// Until then nothing happens any more ([`FlowError::StoreFailed`]).
    pub fn store_failed(&mut self, number: u64) -> Outcome {
        self.log.store_failed(number)
    }

    /// L1: calls an action, and puts `part` into the write of it. The caller
    /// gets it back there, and in [`Stored::parts`] of what the store has, with
    /// the component and its step ([`Part`](crate::Part)). The flow gives no meaning to it.
    ///
    /// The second answer is the part when no write took it: the action was
    /// refused, or is one that is not stored (A14). Nothing of it is left here
    /// then. When a call puts more than one write on the line, the part is in the first.
    pub fn with_part<R>(
        &mut self,
        part: T,
        action: impl FnOnce(&mut Self) -> Result<R, FlowError>,
    ) -> (Result<R, FlowError>, Option<T>) {
        let outer = self.log.exchange_part(Some(part));
        let answer = action(self);
        (answer, self.log.exchange_part(outer))
    }

    /// L3: the component that was added now is a reaction.
    pub(crate) fn add_reaction(&mut self, component: ComponentId) {
        self.log.add_reaction(component);
    }

    /// Puts the caller's part of the next write in, for the flow with the states.
    pub(crate) fn exchange_part(&mut self, part: Option<T>) -> Option<T> {
        self.log.exchange_part(part)
    }

    /// L3: a source answers "accepted" for its next change, which the store has.
    pub fn accept(&mut self, source: ComponentId) -> Outcome {
        self.log.require_working()?;
        self.state(source)?;
        require(
            self.graph.is_source(source.0),
            Action::Accept,
            Reason::IsNotASource,
        )?;
        self.log.accept_next(source.0)
    }

    /// L4: the process ends at any moment, and starts again. The steps on the
    /// line of writes are gone, and the graph is as the store has it. A16: no
    /// epoch begins, and a component that had not finished its load begins it
    /// again. The Graph Time is not turned back.
    ///
    /// `stored` is what the store has now. The caller reads it when no write is
    /// on its way to the store any more. A write that was out and not answered
    /// is gone from the line as every other one. If the store got it after all,
    /// it is in `stored`, and the graph goes on from there. Its answer is
    /// refused from now on.
    ///
    /// The graph as it wakes up is the next write, and nothing happens before
    /// the store has it. When `stored` is not the whole graph the answer is
    /// [`FlowError::StoreFailed`], and only another crash goes on. A store that
    /// has not even the first write has nothing to go on from: then make a new flow.
    ///
    /// A new process makes its flow with [`logged`](Self::logged).
    pub fn crash(&mut self, stored: &Stored<P, T>) -> Outcome {
        self.crash_with(stored, Switches::AsDefined)
    }

    /// As [`crash`](Self::crash), in a graph whose components do not run yet (LG1).
    pub(crate) fn crash_switched_off(&mut self, stored: &Stored<P, T>) -> Outcome {
        self.crash_with(stored, Switches::Off)
    }

    fn crash_with(&mut self, stored: &Stored<P, T>, switches: Switches) -> Outcome {
        let now = self.world.now;
        self.world = self.log.begin_again(&self.graph, now, stored, switches)?;
        Ok(())
    }
}

/// What both graphs do.
impl<P, L: Log<P>> Flow<P, L> {
    /// The graph that the data flows through.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The whole state. While the flow [is in an action](Self::is_in_an_action)
    /// it has the step that the store does not have yet: its state, its
    /// positions and what it sent are there, as after the action. A crash can
    /// still take that step back, so do not tell the outside of it before the
    /// answer of the store. Every question here is about this state.
    pub fn world(&self) -> &World<P> {
        &self.world
    }

    /// What the graph logs of the data. For a logged graph this has the line of writes.
    pub fn log(&self) -> &L {
        &self.log
    }

    /// L2: whether the flow is in the middle of an action: the graph has
    /// changed, and the action is over only when the store has its write. So it
    /// is after each step that is stored when the store may be no step behind
    /// ([`Logging::ahead`] is zero), and in every logged graph while it begins
    /// or comes back from a crash. The models have these as one action, so
    /// nothing else happens in the middle: every action is refused, with
    /// [`Reason::LineIsFull`], and only the answer of the store and a crash go
    /// on. It stays so when the store fails, until the crash. In a memory graph
    /// it is never so.
    pub fn is_in_an_action(&self) -> bool {
        self.log.is_in_an_action()
    }

    /// The graph has changed. In a logged graph the caller asks [`may_move`](Self::may_move) first.
    pub(crate) fn move_to(&mut self, graph: Graph) {
        self.world.moved(&self.graph, &graph);
        self.log.moved(&self.graph, &graph, &self.world);
        self.graph = graph;
    }

    /// The same for a component that changes in place.
    pub(crate) fn change_in_place(
        &mut self,
        component: ComponentId,
        graph: Graph,
        stay: &BTreeMap<usize, usize>,
    ) {
        self.world
            .changed_in_place((&self.graph, &graph), component, stay, L::LOGGED);
        self.log
            .changed_in_place(&self.graph, &graph, &self.world, component);
        self.graph = graph;
    }

    /// LG5: the definition is not on the line of writes, so its change waits
    /// for no room there. But the models have no change in the middle of an action.
    pub(crate) fn may_move(&self) -> Result<(), GraphError> {
        self.log.may_happen(Action::Take).map_err(|error| {
            if error.waits_for_the_store() {
                GraphError::WaitsForTheStore
            } else {
                GraphError::StoreFailed
            }
        })
    }

    /// Refuses a change that is an action in the models and does not go
    /// through [`enter`](Self::enter), in the middle of another one.
    pub(crate) fn require_no_action(&self, action: Action) -> Outcome {
        if self.is_in_an_action() {
            return self.log.may_happen(action);
        }
        Ok(())
    }

    // ---- The actions

    /// C2, C6, S3: a source takes a change from the outside and pushes it. It
    /// never waits for a reader. F3: a source whose switch is off is refused.
    pub fn create(
        &mut self,
        source: ComponentId,
        source_time: u64,
        outputs: Vec<Output<P>>,
    ) -> Outcome {
        let state = self.state(source)?;
        let step = state.steps.saturating_add(1);
        require(
            self.graph.is_source(source.0),
            Action::Create,
            Reason::IsNotASource,
        )?;
        self.require_normal(source, Action::Create)?;
        let outputs = self.checked(source, outputs)?;
        self.require_pushes(source, &outputs, Action::Create)?;
        let entered = self.enter(Action::Create, Some(source))?;
        if let Some(state) = self.world.components.get_mut(source.0) {
            state.steps = step;
            state.made = state.made.saturating_add(1);
        }
        let moved_off = self.sent(source, (step, source_time), outputs);
        self.leave(entered, moved_off);
        Ok(())
    }

    /// C5: the join of a component takes the next record of a connection into
    /// the inside buffer. Only one connection can be the next:
    /// [`next_to_take`](Self::next_to_take) names it. The ticket is for
    /// [`process`](Self::process).
    pub fn take(&mut self, connection: Connection) -> Result<Ticket, FlowError> {
        let k = self
            .graph
            .connection(connection)
            .ok_or(FlowError::UnknownConnection(connection))?;
        let next = self.may_take(connection.reader)?;
        require(next == k, Action::Take, Reason::NotNext)?;
        let entered = self.enter(Action::Take, Some(connection.reader))?;
        let mut ticket = Ticket {
            connection,
            number: 0,
            taken: self.actions,
        };
        if let (Some(reading), Some(state)) = (
            self.world.readings.get_mut(k),
            self.world.components.get_mut(connection.reader.0),
        ) {
            reading.read = reading.read.saturating_add(1);
            state.inside.push_back(crate::world::Entry {
                reading: k,
                number: reading.read,
                taken: self.actions,
            });
            state.waited = 0;
            ticket.number = reading.read;
        }
        self.leave(entered, false);
        Ok(ticket)
    }

    /// C6: a component processes the record that
    /// [`next_record`](Self::next_record) gives: its position, its state and
    /// what it sends, together. What it sends has the Source Time of the record.
    /// The ticket is the one of that record, and names the component. A stale
    /// one is refused before anything else is looked at.
    pub fn process(&mut self, ticket: Ticket, outputs: Vec<Output<P>>) -> Outcome {
        let component = ticket.connection.reader;
        let state = self.state(component)?;
        let step = state.steps.saturating_add(1);
        let passed = state.passed;
        self.require_fresh(ticket)?;
        self.require_normal(component, Action::Process)?;
        let next = self
            .world
            .next_in(&self.graph, component.0)
            .and_then(|(at, entry)| {
                Some((
                    at,
                    entry,
                    self.world
                        .record(&self.graph, entry.reading, entry.number)?
                        .source_time,
                ))
            });
        let Some((at, entry, source_time)) = next else {
            return refused(Action::Process, Reason::NothingToProcess);
        };
        require(
            entry.taken == ticket.taken,
            Action::Process,
            Reason::NotNext,
        )?;
        let outputs = self.checked(component, outputs)?;
        self.require_pushes(component, &outputs, Action::Process)?;
        let entered = self.enter(Action::Process, Some(component))?;
        if let Some(state) = self.world.components.get_mut(component.0) {
            state.inside.remove(at);
            state.steps = step;
            if source_time < passed {
                state.lates = state.lates.saturating_add(1);
            } else {
                state.passed = source_time;
            }
        }
        if let Some(reading) = self.world.readings.get_mut(entry.reading) {
            reading.done = entry.number;
        }
        if let Some(link) = self.graph.link(entry.reading) {
            self.world.trimmed(&self.graph, link.port);
        }
        let moved_off = self.sent(component, (step, source_time), outputs);
        self.leave(entered, moved_off);
        Ok(())
    }

    /// S1: a component begins to wait. A sender of it has ceased processing,
    /// and it has processed every record that was logged before that.
    pub fn hold(&mut self, component: ComponentId) -> Outcome {
        self.require_normal(component, Action::Hold)?;
        require(
            self.world.sender_ceased(&self.graph, component.0),
            Action::Hold,
            Reason::NoSenderCeased,
        )?;
        require(
            self.world.nothing_left(&self.graph, component.0),
            Action::Hold,
            Reason::WorkLeft,
        )?;
        // A12: a drain with nothing left is over, and the component does not begin to wait.
        require(
            self.state(component)?.switch != Switch::Draining,
            Action::Hold,
            Reason::DrainIsOver,
        )?;
        let entered = self.enter(Action::Hold, Some(component))?;
        self.world.given_back(&self.graph, component.0);
        if let Some(state) = self.world.components.get_mut(component.0) {
            state.held = true;
        }
        self.leave(entered, true);
        Ok(())
    }

    /// B1: a component starts empty, at the end of each sender's buffer.
    pub fn begin(&mut self, component: ComponentId) -> Outcome {
        self.require_startable(component, Action::Begin)?;
        require(
            self.graph.start(component.0) == Some(Start::Empty),
            Action::Begin,
            Reason::OtherStart,
        )?;
        self.require_senders_stored(component, Action::Begin)?;
        let entered = self.enter(Action::Begin, Some(component))?;
        self.world.placed_at_end(&self.graph, component.0);
        self.set_phase(component, Phase::Ready);
        self.leave(entered, true);
        Ok(())
    }

    /// B2, B4, B5: a component gets the stream of each sender's state, and
    /// takes the position that matches it. B3: or it begins to pull from its
    /// bootstrap provider, and has no position yet.
    pub fn open_streams(&mut self, component: ComponentId) -> Outcome {
        self.require_startable(component, Action::OpenStreams)?;
        let from_inputs = match self.graph.start(component.0) {
            Some(Start::FromInputs) => true,
            Some(Start::FromProvider) => false,
            Some(Start::Empty) | None => {
                return refused(Action::OpenStreams, Reason::OtherStart);
            }
        };
        let served = self
            .graph
            .senders(component.0)
            .all(|sender| self.world.serves(&self.graph, sender));
        require(
            !from_inputs || served,
            Action::OpenStreams,
            Reason::SenderHasNoState,
        )?;
        if from_inputs {
            self.require_senders_stored(component, Action::OpenStreams)?;
        }
        let entered = self.enter(Action::OpenStreams, Some(component))?;
        if from_inputs {
            self.world.placed_at_end(&self.graph, component.0);
        }
        self.set_phase(component, Phase::Loading);
        self.leave(entered, true);
        Ok(())
    }

    /// B2, B3: a component has pulled all of its starting data. A9: only now
    /// does one that loaded from a provider take its position.
    pub fn finish_load(&mut self, component: ComponentId) -> Outcome {
        let state = self.state(component)?;
        require(
            state.phase == Phase::Loading,
            Action::FinishLoad,
            Reason::NotLoading,
        )?;
        require(!state.failed, Action::FinishLoad, Reason::Failed)?;
        require(
            state.switch != Switch::Off,
            Action::FinishLoad,
            Reason::SwitchedOff,
        )?;
        let from_provider = self.graph.start(component.0) == Some(Start::FromProvider);
        if from_provider {
            self.require_senders_stored(component, Action::FinishLoad)?;
        }
        let entered = self.enter(Action::FinishLoad, Some(component))?;
        if from_provider {
            self.world.placed_at_end(&self.graph, component.0);
        }
        self.set_phase(component, Phase::Ready);
        self.leave(entered, true);
        Ok(())
    }

    /// B6, B7: a component that has lost its place, and is not in error, throws
    /// away all its state and its output. Its readers have lost their place then.
    pub fn restart(&mut self, component: ComponentId) -> Outcome {
        let state = self.state(component)?;
        require(!state.failed, Action::Restart, Reason::Failed)?;
        require(
            state.switch != Switch::Off,
            Action::Restart,
            Reason::SwitchedOff,
        )?;
        require(
            state.phase == Phase::Ready,
            Action::Restart,
            Reason::NotStarted,
        )?;
        require(
            !self.world.in_error(&self.graph, component.0),
            Action::Restart,
            Reason::InError,
        )?;
        require(
            self.world.has_lost(&self.graph, component.0),
            Action::Restart,
            Reason::HasItsPlace,
        )?;
        let entered = self.enter(Action::Restart, Some(component))?;
        self.world.restarted(&self.graph, component.0);
        self.leave(entered, true);
        Ok(())
    }

    /// F2, A12: a drain is over, and the switch is off.
    pub fn finish_drain(&mut self, component: ComponentId) -> Outcome {
        self.require_normal(component, Action::FinishDrain)?;
        require(
            self.state(component)?.switch == Switch::Draining,
            Action::FinishDrain,
            Reason::NotDraining,
        )?;
        require(
            self.world.nothing_left(&self.graph, component.0),
            Action::FinishDrain,
            Reason::WorkLeft,
        )?;
        let entered = self.enter(Action::FinishDrain, Some(component))?;
        self.world.halted(&self.graph, component.0);
        self.set_switch(component, Switch::Off);
        self.leave(entered, true);
        Ok(())
    }

    /// S5: a component that failed comes back, and goes on from where it was.
    pub fn recover(&mut self, component: ComponentId) -> Outcome {
        require(
            self.state(component)?.failed,
            Action::Recover,
            Reason::HasNotFailed,
        )?;
        let entered = self.enter(Action::Recover, Some(component))?;
        if let Some(state) = self.world.components.get_mut(component.0) {
            state.failed = false;
        }
        self.leave(entered, true);
        Ok(())
    }

    /// C5: one tick passes for the whole world: every record in a buffer is one tick
    /// older, and every component that is normal has worked one tick more. Time passes also
    /// while a reader is in a step. A tick is refused only when it would change nothing:
    /// every record is as old as the largest window of its readers, and every component
    /// that is normal has worked for its window. The program that drives the flow says how
    /// long a tick is.
    pub fn tick(&mut self) -> Outcome {
        self.tick_by(1).map(|_| ())
    }

    /// C5: `n` times [`tick`](Self::tick) in one call, up to the first one that
    /// would be refused because it changes nothing any more. Returns how many ticks it
    /// took, and refuses what the first of them would refuse.
    pub fn tick_by(&mut self, n: u64) -> Result<u64, FlowError> {
        if n == 0 {
            return Ok(0);
        }
        let ticks = self.world.ticks_to_come(&self.graph).min(n);
        require(ticks > 0, Action::Tick, Reason::TimeChangesNothing)?;
        self.log.may_happen(Action::Tick)?;
        self.actions = self
            .actions
            .checked_add(ticks)
            .ok_or(FlowError::Exhausted)?;
        self.world.ticked(&self.graph, ticks);
        Ok(ticks)
    }

    /// F2: the user sets the switch of a component. A12: a drain is a stop at
    /// once for a component that has nothing to finish.
    pub fn command(&mut self, component: ComponentId, command: Command) -> Outcome {
        let state = self.state(component)?;
        let allowed = match command {
            Command::Start => state.switch != Switch::On,
            Command::Stop => state.switch != Switch::Off,
            Command::Drain => state.switch == Switch::On,
        };
        require(allowed, Action::Command, Reason::SwitchIsThere)?;
        let entered = self.enter(Action::Command, Some(component))?;
        self.world.commanded(&self.graph, component.0, command);
        self.leave(entered, true);
        Ok(())
    }

    /// G1, G4 to G6: the flow follows the state and the object of a component,
    /// in one action. The caller has checked that the command is one that
    /// [`command`](Self::command) allows.
    pub(crate) fn follow(
        &mut self,
        component: ComponentId,
        command: Option<Command>,
        object: Option<ObjectEvent>,
    ) -> Outcome {
        let c = component.0;
        let entered = self.enter(Action::Command, Some(component))?;
        if let Some(command) = command {
            self.world.commanded(&self.graph, c, command);
        }
        if matches!(object, Some(ObjectEvent::Gone | ObjectEvent::BeginsAgain)) {
            self.world.released(&self.graph, c);
        }
        if matches!(object, Some(ObjectEvent::New | ObjectEvent::BeginsAgain)) {
            self.world.begun_again(&self.graph, c);
        }
        self.leave(entered, true);
        Ok(())
    }

    /// S1, G5: these components leave the graph for good, or do so no more. A reader that waited
    /// only for such senders goes on. It is no action: the store hears nothing of it, and a crash
    /// takes it away. The model's `withWhatLeaves`.
    pub(crate) fn set_who_leaves(&mut self, who: &[(ComponentId, bool)]) {
        let before = self.world.now;
        for (component, leaves) in who {
            if let Some(state) = self.world.components.get_mut(component.0) {
                state.leaves = *leaves;
            }
        }
        self.world.after(&self.graph, before);
    }

    /// S5, A11: a component fails. It keeps its state and its position, and
    /// gives back what it had read.
    pub fn failure(&mut self, component: ComponentId) -> Outcome {
        require(
            !self.state(component)?.failed,
            Action::Failure,
            Reason::Failed,
        )?;
        let entered = self.enter(Action::Failure, Some(component))?;
        self.world.halted(&self.graph, component.0);
        if let Some(state) = self.world.components.get_mut(component.0) {
            state.failed = true;
        }
        self.leave(entered, true);
        Ok(())
    }

    /// S3: a person starts a component that is in error. By itself it then
    /// starts completely (B6).
    pub fn start_again(&mut self, component: ComponentId) -> Outcome {
        self.state(component)?;
        require(
            self.world.in_error(&self.graph, component.0),
            Action::StartAgain,
            Reason::NotInError,
        )?;
        let entered = self.enter(Action::StartAgain, Some(component))?;
        for k in self.graph.inputs(component.0) {
            if let Some(reading) = self.world.readings.get_mut(*k) {
                reading.in_error = false;
            }
        }
        self.leave(entered, true);
        Ok(())
    }

    /// S8: a component makes the buffer of one of its OUT ports larger or
    /// smaller. When that leaves the buffer over its size, the oldest records
    /// go, and a reader that had not processed them is in error.
    pub fn resize(&mut self, port: PortId, size: NonZeroUsize) -> Outcome {
        let p = self.graph.port(port).ok_or(FlowError::UnknownPort(port))?;
        require(
            !self.state(port.component)?.failed,
            Action::Resize,
            Reason::Failed,
        )?;
        let Some(buffer) = self.world.buffers.get(p) else {
            return Err(FlowError::UnknownPort(port));
        };
        require(buffer.size != size.get(), Action::Resize, Reason::SameSize)?;
        let cut = buffer.records.len().saturating_sub(size.get());
        let base = buffer
            .base
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        // L6: the last record that a reduce drops is the newest one that the store must have.
        require(
            cut == 0 || self.log.has(&self.graph, &self.world, p, base),
            Action::Resize,
            Reason::WouldDropUnstored,
        )?;
        let entered = self.enter(Action::Resize, Some(port.component))?;
        let out = self.world.behind(&self.graph, p, base);
        self.world.moved_off(&self.graph, &out);
        if let Some(buffer) = self.world.buffers.get_mut(p) {
            buffer.size = size.get();
            buffer.records.drain(..cut);
            buffer.base = base;
        }
        self.world.trimmed(&self.graph, p);
        self.leave(entered, !out.is_empty());
        Ok(())
    }

    // ---- The questions

    /// C5: the connection that the join of a component takes a record from
    /// now. None when it can take none, waits its window, or waits for the
    /// store of a logged graph (L2, L3).
    pub fn next_to_take(&self, component: ComponentId) -> Option<Connection> {
        self.require_no_action(Action::Take).ok()?;
        let k = self.may_take(component).ok()?;
        self.graph.link(k).map(|link| link.id)
    }

    /// C5: the record that a component processes next.
    pub fn next_record(&self, component: ComponentId) -> Option<NextRecord<'_, P>> {
        let state = self.world.components.get(component.0)?;
        if state.since.is_some() {
            return None;
        }
        let (_, entry) = self.world.next_in(&self.graph, component.0)?;
        let record = self
            .world
            .record(&self.graph, entry.reading, entry.number)?;
        let connection = self.graph.link(entry.reading)?.id;
        Some(NextRecord {
            connection,
            ticket: Ticket {
                connection,
                number: entry.number,
                taken: entry.taken,
            },
            record,
            late: record.source_time < state.passed,
        })
    }

    /// S7: what a component is doing.
    pub fn doing(&self, component: ComponentId) -> Result<Doing, FlowError> {
        let state = self.state(component)?;
        let doing = if state.failed || self.world.in_error(&self.graph, component.0) {
            Doing::Failed
        } else if state.switch == Switch::Off {
            Doing::Stopped
        } else if state.phase == Phase::Loading {
            Doing::Loads
        } else if state.phase == Phase::New || self.world.has_lost(&self.graph, component.0) {
            Doing::Starts
        } else if state.held {
            Doing::Waits
        } else {
            Doing::Processes
        };
        Ok(doing)
    }

    /// S7, S4: what a sender can find out about the readers of one of its OUT ports.
    pub fn readers(&self, port: PortId) -> Result<Vec<ReaderStatus>, FlowError> {
        let p = self.graph.port(port).ok_or(FlowError::UnknownPort(port))?;
        let at_the_end = self.world.would_lose(&self.graph, p);
        let mut readers = Vec::new();
        for k in self.graph.readers(p) {
            let (Some(link), Some(reading)) = (self.graph.link(*k), self.world.readings.get(*k))
            else {
                continue;
            };
            let doing = self.doing(link.id.reader)?;
            readers.push(ReaderStatus {
                connection: link.id,
                doing,
                to_process: (reading.place == crate::world::Place::Placed).then(|| {
                    self.world
                        .end_of(&self.graph, *k)
                        .saturating_sub(reading.done)
                }),
                slow: doing == Doing::Processes && at_the_end.contains(k),
            });
        }
        Ok(readers)
    }

    /// S9: the readers that a push onto the port would make lose their place now.
    pub fn would_lose(&self, port: PortId) -> Result<Vec<Connection>, FlowError> {
        let p = self.graph.port(port).ok_or(FlowError::UnknownPort(port))?;
        Ok(self.connections(&self.world.would_lose(&self.graph, p)))
    }

    /// L6: whether a step of the component that sends to these OUT ports waits
    /// for the store now, because it would drop a record that is not stored. In a
    /// memory graph no step does.
    pub fn push_waits(&self, component: ComponentId, ports: &[usize]) -> Result<bool, FlowError> {
        self.state(component)?;
        for port in ports {
            let id = PortId {
                component,
                port: *port,
            };
            let p = self.graph.port(id).ok_or(FlowError::UnknownPort(id))?;
            if self.push_would_drop_unstored(component.0, p) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// S3: the inputs that a component was too slow for. It is in error while there is one.
    pub fn inputs_in_error(&self, component: ComponentId) -> Result<Vec<Connection>, FlowError> {
        self.state(component)?;
        let inputs: Vec<usize> = self
            .graph
            .inputs(component.0)
            .iter()
            .copied()
            .filter(|k| {
                self.world
                    .readings
                    .get(*k)
                    .is_some_and(|reading| reading.in_error)
            })
            .collect();
        Ok(self.connections(&inputs))
    }

    // ---- What the actions share

    fn connections(&self, at: &[usize]) -> Vec<Connection> {
        at.iter()
            .filter_map(|k| self.graph.link(*k))
            .map(|link| link.id)
            .collect()
    }

    pub(crate) fn state(&self, component: ComponentId) -> Result<&ComponentState, FlowError> {
        self.world
            .components
            .get(component.0)
            .filter(|_| self.graph.definition(component.0).is_some())
            .ok_or(FlowError::UnknownComponent(component))
    }

    /// The record of the ticket is still in the inside buffer, from the same take.
    pub(crate) fn require_fresh(&self, ticket: Ticket) -> Outcome {
        let inside = &self.state(ticket.connection.reader)?.inside;
        if inside.iter().any(|entry| entry.taken == ticket.taken) {
            Ok(())
        } else {
            Err(FlowError::StaleTicket(ticket))
        }
    }

    /// F1, F3, S1 to S3: only a component that is normal handles data.
    pub(crate) fn require_normal(&self, component: ComponentId, action: Action) -> Outcome {
        let state = self.state(component)?;
        let reason = if state.failed {
            Reason::Failed
        } else if self.world.in_error(&self.graph, component.0) {
            Reason::InError
        } else if state.switch == Switch::Off {
            Reason::SwitchedOff
        } else if state.phase != Phase::Ready {
            Reason::NotStarted
        } else if self.world.has_lost(&self.graph, component.0) {
            Reason::LostItsPlace
        } else if state.held {
            Reason::WaitsForASender
        } else {
            return Ok(());
        };
        refused(action, reason)
    }

    /// B1 to B3: whether a component can start. S3: the graph never starts one that is in error.
    fn require_startable(&self, component: ComponentId, action: Action) -> Outcome {
        let state = self.state(component)?;
        require(
            !self.graph.is_source(component.0),
            action,
            Reason::IsASource,
        )?;
        require(state.phase == Phase::New, action, Reason::HasStarted)?;
        require(!state.failed, action, Reason::Failed)?;
        require(
            !self.world.in_error(&self.graph, component.0),
            action,
            Reason::InError,
        )?;
        require(state.switch == Switch::On, action, Reason::SwitchedOff)
    }

    /// C5: the place of the connection that the join takes from now.
    fn may_take(&self, reader: ComponentId) -> Result<usize, FlowError> {
        self.require_normal(reader, Action::Take)?;
        let state = self.state(reader)?;
        let read_ahead = self
            .graph
            .definition(reader.0)
            .map(|definition| definition.read_ahead.get())
            .ok_or(FlowError::UnknownComponent(reader))?;
        require(
            state.inside.len() < read_ahead,
            Action::Take,
            Reason::InsideBufferFull,
        )?;
        let join = self.world.join(&self.graph, reader.0);
        match join.first {
            Some(k) if self.world.rest_of_window(&self.graph, reader.0, &join) == 0 => {
                require(
                    self.may_take_record(k),
                    Action::Take,
                    Reason::RecordNotStored,
                )?;
                Ok(k)
            }
            _ => refused(Action::Take, Reason::NotNext),
        }
    }

    /// C6: a step sends zero or one record to each OUT port. The places of the ports.
    fn checked(
        &self,
        component: ComponentId,
        outputs: Vec<Output<P>>,
    ) -> Result<Vec<(usize, P)>, FlowError> {
        let mut checked: Vec<(usize, P)> = Vec::with_capacity(outputs.len());
        for output in outputs {
            let id = PortId {
                component,
                port: output.port,
            };
            let port = self.graph.port(id).ok_or(FlowError::UnknownPort(id))?;
            if checked.iter().any(|(other, _)| *other == port) {
                return Err(FlowError::TwoRecordsForOnePort(id));
            }
            checked.push((port, output.payload));
        }
        Ok(checked)
    }

    /// Says whether a reader lost its place.
    fn sent(&mut self, component: ComponentId, step: (u64, u64), outputs: Vec<(usize, P)>) -> bool {
        let mut moved_off = false;
        for (port, payload) in outputs {
            moved_off |= self
                .world
                .pushed(&self.graph, component.0, port, step, payload);
        }
        moved_off
    }

    fn set_phase(&mut self, component: ComponentId, phase: Phase) {
        if let Some(state) = self.world.components.get_mut(component.0) {
            state.phase = phase;
        }
    }

    fn set_switch(&mut self, component: ComponentId, switch: Switch) {
        if let Some(state) = self.world.components.get_mut(component.0) {
            state.switch = switch;
        }
    }

    /// Every guard of the action itself holds. In a logged graph it can still
    /// wait for the store (L2). Else it happens.
    fn enter(
        &mut self,
        action: Action,
        component: Option<ComponentId>,
    ) -> Result<Entered, FlowError> {
        self.log.may_happen(action)?;
        self.actions = self.actions.checked_add(1).ok_or(FlowError::Exhausted)?;
        Ok(Entered {
            action,
            component,
            before: self.world.now,
        })
    }

    /// What follows from the action at once. Only a change of what a component
    /// is doing has consequences for others. A record that moves has none, so
    /// it costs nothing here. L1: in a logged graph the step then goes onto the
    /// line of writes, whole.
    fn leave(&mut self, entered: Entered, consequences: bool) {
        if consequences {
            self.world.after(&self.graph, entered.before);
        }
        if entered.action.is_logged() {
            self.log.logged(&self.graph, &self.world, entered.component);
        }
    }

    // ---- What the logged graph adds to the guards. In the memory graph each of these holds.

    /// L3: a reaction is given the next record of an IN port only when the
    /// store has that record. The model's `mayTake`.
    fn may_take_record(&self, k: usize) -> bool {
        let (Some(link), Some(reading)) = (self.graph.link(k), self.world.readings.get(k)) else {
            return false;
        };
        let next = reading.read.saturating_add(1);
        !self.log.is_reaction(link.reader)
            || self.log.has(&self.graph, &self.world, link.port, next)
    }

    /// A15: a reaction takes its position in a sender's buffer, and the state
    /// of a sender, only when the store has every step of that sender. The
    /// model's `mayTakeItsPlace`.
    fn require_senders_stored(&self, component: ComponentId, action: Action) -> Outcome {
        let mut senders = self.graph.senders(component.0);
        let stored = !self.log.is_reaction(component.0)
            || senders.all(|s| self.log.has_all_of(&self.graph, &self.world, s));
        require(stored, action, Reason::SenderNotStored)
    }

    /// L6: a push onto the port would drop the oldest record of its buffer, and
    /// the store does not have that record. The model's `aPushWouldDropWhatDiskLacks`.
    fn push_would_drop_unstored(&self, component: usize, p: usize) -> bool {
        let Some(buffer) = self.world.buffers.get(p).filter(|b| L::LOGGED && b.full()) else {
            return false;
        };
        let definition = self.graph.definition(component);
        let grows = definition.is_some_and(|d| d.grows_before_push)
            && !self.world.would_lose(&self.graph, p).is_empty();
        let oldest = buffer.base.saturating_add(1);
        !grows && !self.log.has(&self.graph, &self.world, p, oldest)
    }

    /// L6: the next step of the component waits for the store.
    fn require_pushes(&self, component: ComponentId, ports: &[(usize, P)], a: Action) -> Outcome {
        let mut ports = ports.iter().map(|(p, _)| *p);
        let waits = ports.any(|p| self.push_would_drop_unstored(component.0, p));
        require(!waits, a, Reason::WouldDropUnstored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flow_that_cannot_count_its_actions_refuses_the_next_one() {
        let source = crate::ComponentDefinition {
            start: Start::Empty,
            switched_on: true,
            grows_before_push: false,
            window: 0,
            read_ahead: NonZeroUsize::MIN,
            ports: Vec::new(),
        };
        let mut flow: Flow<()> = Flow::new(Graph::new(vec![source], []).expect("a graph"));
        flow.actions = u64::MAX - 1;
        assert_eq!(flow.create(ComponentId(0), 1, Vec::new()), Ok(()));
        let before = flow.clone();
        assert_eq!(
            flow.create(ComponentId(0), 2, Vec::new()),
            Err(FlowError::Exhausted)
        );
        assert_eq!(flow, before);
    }
}
