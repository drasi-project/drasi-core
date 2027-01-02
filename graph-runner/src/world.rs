// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one place that takes actions on the flow. Everything here is behind the
//! lock of [`Shared`](crate::shared::Shared): it computes and never waits.

mod commit;
mod edges;
pub(crate) mod epochs;
mod exchange;
mod flow;
mod from_store;
mod idle;
mod load;
mod notices;
mod on_the_line;
mod replan;
mod sender_back;
mod watched;
mod without_a_plan;

use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    ops::Deref,
    sync::{Arc, Weak},
    time::Duration,
};

use drasi_contracts::{
    contract::{
        graph_side::{self, MarkRecord, ReadInPort, ReadOutPort, ReadPorts, StepWrites},
        Activity, Change, Changes, ComponentId, ComponentObject, Error, GraphTime, InPort,
        IndexHandle, Need, OutPortSpec, Ports, PushError, Reader, Record, RecordId, SourceTime,
        StopMode,
    },
    Role,
};
use drasi_graph_flow::{
    Action, Command, ComponentDefinition, ComponentId as Place, Connection, Doing, Due, FlowError,
    GraphError, Lifecycle, NextRecord, Object, Output, Phase, PortId, ReaderStatus, Reason, Report,
    Switch, Ticket,
};
use serde_json::Value;
use tokio::{
    sync::{mpsc::UnboundedSender, watch},
    time::Instant,
};

use crate::{
    index::Indexes,
    rate::Rate,
    session::Session,
    shared::drop_caught,
    state::Store,
    transforms::Form,
    turns::Waits,
    watch::{Hears, Refused, Trace},
    BufferGauges, BuiltObject, ComponentFlow, ComponentGauges, ComponentPlan, ComponentPorts,
    EndedBy, Event, Failure, InPortNow, IndexStore, Input, LostInput, ObjectNumber, Observed,
    OutPortNow, ReaderGauge, Returned, RunnerError, SettingsAnswer, Start, StartedBy, StateRead,
    StateWrites, StoreCall,
};

pub(crate) use commit::{asks_for, handle_of};
pub(crate) use edges::Answer;
use edges::NotYet;
pub(crate) use exchange::Staged;
use flow::Flow;
pub(crate) use load::{Ask, Asked, Given, Load, Part, PortLog};
pub(crate) use on_the_line::{Cause, ToStore, With};
use on_the_line::{OnTheLine, Rest};

/// A record in the buffer of an OUT port. It is stored once (C2): every reader
/// gets the same id and the same changes.
#[derive(Clone)]
pub(crate) struct Stored {
    pub(crate) id: RecordId,
    pub(crate) changes: Arc<[Change]>,
    /// Where the record stands in the log of the outside system that its source
    /// reads, when the source said it (B4).
    pub(crate) log_position: Option<u64>,
    /// None when nobody wants to know it, for a notice, and for a record that an earlier process
    /// left in the log: no stored form has this.
    pub(crate) origin: Option<Arc<Origin>>,
}

/// What goes with a record for the watcher of the graph. All records of a push have one together,
/// and a step that nobody follows gives the one of its record to what it sends.
#[derive(Default)]
pub(crate) struct Origin {
    /// When the graph took the push that the record comes from, as [`World::looked_at`] says a
    /// time. None when nobody wants to know it, and for what comes from a notice or from a record
    /// that an earlier process left in the log.
    pub(crate) accepted: Option<u64>,
    pub(crate) trace: Trace,
}

impl Drop for Origin {
    /// The flow drops its records under the lock, and what a trace has is of the host.
    fn drop(&mut self) {
        if let Trace::Of(given) = std::mem::take(&mut self.trace) {
            drop_caught(given);
        }
    }
}

/// The IN port at which a connection ends, by its name.
#[derive(Clone)]
struct EndsAt {
    name: Arc<str>,
    /// Its place in the list of IN ports, or of ports for notices, that the watcher was asked
    /// about. Nobody looks at it when nobody hears of the component.
    number: usize,
}

impl Deref for EndsAt {
    type Target = str;

    fn deref(&self) -> &str {
        &self.name
    }
}

/// One component of the graph.
struct Node {
    id: ComponentId,
    /// No other component of the graph has it, also not one that gets the place later.
    number: u64,
    /// C9: its epochs count after this one.
    epochs_after: u64,
    name: Arc<str>,
    /// How many times a call gave it another name.
    renames: u64,
    /// The one that the flow was told (L3).
    role: Role,
    ports: Arc<Form>,
    start: Start,
    /// The components that read it.
    readers: Vec<Place>,
    /// The place of its first buffer in the world of the flow.
    first_buffer: usize,
    state: Store,
    object: Option<Object>,
    /// G6, G10: `object` is disposed, and its data waits for the next one. Only in a memory graph,
    /// where the flow has no such state: it still names the object, because the data goes with it.
    data_waits: bool,
    /// The task that has the object. No two have the same number.
    work: Option<u64>,
    /// Its work got something to do, and has not asked for more since. The flow can have taken
    /// that back (A8, A11), and the call of the component still goes on.
    in_a_call: bool,
    /// It has been Running, with this object or an earlier one.
    has_run: bool,
    /// It has begun, and has made something since that goes when it begins again with nothing.
    has_begun: bool,
    /// The object goes back when the component has ceased.
    leaving: bool,
    /// Its work failed after its last start, and the flow has stopped it (S5). Or the graph says
    /// that it is Failed ([`World::is_failed`]), and then only S7 depends on it.
    failed: bool,
    /// S3, B4: the inputs that it lost its place at in a load: the present state was
    /// older than the oldest record that the sender still had. The flow knows nothing of
    /// that, so the error is here until a person starts the component (G9). It is for the IN
    /// port, whoever sends on it, so it stays when the connection goes.
    lost_at_the_load: Vec<LostInput>,
    /// The graph has not failed it for that error yet, so its next start does (G9).
    owes_its_error: bool,
    /// S8: the sizes of its plan for buffers that the store of a logged graph had with another
    /// size. The flow has not taken them yet.
    sizes: Vec<(PortId, NonZeroUsize)>,
    /// G9: the IN ports for which the store of a logged graph has such an error.
    stored_error: Vec<Arc<str>>,
    /// What the controller keeps with the data of the component ([`World::built`]). An erase
    /// leaves it here, because the component that begins again after it has the same one.
    record: Option<Arc<[u8]>>,
    /// No write of a logged graph has this record yet.
    record_is_new: bool,
    /// S7: the inputs that the controller knows it to be slow for.
    slow_for: Vec<Connection>,
    /// S3: how many inputs in error the controller knows of, from the time in which the
    /// component did not work.
    told_lost: usize,
    /// Its state store panicked in a write or a clear, so nobody knows what it has.
    torn: bool,
    /// The `run` of a source that has not ended: only its pushes are taken.
    run: Option<u64>,
    rate: Rate,
    /// The load of its starting data (B2, B3). The last one stays here.
    loading: Option<load::Loading>,
    /// What readers that start ask of it.
    asks: Vec<Ask>,
    /// How many of the asks its work is answering.
    answering: usize,
    /// How many of these are streams of a bootstrap provider.
    streams: usize,
    /// B4: its starting data has every change of this sender up to this position
    /// in the sender's log, so it passes over such records.
    has_up_to: BTreeMap<Connection, u64>,
    /// What it said of its log, for each OUT port.
    logs: Vec<load::PortLog>,
    /// The IN ports of its present object.
    inputs: Vec<InPort>,
    /// C10: the notices that it has asked for. They are kept and lost with its state.
    notices: notices::Notices,
    /// C10: the sender of its notices, when it has a port for them.
    notice_sender: Option<Place>,
    index: Option<commit::Index>,
    /// The indexes that an object or a prepared plan of it can have.
    indexes: Vec<Weak<Indexes>>,
    /// The plan that it got last. The sender of notices has none, and neither has a place
    /// holder.
    plan: Option<Box<ComponentPlan>>,
    /// It is a place holder ([`without_a_plan`]).
    has_no_plan: bool,
    /// The session of a step is being committed, in a memory graph.
    commits: bool,
    /// What was asked during that commit.
    put_off: Vec<commit::PutOff>,
    /// New settings that its object has not answered yet, the oldest first.
    settings: VecDeque<Value>,
    /// Since when the object has the oldest of them.
    settings_since: Option<Instant>,
    /// L2: a step, a push or another piece of its work was refused since the last answer of the
    /// store, and is asked again.
    waits_for_the_store: bool,
    /// Why the component waits to take its place, although it is Running and its switch is on.
    not_yet: Option<NotYet>,
    /// Who hears what happens to its data. None: nobody, as for the sender of its notices.
    hears: Option<Arc<Hears>>,
    /// Wakes the work of the component, which then looks at the flow again.
    turn: watch::Sender<()>,
}

impl Node {
    fn new(id: ComponentId, name: impl Into<Arc<str>>, role: Role, ports: impl Into<Form>) -> Self {
        let ports = ports.into();
        Self {
            id,
            number: 0,
            epochs_after: 0,
            name: name.into(),
            renames: 0,
            role,
            start: Start::default(),
            readers: Vec::new(),
            first_buffer: 0,
            state: Store::new(None),
            object: None,
            data_waits: false,
            work: None,
            in_a_call: false,
            has_run: false,
            has_begun: false,
            leaving: false,
            failed: false,
            lost_at_the_load: Vec::new(),
            owes_its_error: false,
            sizes: Vec::new(),
            stored_error: Vec::new(),
            record: None,
            record_is_new: false,
            slow_for: Vec::new(),
            told_lost: 0,
            torn: false,
            run: None,
            rate: Rate::default(),
            loading: None,
            asks: Vec::new(),
            answering: 0,
            streams: 0,
            has_up_to: BTreeMap::new(),
            logs: vec![load::PortLog::default(); ports.out_ports().len()],
            inputs: Vec::new(),
            notices: BTreeMap::new(),
            notice_sender: None,
            index: None,
            indexes: Vec::new(),
            plan: None,
            has_no_plan: false,
            commits: false,
            put_off: Vec::new(),
            settings: VecDeque::new(),
            settings_since: None,
            waits_for_the_store: false,
            not_yet: None,
            hears: None,
            turn: watch::Sender::new(()),
            ports: Arc::new(ports),
        }
    }

    /// S7: what it does, when the flow says this of it.
    fn activity(&self, doing: Doing) -> Activity {
        match doing {
            _ if self.failed => Activity::Failed,
            Doing::Processes => Activity::Processing,
            Doing::Loads | Doing::Starts => Activity::Loading,
            Doing::Waits => Activity::WaitingForSender,
            Doing::Stopped => Activity::Stopped,
            Doing::Failed => Activity::Failed,
        }
    }
}

/// Whom a graph's side was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// The component with this number, to build an object with.
    Component(u64),
    /// The task with this number, until its work has ended.
    Work(u64),
}

/// What the work of a component does next.
pub(crate) enum Next {
    /// It gives these new settings to the object.
    Settings(Value),
    /// It gives this record to the component. For who hears of the step: the number of the IN
    /// port, [`World::looked_at`], and [`Stored::origin`].
    Step((Ticket, usize), (u64, Option<Arc<Origin>>), Record),
    /// It loads its starting data.
    Load(Load),
    /// It empties the index, because the component has begun again. The number is
    /// for [`World::index_cleared`].
    Clear(u64, IndexHandle),
    /// It waits for its turn. When its join waits for a sender that lags (C5), or
    /// a notice will be due (C10), it looks again after this time too.
    Wait(Option<Duration>),
    /// L2: it waits at the line, where it has a number.
    AtTheLine(Waits),
}

pub(crate) struct World {
    flow: Flow,
    /// What was taken and waits for the line of writes. Always empty in a memory graph.
    rest: VecDeque<Rest>,
    /// None in a memory graph.
    line: Option<Box<OnTheLine>>,
    /// By the place of the component in the flow.
    nodes: Vec<Option<Node>>,
    /// C9: the epochs in the ids of this process.
    epochs: epochs::Epochs,
    places: BTreeMap<ComponentId, Place>,
    /// The IN port that each connection ends at.
    in_ports: BTreeMap<Connection, EndsAt>,
    /// The inputs of the definition that a logged graph did not begin with, because a component
    /// at an end had no plan.
    not_connected: Vec<Input>,
    events: UnboundedSender<Event>,
    /// How many events were told.
    told: u64,
    observer: Option<UnboundedSender<Observed>>,
    /// What the watcher of the runner is told, when there is one.
    watching: Option<watched::Watching>,
    /// G6: the components that began again with the first write of a logged graph, until the
    /// watcher is told.
    began_at_first: Vec<Place>,
    /// The last number that an object or a `run` got.
    last_number: u64,
    /// How long the clock had counted at the last look at the flow, in nanoseconds. It was read
    /// before the lock was taken. A step is timed from one look to another, so it reads no
    /// clock itself.
    pub(crate) looked_at: u64,
    /// The Graph Time up to which the flow has its ticks, in milliseconds.
    ticked: u64,
    /// The ticks that the flow has not taken: in a logged graph it counts none in the middle
    /// of an action.
    ticks_left: u64,
    /// The components whose state store has panicked. They fail before anything
    /// else happens.
    broken: Vec<(Place, Error)>,
    /// What is to be dropped without the lock.
    thrown_away: Vec<Box<dyn Any + Send>>,
    /// The runner is closed: nothing works, and no call is taken.
    closed: bool,
}

/// The longest wait for the end of a window or for a notice without a look at the
/// clock, in milliseconds. The Graph Time can go forward faster than the clock of
/// the runtime (C8).
const LONGEST_WAIT: u64 = 1_000;

fn names_of(ports: &[OutPortSpec]) -> Vec<String> {
    ports.iter().map(|port| port.name().to_owned()).collect()
}

impl World {
    pub(crate) fn new(
        events: UnboundedSender<Event>,
        observer: Option<UnboundedSender<Observed>>,
        made_at: GraphTime,
    ) -> Result<Self, RunnerError> {
        Ok(Self {
            flow: Flow::memory()?,
            rest: VecDeque::new(),
            line: None,
            nodes: Vec::new(),
            epochs: epochs::Epochs::new(made_at),
            places: BTreeMap::new(),
            in_ports: BTreeMap::new(),
            not_connected: Vec::new(),
            events,
            told: 0,
            observer,
            watching: None,
            began_at_first: Vec::new(),
            last_number: 0,
            looked_at: 0,
            ticked: 0,
            ticks_left: 0,
            broken: Vec::new(),
            thrown_away: Vec::new(),
            closed: false,
        })
    }

    /// C5: one tick of the whole flow for each millisecond since the last call, while a
    /// record is younger than the window of a reader, or a join has worked for less than
    /// its window.
    pub(crate) fn tick_to(&mut self, now: u64) {
        let due = now.saturating_sub(self.ticked);
        self.ticked = self.ticked.max(now);
        if !self.is_free() {
            self.ticks_left = self.ticks_left.saturating_add(due);
            return;
        }
        let due = due.saturating_add(std::mem::take(&mut self.ticks_left));
        // The flow refuses a tick that would change nothing.
        if let Ok(ticks @ 1..) = self.flow.tick_by(due) {
            self.observe(|| Observed::Tick(ticks));
        }
    }

    /// The Graph Time of the last look at the flow. A look is made with each lock, so
    /// this is the time now, and it is in the order of what happens to the flow.
    fn now(&self) -> GraphTime {
        GraphTime::from_millis(self.ticked)
    }

    pub(crate) fn thrown_away(&mut self) -> Vec<Box<dyn Any + Send>> {
        std::mem::take(&mut self.thrown_away)
    }

    /// The runner goes away, and no side of it does anything any more.
    pub(crate) fn ends(&mut self) {
        self.closed = true;
        self.line_is_over();
        for node in self.nodes.iter_mut().flatten() {
            (node.work, node.run) = (None, None);
        }
    }

    /// How many events were told until now.
    pub(crate) fn events_told(&self) -> u64 {
        self.told
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    // ---- What the methods share

    pub(crate) fn place(&self, id: &ComponentId) -> Result<Place, RunnerError> {
        let place = self.places.get(id).copied();
        place.ok_or_else(|| RunnerError::UnknownComponent(id.clone()))
    }

    fn node(&self, at: Place) -> Result<&Node, FlowError> {
        let node = self.nodes.get(at.0).and_then(Option::as_ref);
        node.ok_or(FlowError::UnknownComponent(at))
    }

    fn node_mut(&mut self, at: Place) -> Result<&mut Node, FlowError> {
        let node = self.nodes.get_mut(at.0).and_then(Option::as_mut);
        node.ok_or(FlowError::UnknownComponent(at))
    }

    fn tell(&mut self, event: Event) {
        self.told += 1;
        // A controller that has gone needs no events. An object in one is dropped
        // without the lock.
        if let Err(event) = self.events.send(event) {
            self.thrown_away.push(Box::new(event));
        }
    }

    fn name(&self, at: Place) -> Result<String, FlowError> {
        Ok(self.node(at)?.name.to_string())
    }

    fn observe(&self, what: impl FnOnce() -> Observed) {
        if let Some(observer) = &self.observer {
            let _ = observer.send(what());
        }
    }

    fn number(&mut self) -> u64 {
        self.last_number += 1;
        self.last_number
    }

    /// Something other than a record has changed, which can matter to any
    /// component. Each that can begin does so here, in the same moment, so that
    /// it misses no record that is pushed after it (B1, B6, B7).
    fn settle(&mut self) -> Result<(), RunnerError> {
        match self.rest.is_empty() {
            true => self.settles(),
            false => self.follows(Rest::Settle),
        }
    }

    fn settles(&mut self) -> Result<(), RunnerError> {
        if !self.is_free() {
            // What it looks at can be a half of an action.
            self.leaves_for_later(Rest::Settle);
            return Ok(());
        }
        self.tells_loads_that_ended();
        self.gives_back_what_no_load_ends();
        // Two readers can lose their place at one push. The flow follows both first.
        let mut again = self.flow.is_behind().is_none();
        while std::mem::take(&mut again) {
            for at in (0..self.nodes.len()).map(Place) {
                again |= self.begins(at)?;
            }
            if !self.rest.is_empty() {
                // The beginning of one waits for the line, and this comes again after it.
                break;
            }
            for (at, error) in std::mem::take(&mut self.broken) {
                self.fails(at, Failure::State(error))?;
            }
        }
        for at in (0..self.nodes.len()).map(Place) {
            let waits = self.nodes[at.0].as_ref();
            let waits = waits.is_some_and(|node| !node.sizes.is_empty());
            // The flow follows everyone first, and this comes again after that.
            if waits && self.rest.is_empty() && self.flow.is_behind().is_none() {
                self.takes_the_sizes_of_its_plan(at)?;
            }
        }
        for node in self.nodes.iter().flatten() {
            node.turn.send_replace(());
        }
        Ok(())
    }

    /// Returns whether the component began, or began again.
    fn begins(&mut self, at: Place) -> Result<bool, FlowError> {
        let Ok(node) = self.node_mut(at) else {
            return Ok(false);
        };
        node.not_yet = None;
        let node_fails = node.failed || node.owes_its_error;
        match self.flow.doing(at)? {
            // G9: the graph is about to fail it for its error.
            Doing::Starts if node_fails => return Ok(false),
            Doing::Starts => {}
            Doing::Loads if self.has_read_its_data(at)? => return self.takes_its_place(at),
            _ => return Ok(false),
        }
        let is_new = self.phase(at) == Some(Phase::New);
        if is_new && self.node(at)?.start == Start::Empty {
            return self.takes_its_place(at);
        }
        // Asked before anything of the component is emptied.
        if !(self.has_room() || (is_new && self.is_free())) {
            self.leaves_for_later(Rest::Settle);
            return Ok(false);
        }
        if !is_new {
            // B6: it throws away all its state.
            if let Err(error) = self.empties(at)? {
                self.broken.push((at, error));
                return Ok(false);
            }
            let before = self.on_the_line();
            self.flow.restart(at)?;
            self.is_erased(at, before, true)?;
            self.observe(|| Observed::Restart(at));
            self.begins_with_nothing(at)?;
            self.numbers_anew(at)?;
            return Ok(true);
        }
        self.begins_to_load(at)
    }

    /// The component has its place on its inputs. The sender of its notices has the same id, and
    /// is nothing that a controller knows.
    fn tells_ready(&mut self, at: Place) -> Result<(), FlowError> {
        if !self.is_a_sender_of_notices(at) {
            let component = self.node(at)?.id.clone();
            self.tell(Event::Ready { component });
        }
        Ok(())
    }

    /// The component has no state any more. The inner error is the one of its store.
    fn empties(&mut self, at: Place) -> Result<Result<(), Error>, FlowError> {
        let (old, emptied) = self.node(at)?.state.clear();
        self.thrown_away.push(Box::new(old));
        self.node_mut(at)?.torn = emptied.is_err();
        Ok(emptied)
    }

    /// The changes of the state of one step or one push. The inner error is the one of the store: what
    /// it has is not known then.
    fn writes(&mut self, at: Place, writes: StateWrites) -> Result<Result<(), Error>, FlowError> {
        let node = self.node_mut(at)?;
        let written = node.state.write(writes);
        node.torn |= written.is_err();
        Ok(written)
    }

    /// The same for a call of the controller, which is refused when it fails.
    fn must_empty(&mut self, at: Place) -> Result<(), RunnerError> {
        let emptied = self.empties(at)?;
        let component = self.name(at)?;
        emptied.map_err(|error| RunnerError::State { component, error })
    }

    /// The output of the component begins again, and so does its index.
    fn numbers_anew(&mut self, at: Place) -> Result<(), FlowError> {
        let node = self.node_mut(at)?;
        // B4: a source numbers its log anew, so it may begin at an older place.
        node.logs.fill(load::PortLog::default());
        node.notices.clear();
        node.lost_at_the_load.clear();
        node.owes_its_error = false;
        node.slow_for.clear();
        node.told_lost = 0;
        self.index_is_to_clear(at)
    }

    fn wake_readers(&self, of: Place) {
        let readers = self.node(of).map(|node| node.readers.as_slice());
        for reader in readers.unwrap_or_default() {
            if let Ok(node) = self.node(*reader) {
                node.turn.send_replace(());
            }
        }
    }

    fn lifecycle(&self, at: Place) -> Result<Lifecycle, FlowError> {
        Ok(self.flow.joint(at)?.lifecycle)
    }

    /// The flow follows a component (G1 to G9).
    fn report(&mut self, at: Place, lifecycle: Lifecycle) -> Result<(), RunnerError> {
        let object = self.node(at)?.object;
        self.follows(Rest::Report(at, Report { lifecycle, object }))
    }

    fn reports(&mut self, at: Place, report: Report) -> Result<(), RunnerError> {
        match self.hears(at, report)? {
            true => self.settle(),
            false => Ok(()),
        }
    }

    /// The same without a look at the other components. Returns false when a part of it waits for
    /// the store.
    fn hears(&mut self, at: Place, report: Report) -> Result<bool, RunnerError> {
        let (before, epoch) = (self.on_the_line(), self.epoch_of_the_flow(at));
        let followed = self.flow.changed(at, report);
        // The flow can have followed the object before it waits for the store.
        let ends_a_life =
            report.lifecycle == Lifecycle::NotInGraph || self.epoch_of_the_flow(at) > epoch;
        if self.on_the_line() > before {
            match ends_a_life {
                true => self.is_erased(at, before, report.lifecycle != Lifecycle::NotInGraph)?,
                false => self.error_has_ended(at, before)?,
            }
        }
        let due = match followed {
            // LG1: the flow has done a part of it, and takes the same report again.
            Err(error) if flow::waits(&error) => {
                self.observe(|| Observed::Changed {
                    component: at,
                    report,
                    due: None,
                });
                self.leaves_for_later(Rest::Report(at, report));
                return Ok(false);
            }
            due => due?,
        };
        self.observe(|| Observed::Changed {
            component: at,
            report,
            due: Some(due),
        });
        if due == Due::FailForItsError {
            let inputs = self.lost_inputs(at)?;
            self.stops_for(at, Failure::LostItsPlace(inputs))?;
        }
        Ok(true)
    }

    /// S5: a failure stops the component in the flow in the moment in which it
    /// happens, as a stop with `StopMode::Abort` does, so its readers take nothing
    /// that was sent later (S1). Its object goes back as soon as its work is dropped.
    fn stops_for(&mut self, at: Place, failure: Failure) -> Result<(), RunnerError> {
        self.tells_failure(at, failure)?;
        self.moves(at, Lifecycle::Stopping { abort: true }, false)
    }

    /// The controller hears of one failure at most, and the object goes back.
    pub(crate) fn tells_failure(&mut self, at: Place, failure: Failure) -> Result<(), FlowError> {
        let lost = self.flow.inputs_in_error(at)?.len();
        let node = self.node_mut(at)?;
        if !std::mem::replace(&mut node.failed, true) {
            node.told_lost = lost;
            (node.leaving, node.run) = (true, None);
            let component = node.id.clone();
            // S3: the flow has given up a load already whose place a push took.
            let loads = node.start != Start::Empty && !self.is_ready(at);
            self.tell(Event::Failed {
                component,
                failure,
                loads,
            });
        }
        Ok(())
    }

    fn lost_inputs(&self, at: Place) -> Result<Vec<LostInput>, FlowError> {
        self.named_inputs(self.flow.inputs_in_error(at)?)
    }

    fn named_inputs(&self, inputs: Vec<Connection>) -> Result<Vec<LostInput>, FlowError> {
        let lost = inputs.into_iter().map(|connection| {
            Ok(LostInput {
                port: self.in_port(connection).to_string(),
                sender: self.node(connection.from.component)?.name.to_string(),
            })
        });
        lost.collect()
    }

    /// The inputs of [`Node::lost_at_the_load`], each with the one that sends on it now.
    fn lost_at_the_load(&self, at: Place) -> Result<Vec<LostInput>, FlowError> {
        let mut lost = self.node(at)?.lost_at_the_load.clone();
        for it in &mut lost {
            if let Some(input) = self.input_at(at, &it.port) {
                it.sender = self.node(input.from.component)?.name.to_string();
            }
        }
        Ok(lost)
    }

    fn in_port(&self, connection: Connection) -> Arc<str> {
        let port = self.in_ports.get(&connection);
        port.map_or_else(Arc::default, |port| port.name.clone())
    }

    /// A push or a reduce of `sender` has happened. The flow follows the readers
    /// that lost their place before anything else happens (G9).
    fn sent(&mut self, sender: Place) -> Result<(), RunnerError> {
        self.wake_readers(sender);
        self.tells_who_lost(sender);
        // Each push and each step comes here, so nothing is made for the rest of a call that
        // there is none of.
        match self.rest.is_empty() {
            true => self.follows_who_lost(sender),
            false => self.follows(Rest::Sent(sender)),
        }
    }

    fn follows_who_lost(&mut self, sender: Place) -> Result<(), RunnerError> {
        while let Some(reader) = self.flow.is_behind() {
            self.report(reader, self.lifecycle(reader)?)?;
            if !self.rest.is_empty() {
                self.leaves_for_later(Rest::Sent(sender));
                return Ok(());
            }
        }
        // S7: a reader that lost its place in a drain is in error too, and nothing
        // about its state changes before it is at rest. Its own readers wait from now on.
        // Its drain is over and not whole, so the controller hears of it.
        for reader in self.node(sender)?.readers.clone() {
            let stops = matches!(self.lifecycle(reader)?, Lifecycle::Stopping { .. });
            if stops && self.flow.is_in_error(reader)? {
                if self.node(reader)?.work.is_some() {
                    let inputs = self.lost_inputs(reader)?;
                    self.tells_failure(reader, Failure::LostItsPlace(inputs))?;
                }
                self.wake_readers(reader);
            }
        }
        self.tells_who_is_behind(sender)
    }

    /// S7, S3: the controller hears which readers of `sender` are slow now, and which lost
    /// their place without work.
    fn tells_who_is_behind(&mut self, sender: Place) -> Result<(), RunnerError> {
        for port in 0..self.node(sender)?.ports.out_ports().len() {
            let component = sender;
            let port = PortId { component, port };
            // Nobody is slow while the buffer has room, and this costs nothing then.
            for connection in self.flow.would_lose(port)? {
                let node = self.node(connection.reader)?;
                let is_new = !node.slow_for.contains(&connection);
                let processes = self.flow.doing(connection.reader)? == Doing::Processes;
                if !is_new || !processes || self.is_for_notices(connection) {
                    continue;
                }
                let input = self.named_inputs(vec![connection])?.pop();
                let node = self.node_mut(connection.reader)?;
                node.slow_for.push(connection);
                let component = node.id.clone();
                self.tells_slow(connection);
                if let Some(input) = input {
                    self.tell(Event::IsSlow { component, input });
                }
            }
        }
        for reader in self.node(sender)?.readers.clone() {
            let node = self.node(reader)?;
            if node.work.is_some() || !self.flow.is_in_error(reader)? {
                continue;
            }
            let inputs = self.lost_inputs(reader)?;
            let node = self.node_mut(reader)?;
            if inputs.len() > std::mem::replace(&mut node.told_lost, inputs.len()) {
                let component = node.id.clone();
                self.tell(Event::LostItsPlace { component, inputs });
            }
        }
        Ok(())
    }

    /// The component has done a step, and is not slow any more when it has processed
    /// everything of the sender.
    fn may_have_caught_up(&mut self, at: Place, port: PortId) -> Result<(), FlowError> {
        if self.node(at)?.slow_for.is_empty() {
            return Ok(());
        }
        let done = self.flow.readers(port)?.into_iter();
        let done = done.filter(|status| status.to_process == Some(0));
        let done: Vec<_> = done.map(|status| status.connection).collect();
        let node = self.node_mut(at)?;
        node.slow_for
            .retain(|connection| !done.contains(connection));
        Ok(())
    }

    fn port(&self, at: Place, port: &str) -> Result<PortId, PushError> {
        let ports = self.node(at).map(|node| node.ports.out_ports());
        let mut ports = ports.unwrap_or_default().iter();
        let place = ports.position(|declared| declared.name() == port);
        let port = place.ok_or_else(|| PushError::NoSuchPort {
            port: port.to_owned(),
        })?;
        Ok(PortId {
            component: at,
            port,
        })
    }

    // ---- The plumbing: what the controller says

    pub(crate) fn add(
        &mut self,
        plan: ComponentPlan,
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        match self.takes_a_call() {
            Ok(()) => self.adds(plan, hears),
            Err(error) => {
                self.thrown_away.push(Box::new(plan));
                Err(error)
            }
        }
    }

    /// The same as a part of a call that was taken: it needs no room on the line. `hears` is the
    /// answer of the watcher, when it was asked about the ports of this plan.
    fn adds(&mut self, plan: ComponentPlan, hears: Option<Arc<Hears>>) -> Result<(), RunnerError> {
        let form = match self.require_a_good_plan(&plan) {
            Ok(form) => form,
            Err(error) => {
                // Its stores are code of the host.
                self.thrown_away.push(Box::new(plan));
                return Err(error);
            }
        };
        let definition = plan.definition();
        let kept = plan.clone();
        let mut node = Node::new(plan.id.clone(), plan.name, plan.role, form);
        node.plan = Some(Box::new(kept));
        node.start = plan.start;
        node.state = Store::new(plan.state);
        node.index = self.index_for(&node.id, &node.ports, plan.index);
        let at = self.add_node(node, definition)?;
        self.places.insert(plan.id, at);
        self.is_heard_by(at, hears);
        self.report(at, Lifecycle::AtRest)?;
        self.add_sender_of_notices(at, plan.switched_on)
    }

    /// C7: a store that the component does not ask for is not touched. In a logged graph the
    /// log is asked for the indexes later, in the work of the component.
    fn index_for(
        &mut self,
        component: &ComponentId,
        ports: &Ports,
        index: Option<IndexStore>,
    ) -> Option<commit::Index> {
        let has_archive = commit::asks_for(ports, Need::Archive);
        if let Some(line) = &self.line {
            let asks = has_archive || commit::asks_for(ports, Need::IndexStore);
            return asks.then(|| commit::Index::new(line.indexes(component), has_archive));
        }
        match index {
            Some(index) if has_archive || commit::asks_for(ports, Need::IndexStore) => {
                Some(commit::Index::new(Indexes::of_the_host(index), has_archive))
            }
            index => {
                self.thrown_away.push(Box::new(index));
                None
            }
        }
    }

    fn require_a_good_plan(&self, plan: &ComponentPlan) -> Result<Form, RunnerError> {
        if self.places.contains_key(&plan.id) {
            return Err(RunnerError::IsThere(plan.id.clone()));
        }
        self.require_what_it_names(plan)
    }

    /// The sizes, the needs, the bootstrap provider and the transforms of a plan. It returns
    /// the ports with their transforms.
    fn require_what_it_names(&self, plan: &ComponentPlan) -> Result<Form, RunnerError> {
        let outs = plan.ports.out_ports();
        let unknown = |name: &&String| !outs.iter().any(|port| port.name() == **name);
        if let Some(port) = plan.buffers.keys().find(unknown) {
            return Err(RunnerError::NoSuchPort {
                component: plan.name.clone(),
                port: port.clone(),
            });
        }
        if self.line.is_some() {
            if plan.state.is_some() || plan.index.is_some() {
                return Err(RunnerError::HasItsOwnStore(plan.name.clone()));
            }
        } else if let Some(need) = plan.lacks() {
            return Err(RunnerError::Lacks {
                component: plan.name.clone(),
                need,
            });
        }
        if let Start::FromProvider(provider) = &plan.start {
            self.place(provider)?;
        }
        Form::build(&plan.name, &plan.ports, &plan.transforms)
    }

    fn add_node(
        &mut self,
        mut node: Node,
        definition: ComponentDefinition,
    ) -> Result<Place, RunnerError> {
        self.definition_changes();
        let is_reaction = node.role == Role::Reaction;
        let at = match self.flow.add_component(definition.clone(), is_reaction) {
            Ok(at) => at,
            Err(error) => {
                self.thrown_away.push(Box::new(node));
                return Err(error.into());
            }
        };
        self.observe(|| Observed::Added {
            component: at,
            name: node.name.to_string(),
            id: node.id.clone(),
            is_for_notices: self.places.contains_key(&node.id),
            out_ports: names_of(node.ports.out_ports()),
            definition,
            is_reaction,
        });
        node.number = self.number();
        node.epochs_after = self.epochs.given();
        if self.nodes.len() <= at.0 {
            self.nodes.resize_with(at.0 + 1, || None);
        }
        self.nodes[at.0] = Some(node);
        self.place_buffers();
        Ok(at)
    }

    /// The buffers of the flow are in the order of the components.
    fn place_buffers(&mut self) {
        let mut next = 0;
        for node in self.nodes.iter_mut().flatten() {
            node.first_buffer = next;
            next += node.ports.out_ports().len();
        }
    }

    pub(crate) fn remove(&mut self, at: Place) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.require_no_work(at)?;
        self.require_no_start_from(at)?;
        let node = self.node(at)?;
        let id = node.id.clone();
        // The log can have something of the sender of its notices alone.
        let of_its_sender_alone = self.log_has_something_of(at) && !self.has_data(at)?;
        if node.has_no_plan || of_its_sender_alone {
            self.erases_and_removes(at)?;
        } else {
            self.removes(at)?;
            self.settle()?;
        }
        let its = |input: &Input| input.reader == id || input.sender == id;
        self.not_connected.retain(|input| !its(input));
        Ok(())
    }

    /// The same as a part of a call that was taken: it needs no room on the line, and the call
    /// ends with a look at all components.
    fn removes(&mut self, at: Place) -> Result<(), RunnerError> {
        let epoch = self.epoch(at);
        self.definition_changes();
        match self.flow.remove_component(at) {
            Err(GraphError::HasAnObject(_)) => {
                return Err(RunnerError::HasAnObject(self.name(at)?))
            }
            Err(GraphError::HasAReader(connection)) => {
                return Err(RunnerError::HasAReader {
                    component: self.name(at)?,
                    reader: self.name(connection.reader)?,
                })
            }
            removed => removed?,
        }
        self.observe(|| Observed::Removed(at));
        self.epochs.left(epoch);
        if let Some(node) = self.nodes.get_mut(at.0).and_then(Option::take) {
            self.places.remove(&node.id);
            let sender = node.notice_sender;
            // It has code of the host, which goes after the lock is open, also after an error.
            self.thrown_away.push(Box::new(node));
            // It has no reader any more, and no object since its component has none.
            if let Some(sender) = sender {
                let epoch = self.epoch(sender);
                self.flow.remove_component(sender)?;
                self.epochs.left(epoch);
                self.observe(|| Observed::Removed(sender));
                let sender = self.nodes[sender.0].take();
                self.thrown_away.push(Box::new(sender));
            }
        }
        self.in_ports
            .retain(|connection, _| connection.reader != at);
        for node in self.nodes.iter_mut().flatten() {
            node.readers.retain(|reader| *reader != at);
        }
        self.place_buffers();
        Ok(())
    }

    /// The connection of an input, when both ports are there.
    fn connection(&self, input: &Input) -> Result<Connection, RunnerError> {
        let sender = self.place(&input.sender)?;
        let reader = self.place(&input.reader)?;
        let no_port = |at, port: &str| -> Result<RunnerError, RunnerError> {
            Ok(RunnerError::NoSuchPort {
                component: self.node(at)?.name.to_string(),
                port: port.to_owned(),
            })
        };
        let Ok(from) = self.port(sender, &input.out_port) else {
            return Err(no_port(sender, &input.out_port)?);
        };
        let ports = &self.node(reader)?.ports;
        let mut named = ports.in_ports().iter();
        if !ports.has_inputs_of_definition() && !named.any(|port| port.name() == input.in_port) {
            return Err(no_port(reader, &input.in_port)?);
        }
        Ok(Connection { from, reader })
    }

    pub(crate) fn connect(
        &mut self,
        input: &Input,
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.require_known_ports(input)?;
        self.connects(input)?;
        self.is_heard_by(self.place(&input.reader)?, hears);
        Ok(())
    }

    /// The same as a part of a call that was taken.
    fn connects(&mut self, input: &Input) -> Result<(), RunnerError> {
        let connection = self.connection(input)?;
        let reader = connection.reader;
        let mut others = self.in_ports.iter();
        if others.any(|(other, port)| {
            // C10: the name of a port for notices is free for an input.
            other.reader == reader && **port == *input.in_port && !self.is_for_notices(*other)
        }) {
            return Err(RunnerError::HasASender {
                component: self.node(reader)?.name.to_string(),
                port: input.in_port.clone(),
            });
        }
        self.definition_changes();
        let added = self.flow.add_connection(connection);
        added.map_err(|error| named(error, input))?;
        self.observe(|| Observed::Connected(connection, input.in_port.clone()));
        let name = input.in_port.as_str().into();
        let number = self.number_of(reader, &input.in_port);
        self.in_ports.insert(connection, EndsAt { name, number });
        let readers = &mut self.node_mut(connection.from.component)?.readers;
        if !readers.contains(&reader) {
            readers.push(reader);
        }
        self.not_connected.retain(|waits| waits != input);
        Ok(())
    }

    pub(crate) fn disconnect(&mut self, input: &Input) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.disconnects(input)?;
        self.settle()
    }

    /// The same as a part of a call that was taken, which ends with a look at all components.
    fn disconnects(&mut self, input: &Input) -> Result<(), RunnerError> {
        let connection = self.connection(input)?;
        if *self.in_port(connection) != *input.in_port {
            return Err(RunnerError::NotConnected(input.clone()));
        }
        self.definition_changes();
        let removed = self.flow.remove_connection(connection);
        removed.map_err(|error| named(error, input))?;
        self.observe(|| Observed::Disconnected(connection));
        self.in_ports.remove(&connection);
        let sender = connection.from.component;
        let mut others = self.in_ports.keys();
        let reads_on = others.any(|k| k.from.component == sender && k.reader == connection.reader);
        if !reads_on {
            let readers = &mut self.node_mut(sender)?.readers;
            readers.retain(|reader| *reader != connection.reader);
        }
        Ok(())
    }

    /// L3: the flow knows the component as what its plan said.
    fn require_role(&self, at: Place, other: Role) -> Result<(), RunnerError> {
        let node = self.node(at)?;
        if node.role == other {
            return Ok(());
        }
        Err(RunnerError::OtherRole {
            component: node.name.to_string(),
            planned: node.role,
            other,
        })
    }

    fn require_no_work(&self, at: Place) -> Result<(), RunnerError> {
        let node = self.node(at)?;
        if node.work.is_some() {
            return Err(RunnerError::Works(node.name.to_string()));
        }
        Ok(())
    }

    /// Nothing of a refused call has happened: what can fail comes first.
    pub(crate) fn built(
        &mut self,
        at: Place,
        role: Role,
        keeps_data: bool,
        record: Option<Arc<[u8]>>,
    ) -> Result<ObjectNumber, RunnerError> {
        self.takes_a_call()?;
        self.require_a_plan(at)?;
        self.require_no_work(at)?;
        self.require_role(at, role)?;
        let has_data = self.has_data(at)?;
        if keeps_data && !has_data && !self.is_logged() {
            return Err(RunnerError::NoDataToKeep(self.name(at)?));
        }
        // LG2, LG4: a logged graph has the data and not the object. When it has none, the
        // component begins.
        let keeps_data = keeps_data && has_data;
        let node = self.node(at)?;
        if keeps_data && node.torn {
            return Err(RunnerError::Torn(node.name.to_string()));
        }
        self.inputs_of(at)?;
        if !keeps_data {
            self.must_empty(at)?;
            // G6: the error goes with the data, before a write can say that it stays.
            let node = self.node_mut(at)?;
            node.lost_at_the_load.clear();
            node.owes_its_error = false;
        }
        self.lets_go_of_the_object_before(at, keeps_data)?;
        if !keeps_data {
            self.begins_with_nothing(at)?;
        }
        self.has_record(at, record)?;
        let number = self.number();
        let node = self.node_mut(at)?;
        node.object = Some(Object { number, keeps_data });
        node.data_waits = false;
        self.moves(at, Lifecycle::AtRest, true)?;
        if !keeps_data {
            self.numbers_anew(at)?;
        }
        Ok(ObjectNumber(number))
    }

    /// The data of the component has this record from now on. The next write of the component
    /// takes it ([`Self::goes_with`]), so nobody waits for the store.
    pub(crate) fn has_record(
        &mut self,
        at: Place,
        record: Option<Arc<[u8]>>,
    ) -> Result<(), RunnerError> {
        let node = self.node_mut(at)?;
        if node.record != record {
            (node.record, node.record_is_new) = (record, true);
        }
        Ok(())
    }

    /// The same with a write of its own, which waits for its turn on the line.
    pub(crate) fn has_record_at_once(
        &mut self,
        at: Place,
        record: Arc<[u8]>,
    ) -> Result<(), RunnerError> {
        self.has_record(at, Some(record))?;
        self.follows(Rest::Record(at))
    }

    pub(crate) fn record_of(&self, at: Place) -> Result<Option<Arc<[u8]>>, RunnerError> {
        Ok(self.node(at)?.record.clone())
    }

    /// B6, B7, G6: all that the component has made since it began goes. It is told once for each
    /// beginning, whatever else comes before the component has begun: more objects, or a load that
    /// starts anew.
    fn begins_with_nothing(&mut self, at: Place) -> Result<(), FlowError> {
        if std::mem::take(&mut self.node_mut(at)?.has_begun) {
            self.tells_began_again(at);
        }
        Ok(())
    }

    fn phase(&self, at: Place) -> Option<Phase> {
        let state = self.flow.world().components.get(at.0);
        state.map(|state| state.phase)
    }

    /// The component has its starting data and its place on its inputs, or has no inputs.
    fn is_ready(&self, at: Place) -> bool {
        self.phase(at) == Some(Phase::Ready)
    }

    /// There is data that a new object can go on from: in a memory graph that of the object
    /// before it, which is there or has left its data ([`Self::object_gone_data_stays`]), and in a
    /// logged one that of the graph (LG2).
    fn has_data(&self, at: Place) -> Result<bool, FlowError> {
        match self.flow.as_logged() {
            Some(flow) => Ok(flow.born(at)? != 0),
            None => Ok(self.node(at)?.object.is_some()),
        }
    }

    /// The flow hears that the object is gone. What becomes of the data is the rule of the graph.
    ///
    /// LG2, LG6: a logged graph keeps the data, and the error of the component is a part of it,
    /// so the first start of the next object fails for it. In a memory graph the data goes with
    /// the object, also data that waited for the next one, and so does the error (G5). Data that
    /// is to stay there is [`Self::object_gone_data_stays`].
    fn loses_its_object(&mut self, at: Place) -> Result<(), RunnerError> {
        let is_logged = self.is_logged();
        let node = self.node_mut(at)?;
        (node.object, node.data_waits) = (None, false);
        if !is_logged {
            node.lost_at_the_load.clear();
        }
        node.owes_its_error = !node.lost_at_the_load.is_empty();
        self.moves(at, Lifecycle::AtRest, false)
    }

    /// In a logged graph the data does not belong to the object (LG2), and the flow takes no
    /// object in the place of another. So one that keeps the data comes after the one before
    /// it has gone, and one that begins again comes after the data is erased (LG3).
    fn lets_go_of_the_object_before(
        &mut self,
        at: Place,
        keeps_data: bool,
    ) -> Result<(), RunnerError> {
        if !self.is_logged() {
            return Ok(());
        }
        if keeps_data {
            return match self.node(at)?.object {
                Some(_) => self.loses_its_object(at),
                None => Ok(()),
            };
        }
        if !self.has_data(at)? {
            return Ok(());
        }
        self.node_mut(at)?.object = None;
        self.moves(at, Lifecycle::NotInGraph, false)
    }

    /// The object is disposed, and the component stays in the graph.
    pub(crate) fn object_gone(
        &mut self,
        at: Place,
        object: ObjectNumber,
    ) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.require_no_work(at)?;
        self.require_its_object(at, object)?;
        self.loses_its_object(at)
    }

    /// The object is disposed, and its data waits for the next one (G6). The component has no
    /// object for a host and for G10 ([`Self::senders_with_only_data`]). The flow of a memory graph
    /// keeps the object that it knows, so the readers keep their places, and an error stays (UF5).
    pub(crate) fn object_gone_data_stays(
        &mut self,
        at: Place,
        object: ObjectNumber,
    ) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.require_no_work(at)?;
        self.require_its_object(at, object)?;
        if self.node(at)?.data_waits {
            return Err(self.not_its_object(at, object)?);
        }
        if self.is_logged() {
            // LG2: the data is that of the graph, and stays in any case.
            return self.loses_its_object(at);
        }
        self.node_mut(at)?.data_waits = true;
        self.moves(at, Lifecycle::AtRest, false)
    }

    /// The object of the component, or the one that left the data that waits.
    fn require_its_object(&self, at: Place, object: ObjectNumber) -> Result<(), RunnerError> {
        match self.node(at)?.object {
            Some(its) if its.number == object.0 => Ok(()),
            _ => Err(self.not_its_object(at, object)?),
        }
    }

    fn not_its_object(&self, at: Place, object: ObjectNumber) -> Result<RunnerError, FlowError> {
        let component = self.name(at)?;
        Ok(RunnerError::NotItsObject { component, object })
    }

    /// The object is disposed, and the component leaves the graph.
    pub(crate) fn leaves(&mut self, at: Place) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.require_no_work(at)?;
        self.must_empty(at)?;
        let node = self.node_mut(at)?;
        (node.object, node.data_waits) = (None, false);
        (node.record, node.record_is_new) = (None, false);
        self.moves(at, Lifecycle::NotInGraph, false)?;
        Ok(self.numbers_anew(at)?)
    }

    /// P5: whether the component is to leave the graph.
    pub(crate) fn is_to_leave(&mut self, at: Place, leaves: bool) -> Result<(), RunnerError> {
        self.follows(Rest::IsToLeave(at, leaves))
    }

    pub(super) fn follows_who_leaves(
        &mut self,
        at: Place,
        leaves: bool,
    ) -> Result<(), RunnerError> {
        if !self.is_free() {
            self.leaves_for_later(Rest::IsToLeave(at, leaves));
            return Ok(());
        }
        match leaves {
            true => self.flow.leaves(at)?,
            false => self.flow.stays(at)?,
        }
        self.observe(|| match leaves {
            true => Observed::Leaves(at),
            false => Observed::Stays(at),
        });
        // A reader that waited only for it goes on.
        self.settle()
    }

    /// The component is Running, and a task gets its object. Returns the number of
    /// its work.
    pub(crate) fn runs(
        &mut self,
        at: Place,
        object: ObjectNumber,
        by: StartedBy,
    ) -> Result<u64, RunnerError> {
        self.takes_a_call()?;
        self.require_a_plan(at)?;
        self.require_no_work(at)?;
        self.require_a_controller()?;
        let node = self.node(at)?;
        let name = || node.name.to_string();
        match node.object {
            None => return Err(RunnerError::NotBuilt(name())),
            Some(_) if node.data_waits => return Err(RunnerError::NotBuilt(name())),
            Some(its) if its.number != object.0 => {
                return Err(RunnerError::NotItsObject {
                    component: name(),
                    object,
                })
            }
            Some(_) => {}
        }
        if matches!(self.lifecycle(at)?, Lifecycle::Stopping { .. }) {
            return Err(RunnerError::NotAtRest(name()));
        }
        if node.torn {
            return Err(RunnerError::Torn(name()));
        }
        // G9: the flow takes the second start of a component in error as the one of
        // a person. The first one is answered with the failure.
        // An error of the load was told when it was found.
        let was_told = self.flow.joint(at)?.failed_for_its_error;
        if node.start == Start::FromMissingProvider {
            return Err(RunnerError::WaitsForProvider(name()));
        }
        let mut lost = self.lost_at_the_load(at)?;
        if was_told && self.flow.is_in_error(at)? {
            lost.extend(self.lost_inputs(at)?);
        }
        let owes = node.owes_its_error;
        if by == StartedBy::Graph && !lost.is_empty() && !owes {
            return Err(RunnerError::InError {
                component: name(),
                inputs: lost,
            });
        }
        let inputs = self.inputs_of(at)?;
        let work = self.number();
        let node = self.node_mut(at)?;
        // The report can say at once that the component is failed (G9).
        let failed = std::mem::take(&mut node.failed);
        // An error that the graph owes stays until a second start (G9).
        let lost_before = match owes {
            true => node.lost_at_the_load.clone(),
            false => std::mem::take(&mut node.lost_at_the_load),
        };
        (node.leaving, node.run) = (false, None);
        (node.answering, node.streams) = (0, 0);
        (node.work, node.in_a_call) = (Some(work), false);
        node.inputs = inputs;
        if let Err(error) = self.moves(at, Lifecycle::Running, true) {
            let node = self.node_mut(at)?;
            (node.failed, node.lost_at_the_load, node.work) = (failed, lost_before, None);
            return Err(error);
        }
        // A source has nothing to load and no place to take, so it begins when it runs.
        let has_begun = self.is_ready(at);
        let node = self.node_mut(at)?;
        (node.has_run, node.has_begun) = (true, node.has_begun || has_begun);
        if owes {
            self.node_mut(at)?.owes_its_error = false;
            self.stops_for(at, Failure::LostItsPlace(lost))?;
        }
        Ok(work)
    }

    /// Without a receiver of the events no object could go back.
    fn require_a_controller(&self) -> Result<(), RunnerError> {
        if self.events.is_closed() {
            return Err(RunnerError::NobodyReadsTheEvents);
        }
        Ok(())
    }

    /// The controller asks for the object.
    pub(crate) fn asked_to_leave(
        &mut self,
        at: Place,
        lifecycle: Lifecycle,
    ) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        let pauses = lifecycle == Lifecycle::AtRest;
        let now = self.lifecycle(at)?;
        let node = self.node(at)?;
        let stops = matches!(now, Lifecycle::Stopping { .. }) || node.puts_off_a_stop();
        // After a failure the runner has stopped the component already, and the
        // object comes back or is back. There is no drain then (G4).
        let has_failed = node.failed && (node.work.is_some() || stops);
        match () {
            () if has_failed && !pauses => return Ok(()),
            () if has_failed || (pauses && node.puts_off_a_failure()) => {
                return Err(RunnerError::HasFailed(node.name.to_string()))
            }
            () if node.work.is_none() => {
                return Err(RunnerError::DoesNotWork(node.name.to_string()))
            }
            () if pauses && stops => return Err(RunnerError::Stops(node.name.to_string())),
            () => {}
        }
        self.require_a_controller()?;
        self.leaves_running(at, lifecycle)
    }

    /// The component leaves Running, and its object is to go back.
    pub(super) fn leaves_running(
        &mut self,
        at: Place,
        lifecycle: Lifecycle,
    ) -> Result<(), RunnerError> {
        if self.node(at)?.failed || self.puts_off(at, commit::PutOff::Leaves(lifecycle))? {
            return Ok(());
        }
        self.moves(at, lifecycle, false)?;
        self.node_mut(at)?.leaving = true;
        self.settle()
    }

    pub(crate) fn rests(&mut self, at: Place) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.require_no_work(at)?;
        self.moves(at, Lifecycle::AtRest, false)
    }

    pub(crate) fn is_failed(&mut self, at: Place, is_failed: bool) -> Result<(), FlowError> {
        let node = self.node_mut(at)?;
        // The work can have failed, and the controller has not heard it yet.
        node.failed = is_failed || (node.failed && node.work.is_some());
        Ok(())
    }

    /// G3: in any state, so also for a component without a plan.
    pub(crate) fn command(&mut self, at: Place, command: Command) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        self.takes_a_command(at, command)
    }

    /// The same for a command that was put off until a commit had ended.
    fn takes_a_command(&mut self, at: Place, command: Command) -> Result<(), RunnerError> {
        if self.puts_off(at, commit::PutOff::Command(command))? {
            return Ok(());
        }
        let on = command == Command::Start;
        if self.lifecycle(at)? == Lifecycle::NotInGraph {
            return Err(RunnerError::HasLeft(self.name(at)?));
        }
        // F2: a stop ends a drain, although the switch of the user is off then.
        let ends_a_drain = command == Command::Stop && self.flow.drains(at)?;
        if self.flow.joint(at)?.on == on && !ends_a_drain {
            return Err(self.switch_is_there(at, on)?);
        }
        self.switches(at, command)
    }

    fn switch_is_there(&self, at: Place, on: bool) -> Result<RunnerError, FlowError> {
        let component = self.name(at)?;
        Ok(RunnerError::SwitchIsThere { component, on })
    }

    // ---- New settings for an object that works

    pub(crate) fn settings_changed(
        &mut self,
        at: Place,
        settings: Value,
    ) -> Result<(), RunnerError> {
        self.require_a_plan(at)?;
        let node = self.node_mut(at)?;
        if node.work.is_none() {
            return Err(RunnerError::DoesNotWork(node.name.to_string()));
        }
        node.settings.push_back(settings);
        node.turn.send_replace(());
        Ok(())
    }

    /// The settings stay here until the object has answered.
    fn settings_to_give(&self, at: Place) -> Result<Option<Value>, FlowError> {
        Ok(self.node(at)?.settings.front().cloned())
    }

    pub(crate) fn settings_answered(
        &mut self,
        at: Place,
        answer: SettingsAnswer,
    ) -> Result<(), FlowError> {
        let node = self.node_mut(at)?;
        let took = node.settings_since.take().map(|since| since.elapsed());
        if node.settings.pop_front().is_some() {
            let component = node.id.clone();
            self.tell(Event::SettingsChanged {
                component,
                answer,
                took,
            });
        }
        Ok(())
    }

    // ---- The work of a component

    pub(crate) fn turn(&self, at: Place) -> Option<watch::Receiver<()>> {
        Some(self.node(at).ok()?.turn.subscribe())
    }

    /// The component processes nothing more, so its work must end. In a drain
    /// that is when the drain is over (G4). The flow knows nothing of a bootstrap
    /// provider: its drain is over when each stream that it has begun has ended.
    ///
    /// L2: in a logged graph the flow can still have to follow the last call, and no stop
    /// returns in the middle of an action. When its store has failed, everything has ceased.
    pub(crate) fn has_ceased(&self, at: Place) -> Result<bool, FlowError> {
        if self.has_failed() || !self.is_free() {
            return Ok(self.has_failed());
        }
        let off = self.flow.switch(at)? == Switch::Off;
        let lifecycle = self.lifecycle(at)?;
        let drains = lifecycle == Lifecycle::Stopping { abort: false };
        let gives = drains && self.node(at)?.streams > 0;
        Ok(off && lifecycle != Lifecycle::Running && !gives)
    }

    /// The object can go back to the controller.
    pub(crate) fn may_leave(&self, at: Place) -> Result<bool, FlowError> {
        let node = self.node(at)?;
        Ok(node.leaving && !node.commits && self.has_ceased(at)?)
    }

    pub(crate) fn is_switched_on(&self, at: Place) -> Result<bool, FlowError> {
        Ok(self.flow.switch(at)? == Switch::On)
    }

    /// `run` of a source is called: its pushes are taken from now on.
    pub(crate) fn begin_run(&mut self, at: Place) -> Result<u64, FlowError> {
        let number = self.number();
        self.node_mut(at)?.run = Some(number);
        Ok(number)
    }

    pub(crate) fn end_run(&mut self, at: Place) -> Result<(), FlowError> {
        self.node_mut(at)?.run = None;
        Ok(())
    }

    pub(crate) fn tell_run_returned(
        &mut self,
        at: Place,
        how: crate::RunEnd,
    ) -> Result<(), FlowError> {
        let component = self.node(at)?.id.clone();
        self.tell(Event::RunReturned { component, how });
        Ok(())
    }

    /// The work failed. The controller hears it, unless the component had ceased
    /// already: a stop has one failure at most.
    pub(crate) fn fails(&mut self, at: Place, failure: Failure) -> Result<(), RunnerError> {
        let node = self.node(at)?;
        if node.work.is_none() || node.failed || self.has_ceased(at)? {
            return Ok(());
        }
        if self.puts_off(at, commit::PutOff::Fails(failure.clone()))? {
            return Ok(());
        }
        self.stops_for(at, failure)
    }

    /// The object goes back, and the component is as one without work. From here on
    /// no side of this work reaches it. This is right after a fault of the runner too:
    /// it looks at nothing of the data.
    pub(crate) fn work_ended(
        &mut self,
        at: Place,
        object: ComponentObject,
        number: ObjectNumber,
        panic: Option<String>,
    ) -> Result<(), FlowError> {
        while self.settings_to_give(at)?.is_some() {
            self.settings_answered(at, SettingsAnswer::WorkEnded)?;
        }
        let lifecycle = self.lifecycle(at)?;
        let has_failed = self.has_failed();
        let node = self.node_mut(at)?;
        (node.work, node.run) = (None, None);
        let component = node.id.clone();
        let ended_by = match lifecycle {
            _ if has_failed => EndedBy::StoreFailed,
            _ if node.failed => EndedBy::Failure,
            Lifecycle::Stopping { abort: true } => EndedBy::Stop(StopMode::Abort),
            Lifecycle::Stopping { abort: false } => EndedBy::Stop(StopMode::Drain),
            _ => EndedBy::Pause,
        };
        let object = match panic {
            None => Returned::Whole(BuiltObject {
                component: component.clone(),
                number,
                object,
            }),
            Some(panic) => Returned::Damaged {
                number,
                object,
                panic,
            },
        };
        self.tell(Event::WorkEnded {
            component,
            object,
            ended_by,
        });
        Ok(())
    }

    /// New settings come between two steps. A component without steps gets only these.
    pub(crate) fn settings_or_next(
        &mut self,
        at: Place,
        has_steps: bool,
    ) -> Result<Next, RunnerError> {
        self.node_mut(at)?.in_a_call = false;
        let next = match self.settings_to_give(at)? {
            Some(settings) => {
                self.node_mut(at)?.settings_since = Some(Instant::now());
                Next::Settings(settings)
            }
            None if has_steps => self.next(at)?,
            None => Next::Wait(None),
        };
        self.node_mut(at)?.in_a_call = !matches!(next, Next::Wait(_) | Next::AtTheLine(_));
        Ok(next)
    }

    /// Takes every action that the flow allows the component by itself, up to
    /// the next record to process.
    pub(crate) fn next(&mut self, at: Place) -> Result<Next, RunnerError> {
        let now = self.now();
        loop {
            if let Some((number, index)) = self.index_to_clear(at)? {
                return Ok(Next::Clear(number, index));
            }
            if let Some(load) = self.load_to_do(at)? {
                return Ok(Next::Load(load));
            }
            // L2: what goes onto the line is asked before it is done. The next answer of the
            // store wakes the component.
            if !self.is_free() {
                return Ok(self.waits_to_look(at));
            }
            if !self.may_send(at) && self.due_notice(at, now)?.is_some() {
                return Ok(self.waits_for_a_place(at));
            }
            self.sends_notice(at, now)?;
            if !self.is_free() {
                return Ok(self.waits_to_look(at));
            }
            if let Some(next) = self.flow.next_record(at) {
                if self.has_already(at, &next)? {
                    if !self.may_send(at) {
                        return Ok(self.waits_for_a_place(at));
                    }
                    // B4: there is no step of the component for it, and no output.
                    let ticket = next.ticket;
                    let port = self.in_ports.get(&next.connection);
                    let done = self.done(&next, port.map_or(0, |port| port.number));
                    self.flow.process(ticket, Vec::new())?;
                    self.tells_processed(done, None);
                    self.observe(|| Observed::Process {
                        connection: ticket.connection(),
                        number: ticket.number(),
                        records: Vec::new(),
                    });
                    continue;
                }
                let stored = &next.record.payload;
                let time = SourceTime::from_millis(next.record.source_time);
                let port = self.in_ports.get(&next.connection);
                let number = port.map_or(0, |port| port.number);
                let port = port.map_or_else(Arc::default, |port| port.name.clone());
                let record =
                    graph_side::record(stored.id.clone(), port, stored.changes.clone(), time);
                let record = self.with_schema(record, next.connection);
                let record = if next.late { record.late() } else { record };
                let record = match self.is_for_notices(next.connection) {
                    true => record.notice(),
                    false => record,
                };
                // C4: the transforms of the IN port are a part of the step, so the work of the
                // component runs them, with the state that they remember in.
                let step = (next.ticket, number);
                let heard = (self.looked_at, stored.origin.clone());
                return Ok(Next::Step(step, heard, record));
            }
            if let Some(connection) = self.flow.next_to_take(at) {
                let ticket = self.flow.take(connection)?;
                self.tells_taken(connection);
                self.observe(|| Observed::Take {
                    connection,
                    number: ticket.number(),
                });
                continue;
            }
            if self.waits_for_its_record(at) {
                self.waits_for_the_store(at);
                return Ok(Next::Wait(None));
            }
            if self.flow.doing(at)? != Doing::Processes {
                return Ok(Next::Wait(None));
            }
            // Both are refused while the join has a record and waits its window.
            let drains = self.flow.switch(at)? == Switch::Draining;
            if drains && !self.has_its_place(at) {
                return Ok(self.waits_for_a_place(at));
            }
            let ended = if drains {
                self.flow.finish_drain(at)
            } else {
                self.flow.hold(at)
            };
            match ended {
                Ok(()) if drains => self.observe(|| Observed::FinishDrain(at)),
                Ok(()) => self.observe(|| Observed::Hold(at)),
                Err(FlowError::Refused { .. }) => {
                    let left = self.flow.window_left(at)?;
                    let left = left.map(Duration::from_millis);
                    let notice = self.until_notice(at, now)?;
                    let wait = left.into_iter().chain(notice).min();
                    let longest = Duration::from_millis(LONGEST_WAIT);
                    return Ok(Next::Wait(wait.map(|wait| wait.min(longest))));
                }
                Err(error) => return Err(error.into()),
            }
            self.settle()?;
        }
    }

    fn waits_to_look(&mut self, at: Place) -> Next {
        self.waits_for_the_store(at);
        Next::AtTheLine(Waits::ToLook)
    }

    fn waits_for_a_place(&mut self, at: Place) -> Next {
        self.waits_for_the_store(at);
        // A15: it waits until the store has everything, and not for a place.
        match self.is_held(at) {
            true => Next::Wait(None),
            false => Next::AtTheLine(Waits::ForAPlace),
        }
    }

    /// The record says what the OUT port carries that it came through (C3).
    fn with_schema(&self, record: Record, connection: Connection) -> Record {
        let from = connection.from;
        let ports = self.node(from.component).map(|node| node.ports.out_ports());
        match ports.unwrap_or_default().get(from.port) {
            Some(port) => record.with_schema(port),
            None => record,
        }
    }

    /// What the watcher hears of this record when the component has processed it.
    fn done(&self, next: &NextRecord<'_, Stored>, port: usize) -> watched::Done {
        watched::Done {
            connection: next.connection,
            port,
            late: next.late,
            changes: next.record.payload.changes.len(),
        }
    }

    /// The component still has the record of the ticket.
    pub(crate) fn has(&self, ticket: Ticket) -> bool {
        let next = self.flow.next_record(ticket.connection().reader);
        next.is_some_and(|next| next.ticket == ticket)
    }

    /// C6: a step has succeeded, and the graph takes all of it. When the component has
    /// given back the record meanwhile, nothing of the step is kept, and the record comes
    /// again if it is still there: that is `false`.
    ///
    /// L1: in a logged graph the flow takes the step first. Then its write gets the session, the
    /// state and the notices, and nothing takes them back. A session that stays in `session` is
    /// the caller's to roll back.
    ///
    /// `port` is the number that [`Next::Step`] gave with the ticket. `origin` is what the records
    /// of the step carry. None: what its own record carries.
    pub(crate) fn finish(
        &mut self,
        (ticket, port): (Ticket, usize),
        writes: StepWrites,
        origin: Option<Arc<Origin>>,
        session: &mut Option<Session>,
    ) -> Result<bool, Failure> {
        let at = ticket.connection().reader;
        let runner = |error: FlowError| Failure::Runner(error.into());
        let next = self.flow.next_record(at);
        let Some(next) = next.filter(|next| next.ticket == ticket) else {
            return Ok(false);
        };
        let cause = &next.record.payload;
        let source_time = SourceTime::from_millis(next.record.source_time);
        let step_failed = |error| Failure::Step {
            record: cause.id.clone(),
            error,
        };
        let goes_with = (origin.or_else(|| cause.origin.clone()), None);
        let (outputs, records) = self
            .outputs(at, writes.records, source_time, Some(&cause.id), goes_with)
            .map_err(|refusal| step_failed(refusal.into()))?;
        let done = self.done(&next, port);
        // The component has this ticket, so the flow takes the step after this.
        let mut state = Some(writes.state);
        if self.line.is_none() {
            let written = self.writes(at, state.take().unwrap_or_default());
            written.map_err(runner)?.map_err(Failure::State)?;
        }
        let told = self.tells_processed(done, Some(&outputs));
        let before = self.on_the_line();
        let mut taken = self.flow.process(ticket, outputs).map_err(runner);
        if let (Ok(()), Some(state)) = (&taken, state) {
            taken = self.goes_with_a_step((at, before), state, &writes.notices, session);
        }
        if let Err(failure) = taken {
            self.untells(told);
            return Err(failure);
        }
        self.observe(|| Observed::Process {
            connection: ticket.connection(),
            number: ticket.number(),
            records,
        });
        let now = self.now().as_millis();
        self.node_mut(at).map_err(runner)?.rate.count(now);
        self.takes_notices(at, writes.notices).map_err(runner)?;
        self.may_have_caught_up(at, ticket.connection().from)
            .map_err(runner)?;
        self.sent(at).map_err(Failure::Runner).map(|()| true)
    }

    /// L1: the flow of a logged graph has just taken a step, and there were `before` writes on the
    /// line before it. The write of the step gets the session, the state and the notices.
    fn goes_with_a_step(
        &mut self,
        (at, before): (Place, usize),
        state: StateWrites,
        notices: &BTreeMap<(String, String), Option<GraphTime>>,
        session: &mut Option<Session>,
    ) -> Result<(), Failure> {
        let runner = |error: FlowError| Failure::Runner(error.into());
        let mut with = With::of(self.node(at).map_err(runner)?.id.clone());
        with.session = session.take();
        with.data.state = state.clone();
        with.data.notices = notices.clone();
        self.goes_with(at, before, with).map_err(runner)?;
        let written = self.writes(at, state).map_err(runner)?;
        written.map_err(Failure::State)
    }

    /// The records of one step, as the flow takes them and with their ids. A
    /// port with no changes gets no record.
    ///
    /// C8: a change that says no time gets `time`, here and once, so every reader
    /// sees it.
    ///
    /// `cause` is the record of the step. A push and a notice have none.
    fn outputs(
        &self,
        at: Place,
        records: Vec<(String, Changes)>,
        time: SourceTime,
        cause: Option<&RecordId>,
        (origin, log_position): (Option<Arc<Origin>>, Option<u64>),
    ) -> Result<(Vec<Output<Stored>>, Vec<(usize, RecordId)>), PushError> {
        let mut outputs: Vec<Output<Stored>> = Vec::with_capacity(records.len());
        let mut ids = Vec::new();
        for (name, changes) in records {
            let port = self.port(at, &name)?;
            if changes.is_empty() {
                continue;
            }
            if outputs.iter().any(|output| output.port == port.port) {
                return Err(PushError::SecondPush { port: name });
            }
            let position = self
                .epochs
                .of_output(self.epoch(at), self.sent_to(port) + 1);
            let sender = self.node(at).map_err(not_taken)?.id.clone();
            let id = graph_side::record_id(sender, name, position, cause.cloned());
            if self.observer.is_some() {
                ids.push((port.port, id.clone()));
            }
            outputs.push(Output {
                port: port.port,
                payload: Stored {
                    id,
                    changes: with_times(changes, time).into(),
                    log_position,
                    origin: origin.clone(),
                },
            });
        }
        Ok((outputs, ids))
    }

    /// What the records of a push carry that the graph takes now.
    fn origin_of_a_push(&self, source: Place, given: &Origin) -> Option<Arc<Origin>> {
        let hears = self.node(source).ok()?.hears.as_ref()?;
        let accepted = hears.wants_push_times.then_some(self.looked_at);
        let is_something = accepted.is_some() || !matches!(given.trace, Trace::None);
        is_something.then(|| {
            let trace = given.trace.clone();
            Arc::new(Origin { accepted, trace })
        })
    }

    // ---- The graph's side of the contract

    /// C6, F3, C3, B4: the refusals of a push. The flow and its graph have no other.
    fn require_right_push(
        &self,
        at: Place,
        owner: Owner,
        run: Option<u64>,
        writes: &StepWrites,
    ) -> Result<(), PushError> {
        if !self.is_there(at, owner) {
            return Err(PushError::NotRunning);
        }
        for (port, _) in &writes.records {
            self.port(at, port)?;
        }
        if run.is_none() || self.node(at).map_err(not_taken)?.run != run {
            return Err(PushError::NotRunning);
        }
        self.require_switched_on(at)?;
        self.require_right_position(at, writes)
    }

    /// C6, F3, S5: one step of a source. In a logged graph it returns what the store will answer
    /// (L3). Its records carry the trace of `origin`, and the time of this look at the graph.
    pub(crate) fn push(
        &mut self,
        at: Place,
        owner: Owner,
        run: Option<u64>,
        writes: StepWrites,
        origin: &Origin,
    ) -> Result<Option<Answer>, Refused> {
        if let Err(error) = self.require_right_push(at, owner, run, &writes) {
            let only = match &writes.records[..] {
                [(port, _)] => self.port(at, port).ok(),
                _ => None,
            };
            let only = only.map(|port| self.out_port(port));
            return Err(Refused::of_a_push(error, only));
        }
        // C8: the time that the outside gave, else the time at which the graph got it.
        // The time of the first change is the one of the step.
        let pushed_at = SourceTime::from_millis(self.now().as_millis());
        let mut changes = writes.records.iter().flat_map(|(_, changes)| changes);
        let first = changes.next().and_then(Change::time);
        let source_time = first.unwrap_or(pushed_at).as_millis();
        let position = writes.log_position;
        let goes_with = (self.origin_of_a_push(at, origin), position);
        let (outputs, records) = self.outputs(at, writes.records, pushed_at, None, goes_with)?;
        let ports: Vec<_> = outputs.iter().map(|output| output.port).collect();
        // Nothing after this is refused: every guard of the flow holds.
        let mut state = Some(writes.state);
        if self.line.is_none() {
            let written = self.writes(at, state.take().unwrap_or_default());
            if let Err(error) = written.map_err(not_taken)? {
                self.fails(at, Failure::State(error.clone()))
                    .map_err(not_taken)?;
                let only = match ports[..] {
                    [port] => Some(PortId {
                        component: at,
                        port,
                    }),
                    _ => None,
                };
                let only = only.map(|port| self.out_port(port));
                return Err(Refused::of_a_push(PushError::Store(error), only));
            }
        }
        let told = self.tells_a_push(at, &outputs);
        let before = self.on_the_line();
        let made = self.flow.create(at, source_time, outputs);
        let made = made.and_then(|()| self.is_made(at, before));
        let answer = match made {
            Ok(answer) => answer,
            Err(error) => {
                self.untells(told);
                return Err(not_taken(error).into());
            }
        };
        self.observe(|| Observed::Create {
            source: at,
            source_time,
            records,
        });
        let node = self.node_mut(at).map_err(not_taken)?;
        let mut logs = Vec::new();
        for port in ports {
            if let Some(log) = node.logs.get_mut(port) {
                let old = *log;
                log.pushed(position);
                if *log != old {
                    logs.push((port, *log));
                }
            }
        }
        if let Some(state) = state {
            let names = node.ports.out_ports();
            let logs = logs.into_iter();
            let logs = logs.filter_map(|(port, log)| Some((names.get(port)?.name().into(), log)));
            let mut with = With::of(node.id.clone());
            (with.data.state, with.data.logs) = (state.clone(), logs.collect());
            // L1: the state and the position go into the write of the push.
            self.goes_with(at, before, with).map_err(not_taken)?;
            let written = self.writes(at, state).map_err(not_taken)?;
            written.map_err(PushError::Store)?;
        }
        // The graph has the push, so an error of what follows is not its answer.
        if let Err(error) = self.sent(at) {
            self.fails(at, Failure::Runner(error)).map_err(not_taken)?;
        }
        Ok(answer)
    }

    /// The side that was made for `owner` still speaks for the component at this
    /// place.
    pub(crate) fn is_there(&self, at: Place, owner: Owner) -> bool {
        self.node(at).is_ok_and(|node| match owner {
            Owner::Component(number) => node.number == number,
            Owner::Work(number) => node.work == Some(number),
        })
    }

    pub(crate) fn owner(&self, at: Place) -> Result<Owner, RunnerError> {
        self.require_a_plan(at)?;
        Ok(Owner::Component(self.node(at)?.number))
    }

    /// F3: the reason for the refusal.
    fn require_switched_on(&self, at: Place) -> Result<(), PushError> {
        if self.lifecycle(at).map_err(not_taken)? != Lifecycle::Running {
            return Err(PushError::NotRunning);
        }
        if self.flow.switch(at).map_err(not_taken)? == Switch::Off {
            let name = &self.node(at).map_err(not_taken)?.name;
            return Err(PushError::SwitchedOff(format!(
                "no data flows through `{name}` until it is switched on"
            )));
        }
        Ok(())
    }

    /// S8. It is `false` when it waits for the store, and nothing has changed then.
    pub(crate) fn resize(&mut self, at: Place, port: &str, records: usize) -> Result<bool, Error> {
        self.require_a_store()?;
        if !self.is_free() {
            self.waits_for_the_store(at);
            return Ok(false);
        }
        let port = self.port(at, port)?;
        let size = NonZeroUsize::new(records)
            .ok_or_else(|| Error::permanent("a buffer holds at least one record"))?;
        match self.flow.resize(port, size) {
            Ok(()) => {}
            Err(FlowError::Refused {
                reason: Reason::SameSize,
                ..
            }) => return Ok(true),
            Err(error) if flow::waits(&error) => {
                self.waits_for_the_store(at);
                return Ok(false);
            }
            Err(FlowError::Refused {
                action: Action::Resize,
                reason: Reason::SwitchedOff,
            }) => {
                self.require_switched_on(at)?;
                return Err(PushError::NotRunning.into());
            }
            Err(error) => return Err(error.into()),
        }
        self.is_resized(port, size)?;
        Ok(true)
    }

    fn is_resized(&mut self, port: PortId, size: NonZeroUsize) -> Result<(), RunnerError> {
        self.observe(|| Observed::Resize(port, size));
        self.tells_resized(port, size.get());
        self.sent(port.component)
    }

    pub(crate) fn ports(&self, at: Place) -> Option<Arc<Form>> {
        let ports = self.ports_that_wait(at);
        Some(ports.unwrap_or(&self.node(at).ok()?.ports).clone())
    }

    /// The name of an OUT port.
    fn out_port(&self, port: PortId) -> Arc<str> {
        let node = self.node(port.component);
        node.map_or_else(|_| Arc::default(), |node| node.ports.out_name(port.port))
    }

    fn buffer(&self, port: PortId) -> Option<&drasi_graph_flow::Buffer<Stored>> {
        let first = self.node(port.component).ok()?.first_buffer;
        self.flow.world().buffers.get(first + port.port)
    }

    /// C9: the count of the epochs of a component. Only [`epochs::Epochs`] makes of it the
    /// epoch that anyone else sees.
    fn epoch(&self, at: Place) -> u64 {
        let after = self.node(at).map_or(0, |node| node.epochs_after);
        after.saturating_add(self.epoch_of_the_flow(at))
    }

    fn epoch_of_the_flow(&self, at: Place) -> u64 {
        let state = self.flow.world().components.get(at.0);
        state.map_or(0, |state| state.epoch)
    }

    /// How many records the port has got in this epoch: the end of its buffer.
    fn sent_to(&self, port: PortId) -> u64 {
        self.buffer(port).map_or(0, |buffer| {
            let held = u64::try_from(buffer.records.len()).unwrap_or(u64::MAX);
            buffer.base.saturating_add(held)
        })
    }

    pub(crate) fn would_lose_a_reader(&self, at: Place, port: &str) -> Option<bool> {
        let lost = self.flow.would_lose(self.port(at, port).ok()?);
        Some(!lost.ok()?.is_empty())
    }

    /// When these records would make a reader lose its place, the component that
    /// sends them gives up its turn once, so that a reader that only waits for a
    /// thread can take a record. Then they are sent, whatever the reader did: this
    /// is a help, and no wait for a reader (S3).
    ///
    /// It does the same while a reader that starts waits for its present state (B2):
    /// the answer is a piece of the same task, and a component that always has a push
    /// to do would never come to it.
    pub(crate) fn gives_a_turn(&self, at: Place, writes: &StepWrites) -> bool {
        self.is_asked(at) || self.would_lose(at, writes)
    }

    /// Returns whether these records would make a reader lose its place now.
    fn would_lose(&self, at: Place, writes: &StepWrites) -> bool {
        let mut records = writes.records.iter();
        records.any(|(port, changes)| {
            !changes.is_empty() && self.would_lose_a_reader(at, port) == Some(true)
        })
    }

    pub(crate) fn size(&self, at: Place, port: &str) -> Option<usize> {
        Some(self.buffer(self.port(at, port).ok()?)?.size)
    }

    /// S4, S7.
    pub(crate) fn readers(&self, at: Place, port: &str) -> Option<Vec<Reader>> {
        self.readers_of(self.port(at, port).ok()?).ok()
    }

    fn readers_of(&self, port: PortId) -> Result<Vec<Reader>, FlowError> {
        let now = self.now();
        let readers = self.flow.readers(port)?;
        let readers = readers.into_iter().filter_map(|status| {
            let node = self.node(status.connection.reader).ok()?;
            Some(Reader {
                name: node.name.to_string(),
                port: self.in_port(status.connection).to_string(),
                behind: behind(&status),
                records_per_second: node.rate.per_second(now.as_millis()),
                slow: status.slow,
                activity: node.activity(status.doing),
            })
        });
        Ok(readers.collect())
    }

    /// S7.
    pub(crate) fn gauges_of(&self, at: Place) -> Result<ComponentGauges, FlowError> {
        let node = self.node(at)?;
        let output = |port| {
            let port = PortId {
                component: at,
                port,
            };
            let buffer = self.buffer(port);
            let readers = self.flow.readers(port)?.into_iter().filter_map(|status| {
                let reader = self.node(status.connection.reader).ok()?;
                Some(ReaderGauge {
                    reader: reader.id.clone(),
                    in_port: self.in_port(status.connection),
                    behind: behind(&status),
                })
            });
            Ok(BufferGauges {
                port: self.out_port(port),
                held: buffer.map_or(0, |buffer| buffer.records.len()),
                size: buffer.map_or(0, |buffer| buffer.size),
                readers: readers.collect(),
            })
        };
        let outputs = (0..node.ports.out_ports().len()).map(output);
        Ok(ComponentGauges {
            activity: node.activity(self.flow.doing(at)?),
            outputs: outputs.collect::<Result<_, FlowError>>()?,
        })
    }

    /// S4, S7.
    pub(crate) fn ports_of(&self, at: Place) -> Result<ComponentPorts, RunnerError> {
        let mut inputs = Vec::new();
        for (connection, in_port) in &self.in_ports {
            if connection.reader != at || self.is_for_notices(*connection) {
                continue;
            }
            let from = connection.from;
            let sender = self.node(from.component)?;
            let out_port = sender.ports.out_ports().get(from.port);
            let readers = self.flow.readers(from)?;
            let mut readers = readers.into_iter();
            let status = readers.find(|status| status.connection == *connection);
            let left = status.and_then(|status| status.to_process);
            inputs.push(InPortNow {
                input: Input {
                    reader: self.node(at)?.id.clone(),
                    in_port: in_port.to_string(),
                    sender: sender.id.clone(),
                    out_port: out_port.map_or("", ReadOutPort::name).to_owned(),
                },
                position: left.map(|left| self.sent_to(from).saturating_sub(left)),
            });
        }
        let mut outputs = Vec::new();
        // In the order in which the component declares them.
        let declared: &Ports = &self.node(at)?.ports;
        for declared in declared.out_ports() {
            let Ok(port) = self.port(at, declared.name()) else {
                continue;
            };
            let buffer = self.buffer(port);
            outputs.push(OutPortNow {
                name: declared.name().to_owned(),
                sent: self.sent_to(port),
                held: buffer.map_or(0, |buffer| buffer.records.len()),
                size: buffer.map_or(0, |buffer| buffer.size),
                readers: self.readers_of(port)?,
            });
        }
        Ok(ComponentPorts { inputs, outputs })
    }

    pub(crate) fn state(&self, at: Place) -> Option<Arc<dyn StateRead>> {
        Some(self.node(at).ok()?.state.reads())
    }

    pub(crate) fn flow_of(&self, at: Place) -> Result<ComponentFlow, RunnerError> {
        let flow = &self.flow;
        let late = flow.world().components.get(at.0);
        let node = self.node(at)?;
        let store = match node.commits {
            true => Some(StoreCall::Commit),
            false => node.index.as_ref().and_then(commit::Index::waits_for),
        };
        Ok(ComponentFlow {
            switched_on: self.flow.joint(at)?.on,
            switch: self.flow.switch(at)?,
            doing: match flow.doing(at)? {
                Doing::Stopped if !node.lost_at_the_load.is_empty() => Doing::Failed,
                // No event says later that the error has ended.
                Doing::Failed if self.is_started_again(at)? => Doing::Starts,
                doing => doing,
            },
            late: late.map_or(0, |state| state.lates),
            waits_for_store: store,
            put_off: node.put_off.iter().map(commit::PutOff::call).collect(),
            senders_without_an_object: self.senders_without_an_object(at)?,
        })
    }

    /// G7, G10. The sender of the notices of a component gets its object with the component,
    /// and is nothing that a controller knows.
    fn senders_without_an_object(&self, at: Place) -> Result<Vec<ComponentId>, FlowError> {
        let mut senders = self.flow.senders_without_an_object(at)?;
        senders.extend(self.senders_with_only_data(at)?);
        let known = senders.into_iter();
        let known = known.filter(|sender| !self.is_a_sender_of_notices(*sender));
        known
            .map(|sender| Ok(self.node(sender)?.id.clone()))
            .collect()
    }
}

/// How many records of the port the reader has still to process.
fn behind(status: &ReaderStatus) -> usize {
    usize::try_from(status.to_process.unwrap_or(0)).unwrap_or(usize::MAX)
}

/// The usual mistakes of a controller by their names.
fn named(error: GraphError, input: &Input) -> RunnerError {
    match error {
        GraphError::Repeated(_) => RunnerError::ConnectedTwice(input.clone()),
        GraphError::Cycle => RunnerError::Cycle(input.clone()),
        GraphError::ReaderHasAnObject(_) | GraphError::ReaderKeepsItsData(_) => {
            RunnerError::ReaderHasRun(input.clone())
        }
        GraphError::UnknownConnection(_) => RunnerError::NotConnected(input.clone()),
        other => other.into(),
    }
}

/// The changes, each with its own time or else with this one.
fn with_times(changes: Changes, time: SourceTime) -> Changes {
    let changes = changes.into_iter().map(|change| match change.time() {
        Some(_) => change,
        None => change.at(time),
    });
    changes.collect()
}

fn not_taken(error: impl std::fmt::Display) -> PushError {
    PushError::Store(Error::permanent(error))
}
