// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a logged graph adds to the [`World`]: which call has to wait for the store (L2), the
//! rest of a call that needs more than one write, and what the line of writes takes and
//! answers (L1). In a memory graph nothing waits, and nothing here is kept.
//!
//! # A call is asked, taken, and done to its end
//!
//! Before a call changes anything it asks [`World::has_room`]. When the answer is no, nothing
//! of it has happened, and whoever called waits for the store and asks again. Steps, pushes and
//! the calls that wait do that in the order in which they came ([`crate::turns`]).
//!
//! A call that was taken can need several writes, such as a start: the switch, and then the
//! beginning. When the line has no room for the next one, the [`Rest`] stays here. The answer
//! of the store goes on with it in the same moment: until nothing is left, every other call,
//! push and step waits. So nobody sees a half of a call, and a reader that begins misses no
//! record that is pushed after its start (B1).
//!
//! A reaction can have to wait longer to begin: until the store has every step of its senders
//! (A15). That is no rest of a call, and the other components go on. Its senders put nothing
//! new on the line in that time, so this reader misses no record either ([`super::edges`]).

use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    sync::Arc,
    time::Duration,
};

use drasi_contracts::contract::{
    graph_side::{ReadOutPort, StepWrites},
    ComponentId,
};
use drasi_core_types::interface::{GraphLog, GraphLogError};
use drasi_graph_flow::{
    Action, Command, ComponentId as Place, FlowError, Lifecycle, Reason, Report,
};
use tokio::sync::{watch, Notify};

use super::{
    commit::{self, PutOff},
    edges::Made,
    epochs::StoredEpochs,
    exchange::Exchange,
    replan::Replan,
    sender_back::Moved,
    without_a_plan::BeginsWith,
    Owner, World,
};
use crate::{
    index::Indexes,
    session::{Erasure, Session},
    stored_form::{ComponentData, FlowWrite, Member, Names},
    transforms::Form,
    turns::{InTheQueue, Number, Order, Waits, Who},
    ComponentPlan, LineNow, Observed, RunnerError,
};

/// A part of a call that was taken. The line had no room for it.
pub(super) enum Rest {
    /// The flow follows a component with this state and this object (LG1).
    Report(Place, Report),
    /// The switch of a component.
    Command(Place, Command),
    /// P5: whether a component is to leave the graph.
    IsToLeave(Place, bool),
    /// The readers that a push, a step or a resize of this component took the place of.
    Sent(Place),
    /// What was asked during a commit.
    PutOff(Place, PutOff),
    /// LG3: a reader that holds nothing any more reads from the sender that is there again.
    Moved(Moved),
    /// LG3: a component that the graph keeps nothing of gets another plan.
    Replan(Box<Replan>),
    /// G6, LG3: the same for one that gets other ports and inputs, and a new object.
    Exchange(Box<Exchange>),
    /// G6, LG3: a place holder that the graph keeps nothing of begins again with its plan.
    BeginsWith(Box<BeginsWith>),
    /// LG3: a place holder that the graph keeps nothing of is forgotten.
    Removes(Place),
    /// The record of the data of a component gets a write of its own.
    Record(Place),
    /// Each component that can begin does so.
    Settle,
}

/// The cause for which a store failed.
pub(crate) type Cause = Arc<dyn Error + Send + Sync>;

/// What the world of a logged graph keeps beside its flow.
pub(super) struct OnTheLine {
    /// The log of the graph, from which the indexes come. None when the line has ended.
    log: Option<Arc<dyn GraphLog>>,
    /// The names of the graph as it is now. None: it has changed since they were made.
    names: Option<Arc<Names>>,
    /// The names at each write of the line that was put there before the definition changed.
    named: VecDeque<(u64, Arc<Names>)>,
    /// What goes with the writes of the line beside the rows of the flow, by their numbers.
    with: BTreeMap<u64, With>,
    /// L3: the pushes and the notices on the line, in their order.
    pub(super) made: VecDeque<Made>,
    /// L2: who waits for a place.
    order: Order,
    /// A call of the controller was refused since the last answer of the store.
    pub(super) controller_waits: bool,
    /// Why the graph has ended.
    failed: Option<RunnerError>,
    /// The store has failed, or the runner is closed. Who waits for that is not woken before.
    over: watch::Sender<bool>,
}

impl OnTheLine {
    pub(super) fn new(log: Arc<dyn GraphLog>) -> Self {
        Self {
            log: Some(log),
            names: None,
            named: VecDeque::new(),
            with: BTreeMap::new(),
            made: VecDeque::new(),
            order: Order::default(),
            controller_waits: false,
            failed: None,
            over: watch::Sender::new(false),
        }
    }

    pub(super) fn indexes(&self, component: &ComponentId) -> Arc<Indexes> {
        Indexes::of_the_log(self.log.clone(), component.clone())
    }
}

/// L1, C6: what goes into a write beside the rows of the flow. All of it belongs to one
/// component, but for [`ComponentData::logs_of_senders`].
pub(crate) struct With {
    /// Its session, after a step with an index.
    pub(crate) session: Option<Session>,
    /// It begins again or leaves, and an earlier life leaves nothing.
    pub(crate) erasure: Option<Erasure>,
    pub(crate) data: ComponentData,
}

impl With {
    pub(super) fn of(component: ComponentId) -> Self {
        Self {
            session: None,
            erasure: None,
            data: ComponentData::of(component),
        }
    }
}

/// The next write of the line, with all that its rows are made of.
pub(crate) struct ToStore {
    pub(crate) write: Arc<FlowWrite>,
    /// Those of the moment in which the flow put the write on the line.
    pub(crate) names: Arc<Names>,
    pub(crate) epochs: StoredEpochs,
    pub(crate) with: Option<With>,
}

impl World {
    #[inline]
    pub(crate) fn is_logged(&self) -> bool {
        self.line.is_some()
    }

    // ---- Who waits

    /// Nothing is half done: no action of the flow, and no call.
    #[inline]
    pub(crate) fn is_free(&self) -> bool {
        self.rest.is_empty() && self.flow.is_free() && !self.has_failed()
    }

    /// A step, a push or a call that goes onto the line can be taken now.
    #[inline]
    pub(crate) fn has_room(&self) -> bool {
        self.rest.is_empty() && self.flow.has_room() && !self.has_failed()
    }

    /// The same for a step, a push or a notice of this component. A15: it waits too while a
    /// reader of it can begin only when the store has every step of it.
    #[inline]
    pub(super) fn may_send(&self, at: Place) -> bool {
        self.has_its_place(at) && (self.line.is_none() || !self.is_held(at))
    }

    /// The component can put something onto the line now, and nobody waits who came before it.
    #[inline]
    pub(super) fn has_its_place(&self, at: Place) -> bool {
        let line = self.line.as_ref();
        self.has_room() && line.is_none_or(|line| line.order.is_next(at))
    }

    /// The same for a push or a call with this number.
    fn is_first(&self, number: Option<Number>) -> bool {
        let first = self.line.as_ref().and_then(|line| line.order.first());
        first.is_none_or(|(first, _)| Some(first) == number)
    }

    /// This component waits until the store has more, and not for a place. L6: these records would
    /// drop one that the store does not have.
    fn waits_for_an_answer(&self, at: Place, writes: &StepWrites) -> Result<bool, FlowError> {
        let ports = writes.records.iter().filter(|(_, sent)| !sent.is_empty());
        // One that is not there is refused later, by its name.
        let ports = ports.filter_map(|(port, _)| Some(self.port(at, port).ok()?.port));
        let ports: Vec<_> = ports.collect();
        Ok(self.is_held(at) || self.flow.push_waits(at, &ports)?)
    }

    /// The work of this component waits for the store. The next answer of it wakes the
    /// component, which asks again.
    pub(crate) fn waits_for_the_store(&mut self, at: Place) {
        if let Ok(node) = self.node_mut(at) {
            node.waits_for_the_store = true;
        }
    }

    // ---- L2: the order at the line

    /// After a look of a component. While that ends at the line, the component keeps its number.
    #[inline]
    pub(crate) fn keeps_its_number(
        &mut self,
        at: Place,
        number: &mut Option<Number>,
        waits: Option<Waits>,
    ) {
        let waits_or_did = waits.is_some() || number.is_some();
        if let Some(line) = self.line.as_mut().filter(|_| waits_or_did) {
            match waits {
                Some(waits) => line.order.stays(number, waits, || Who::Component(at)),
                None => line.order.leaves(number),
            }
        }
    }

    /// The end of a step was refused. Who waits for the store alone holds nobody back.
    pub(crate) fn step_waits(
        &mut self,
        at: Place,
        writes: &StepWrites,
        number: &mut Option<Number>,
    ) -> Result<(), RunnerError> {
        let for_a_place = !self.has_room() || !self.waits_for_an_answer(at, writes)?;
        self.waits_for_the_store(at);
        self.keeps_its_number(at, number, for_a_place.then_some(Waits::ForAPlace));
        Ok(())
    }

    /// A call of the controller can go onto the line now, or is refused for another reason. Else it
    /// gets a number.
    pub(crate) fn call_has_its_place(
        &mut self,
        number: &mut Option<Number>,
        turn: &Arc<Notify>,
    ) -> bool {
        if self.closed || self.has_failed() || (self.has_room() && self.is_first(*number)) {
            return true;
        }
        if let Some(line) = &mut self.line {
            let who = || Who::Call(turn.clone());
            line.order.stays(number, Waits::ForAPlace, who);
        }
        false
    }

    /// Nothing is half done, so this component can do what takes no place. Else it gets a number.
    pub(crate) fn is_free_for(
        &mut self,
        at: Place,
        number: &mut Option<Number>,
        turn: &Arc<Notify>,
    ) -> bool {
        let is_free = self.is_free();
        if !is_free {
            self.waits_for_the_store(at);
        }
        if let Some(line) = &mut self.line {
            match is_free {
                true => line.order.leaves(number),
                false => line
                    .order
                    .stays(number, Waits::ToLook, || Who::Call(turn.clone())),
            }
        }
        is_free
    }

    pub(crate) fn leaves_the_line(&mut self, number: &mut Option<Number>) {
        if let Some(line) = &mut self.line {
            line.order.leaves(number);
        }
    }

    /// The push waits behind the others of its source. None: it is refused at once.
    pub(crate) fn queues(&mut self, at: Place, owner: Owner) -> Option<(u64, Arc<Notify>)> {
        if !self.is_there(at, owner) || self.line_has_ended() {
            return None;
        }
        let (source, has_room) = (self.node(at).ok()?.number, self.has_room());
        Some((source, self.line.as_mut()?.order.queues(source, has_room)))
    }

    pub(crate) fn push_waits(
        &mut self,
        at: Place,
        writes: &StepWrites,
        place: &InTheQueue<'_>,
    ) -> Result<(), RunnerError> {
        let has_room = self.has_room();
        let for_a_place = !has_room || !self.waits_for_an_answer(at, writes)?;
        self.waits_for_the_store(at);
        if let Some(line) = &mut self.line {
            let waits = (for_a_place, has_room);
            line.order.push_waits(place.source, &place.turn, waits);
        }
        Ok(())
    }

    /// S3: the push has its place, and gives a reader of it one turn before. Who waits behind it
    /// goes first meanwhile.
    pub(crate) fn gives_up_its_place(
        &mut self,
        at: Place,
        writes: &StepWrites,
        place: &InTheQueue<'_>,
    ) -> bool {
        let gives = self.gives_a_turn(at, writes);
        if let Some(line) = self.line.as_mut().filter(|_| gives) {
            line.order.goes_last(place.source, &place.turn);
        }
        gives
    }

    pub(crate) fn leaves_the_queue(&mut self, place: &InTheQueue<'_>) {
        let has_room = self.has_room();
        if let Some(line) = &mut self.line {
            let order = &mut line.order;
            order.leaves_the_queue(place.source, &place.turn, has_room);
        }
    }

    /// At the end of each look: when there is room, who is the first hears of it. Returns whether the
    /// line has to hear of that one too. It can be the first to wait while the line sleeps, and a
    /// component cannot: it waits only for the line or behind somebody else.
    #[inline]
    pub(crate) fn tells_the_first(&mut self) -> bool {
        // The first look is all that a memory graph pays.
        let waits = self.line.as_ref().and_then(|line| line.order.first());
        if waits.is_none() || !self.has_room() {
            return false;
        }
        let first = self.line.as_mut().and_then(|line| line.order.one_to_tell());
        match first {
            None => false,
            Some(Who::Push(_, turn) | Who::Call(turn)) => {
                turn.notify_one();
                true
            }
            Some(Who::Component(at)) => {
                let at = *at;
                if let Ok(node) = self.node(at) {
                    node.turn.send_replace(());
                }
                false
            }
        }
    }

    /// The store has everything and there is room, so only this one holds the others up.
    pub(crate) fn who_is_to_come(&self) -> Option<Number> {
        let first = self.line.as_ref()?.order.first();
        let (number, _) = first.filter(|_| self.is_stored() && self.has_room())?;
        Some(number)
    }

    pub(crate) fn passes_over(&mut self, number: Number) {
        if let Some(line) = &mut self.line {
            line.order.passes_over(number);
        }
    }

    /// The runner is closed.
    pub(super) fn line_is_over(&self) {
        if let Some(line) = &self.line {
            line.over.send_replace(true);
        }
    }

    /// The line has ended, and nothing of the graph reaches the log any more. A log is open as long
    /// as anybody has it, and a program can keep the runner for longer: with the `Outputs` of a
    /// source, or with the state of a component.
    pub(crate) fn lets_go_of_the_log(&mut self) {
        let Some(line) = &mut self.line else {
            return;
        };
        line.order.has_ended();
        let nodes = self.nodes.iter_mut().flatten();
        let indexes: Vec<_> = nodes.filter_map(|node| node.index.take()).collect();
        // They are code of the host.
        self.thrown_away.push(Box::new((line.log.take(), indexes)));
    }

    /// For who waits for the end of a logged graph. None in a memory graph.
    pub(crate) fn hears_the_end(&self) -> Option<watch::Receiver<bool>> {
        self.line.as_ref().map(|line| line.over.subscribe())
    }

    /// The error of a graph whose store has failed.
    #[inline]
    pub(crate) fn require_a_store(&self) -> Result<(), RunnerError> {
        match self.line.as_ref().and_then(|line| line.failed.as_ref()) {
            Some(failed) => Err(failed.clone()),
            None => Ok(()),
        }
    }

    #[inline]
    pub(crate) fn has_failed(&self) -> bool {
        self.line.as_ref().is_some_and(|line| line.failed.is_some())
    }

    /// A call of the controller that goes onto the line. Refused, it has changed nothing.
    #[inline]
    pub(super) fn takes_a_call(&mut self) -> Result<(), RunnerError> {
        self.takes_a_call_when(self.has_room())
    }

    /// The same for one that puts nothing there. It waits only for the rest of another call.
    pub(super) fn takes_a_call_without_a_write(&mut self) -> Result<(), RunnerError> {
        self.takes_a_call_when(self.rest.is_empty())
    }

    #[inline]
    fn takes_a_call_when(&mut self, can: bool) -> Result<(), RunnerError> {
        self.require_a_store()?;
        if can {
            return Ok(());
        }
        if let Some(line) = &mut self.line {
            line.controller_waits = true;
        }
        Err(RunnerError::WaitsForTheStore)
    }

    /// The store has everything, and nothing is left of a call.
    pub(super) fn is_stored(&self) -> bool {
        let flow = self.flow.as_logged();
        self.rest.is_empty() && flow.is_none_or(|flow| flow.flow().log().line().len() == 0)
    }

    pub(crate) fn line_now(&self) -> Option<LineNow> {
        let (flow, line) = (self.flow.as_logged()?, self.line.as_ref()?);
        let log = flow.flow().log();
        let waiting = self.nodes.iter().flatten();
        let waiting =
            waiting.filter(|node| node.waits_for_the_store || node.waits_for_stored_senders());
        Some(LineNow {
            steps_behind: log.logging().ahead,
            not_stored: log.line().len(),
            waiting: waiting.map(|node| node.id.clone()).collect(),
            call_waits: line.controller_waits || !self.rest.is_empty(),
        })
    }

    // ---- The rest of a call

    /// Does this now, or in its order after what waits for the line already.
    #[inline]
    pub(super) fn follows(&mut self, what: Rest) -> Result<(), RunnerError> {
        match self.rest.is_empty() {
            true => self.does(what),
            false => {
                self.leaves_for_later(what);
                Ok(())
            }
        }
    }

    pub(super) fn leaves_for_later(&mut self, what: Rest) {
        // One look at all components is enough for two reasons to look.
        let again = matches!(what, Rest::Settle) && matches!(self.rest.back(), Some(Rest::Settle));
        if !again {
            self.rest.push_back(what);
        }
    }

    /// The plan that a call was taken with and that the component does not have yet. A call that
    /// waits for nothing changes that one: the component comes back with it.
    pub(super) fn plan_that_waits(&mut self, at: Place) -> Option<&mut ComponentPlan> {
        self.rest.iter_mut().find_map(|rest| match rest {
            Rest::Replan(replan) if replan.at == at => Some(&mut replan.plan),
            Rest::Exchange(exchange) if exchange.at == at => Some(&mut exchange.plan),
            Rest::BeginsWith(begins) if begins.at == at => Some(&mut begins.plan),
            _ => None,
        })
    }

    /// The ports that the component has when the exchange that was taken is over. Its new object
    /// has them at once.
    pub(super) fn ports_that_wait(&self, at: Place) -> Option<&Arc<Form>> {
        self.rest.iter().find_map(|rest| match rest {
            Rest::Exchange(exchange) if exchange.at == at => Some(&exchange.form),
            _ => None,
        })
    }

    /// The component would lose something if it were erased: its object has been started, or it has
    /// run in an earlier process, or it is in error, which is a part of its data (LG6). An erase that
    /// waits for the store has happened.
    pub(crate) fn has_something_of(&self, at: Place) -> bool {
        let is_erased = |rest: &Rest| match rest {
            Rest::Report(it, report) => *it == at && report.lifecycle == Lifecycle::NotInGraph,
            _ => false,
        };
        let is_in_error = self
            .node(at)
            .is_ok_and(|node| !node.lost_at_the_load.is_empty());
        let has = is_in_error || self.flow.has_run(at) || !self.flow.holds_nothing(at);
        has && !self.rest.iter().any(is_erased)
    }

    /// The removal of the component was taken, and waits for the store.
    pub(super) fn is_on_its_way_out(&self, at: Place) -> bool {
        let mut rest = self.rest.iter();
        rest.any(|rest| matches!(rest, Rest::Removes(it) if *it == at))
    }

    /// G9: a person has started the component again, which ends its error. That call was taken, and
    /// what is left of it waits for the store.
    pub(super) fn is_started_again(&self, at: Place) -> Result<bool, FlowError> {
        let starts = |rest: &Rest| match rest {
            Rest::Report(it, report) => *it == at && report.lifecycle == Lifecycle::Running,
            _ => false,
        };
        Ok(self.flow.joint(at)?.failed_for_its_error && self.rest.iter().any(starts))
    }

    fn does(&mut self, what: Rest) -> Result<(), RunnerError> {
        match what {
            Rest::Report(at, report) => self.reports(at, report),
            Rest::Command(at, command) => self.commands(at, command),
            Rest::IsToLeave(at, leaves) => self.follows_who_leaves(at, leaves),
            Rest::Sent(sender) => self.follows_who_lost(sender),
            Rest::PutOff(at, asked) => self.does_put_off(at, asked),
            Rest::Moved(moved) => self.moves_the_input(moved),
            Rest::Replan(replan) => self.replans(replan),
            Rest::Exchange(exchange) => self.takes_its_place_in_the_graph(exchange),
            Rest::BeginsWith(begins) => self.begins_with_its_plan(begins),
            Rest::Removes(at) => self.removes_what_is_erased(at),
            Rest::Record(at) => self.writes_its_record(at),
            Rest::Settle => self.settles(),
        }
    }

    fn goes_on(&mut self) -> Result<(), RunnerError> {
        let mut rest = std::mem::take(&mut self.rest);
        let mut done = Ok(());
        // What one of them leaves comes before the others.
        while done.is_ok() && self.is_free() {
            let Some(next) = rest.pop_front() else {
                break;
            };
            done = self.does(next);
        }
        // After an error `store_failed` throws it away, when the lock is open.
        self.rest.append(&mut rest);
        done
    }

    // ---- The names

    /// The definition of the graph is about to change: the writes that are on the line keep
    /// the names of now.
    pub(super) fn definition_changes(&mut self) {
        self.notes_the_names();
        if let Some(line) = &mut self.line {
            line.names = None;
        }
    }

    fn notes_the_names(&mut self) {
        let (Some(flow), Some(line)) = (self.flow.as_logged(), self.line.as_ref()) else {
            return;
        };
        let noted = line.named.back().map_or(0, |(number, _)| *number);
        let writes = flow.flow().log().line().map(|write| write.number);
        let new: Vec<_> = writes.filter(|number| *number > noted).collect();
        if new.is_empty() {
            return;
        }
        let names = self.names_of_now();
        if let Some(line) = &mut self.line {
            line.named
                .extend(new.into_iter().map(|number| (number, names.clone())));
        }
    }

    /// The names of a component and a connection are looked up once after each change of the
    /// definition and not at each write, because most writes have the same.
    fn names_of_now(&mut self) -> Arc<Names> {
        let names = self.line.as_ref().and_then(|line| line.names.clone());
        let names = names.unwrap_or_else(|| Arc::new(self.names()));
        if let Some(line) = &mut self.line {
            line.names = Some(names.clone());
        }
        names
    }

    pub(super) fn names(&self) -> Names {
        let mut names = Names::default();
        for (at, node) in self.nodes.iter().enumerate() {
            let (at, Some(node)) = (Place(at), node) else {
                continue;
            };
            let member = Member {
                component: node.id.clone(),
                is_for_notices: self.is_a_sender_of_notices(at),
            };
            let ports = node.ports.out_ports().iter();
            let ports = ports.map(|port| port.name().to_owned()).collect();
            names.name_component(at, member, ports);
            names.epochs_after(at, node.epochs_after);
        }
        for (connection, port) in &self.in_ports {
            names.name_input(*connection, port.to_string());
        }
        names
    }

    // ---- The line

    /// L1: the oldest write that the task of the line has not taken yet.
    pub(crate) fn next_write(&mut self) -> Option<ToStore> {
        let write = self.flow.as_logged_mut()?.next_write()?;
        let line = self.line.as_mut()?;
        let with = line.with.remove(&write.number);
        let gone = line
            .named
            .partition_point(|(number, _)| *number < write.number);
        line.named.drain(..gone);
        let names = match line.named.front() {
            Some((number, names)) if *number == write.number => names.clone(),
            // The definition is as it was when the write came onto the line.
            _ => self.names_of_now(),
        };
        Some(ToStore {
            write,
            names,
            // C9: a load gets its number before its first write is on the line, so no write
            // has an id of a load that the store does not count.
            epochs: self.epochs.to_store(self.last_number),
            with,
        })
    }

    /// The line has something to do for its task, or its task can end.
    #[inline]
    pub(crate) fn wakes_the_line(&self) -> bool {
        // The first look is all that a memory graph pays, at each unlock.
        self.line.is_some() && self.has_a_write_or_the_end()
    }

    fn has_a_write_or_the_end(&self) -> bool {
        let flow = self.flow.as_logged();
        flow.is_some_and(|flow| flow.flow().log().has_a_write_to_give()) || self.line_has_ended()
    }

    /// The runner is closed, and nothing comes onto the line any more.
    pub(crate) fn line_has_ended(&self) -> bool {
        let is_empty = |flow: &super::flow::LoggedFlow| flow.flow().log().line().len() == 0;
        self.has_failed()
            || (self.closed && self.rest.is_empty() && self.flow.as_logged().is_none_or(is_empty))
    }

    /// L1: the store has these writes, the oldest ones of the line in their order. What waited for
    /// them goes on: first the pushes whose writes they are (L3), then a reaction that waits to
    /// begin (A15), then the rest of a call, and then everything else. Returns the pushes, which
    /// the line answers at last.
    ///
    /// With each is how long the store took for it, which is known when somebody hears the moments.
    pub(crate) fn stored(
        &mut self,
        writes: impl IntoIterator<Item = (u64, Option<Duration>)>,
    ) -> Vec<Made> {
        let mut made = Vec::new();
        if self.has_failed() {
            // Each push has got that answer.
            return made;
        }
        let was_free = self.is_free();
        let mut writes = writes.into_iter();
        let stored = writes.try_for_each(|(number, took)| -> Result<_, RunnerError> {
            made.extend(self.has_stored(number, took)?);
            Ok(())
        });
        let begun = stored.and_then(|()| self.begins_first());
        if let Err(error) = begun.and_then(|()| self.goes_on()) {
            // A fault of the runner: a call was taken, and cannot be done to its end.
            self.store_failed(Arc::new(error));
            return made;
        }
        if let Some(line) = &mut self.line {
            line.controller_waits = false;
            line.order.the_store_has_answered();
        }
        for node in self.nodes.iter_mut().flatten() {
            let waited = std::mem::take(&mut node.waits_for_the_store);
            if waited || !was_free {
                node.turn.send_replace(());
            }
        }
        made
    }

    /// The store has the oldest write of the line. Returns the push whose write it is.
    fn has_stored(
        &mut self,
        number: u64,
        took: Option<Duration>,
    ) -> Result<Option<Made>, RunnerError> {
        if let Some(flow) = self.flow.as_logged_mut() {
            flow.store(number)?;
        }
        self.observe(|| Observed::Stored(number));
        if let Some(took) = took {
            self.tells_stored(self.on_the_line(), took);
        }
        self.accepts(number)
    }

    /// The store did not take a write, or cannot say that it has it. The graph has ended: nothing
    /// happens any more, every call gets this one error, and every object goes back. No component
    /// has failed.
    pub(crate) fn store_failed(&mut self, cause: Cause) {
        let Some(flow) = self.flow.as_logged_mut() else {
            return;
        };
        let oldest = flow.flow().log().line().next().map(|write| write.number);
        // Refused when no write is out: after a fault of the runner, or of an index. The error
        // that is kept here stops everything all the same.
        let _ = oldest.map(|number| flow.store_failed(number));
        // A plan has code of the host.
        let rest = std::mem::take(&mut self.rest);
        self.thrown_away.push(Box::new(rest));
        if let Some(line) = &mut self.line {
            let failed = RunnerError::StoreFailed(cause);
            for made in line.made.drain(..) {
                made.answers(Err(failed.clone()));
            }
            line.failed = Some(failed);
            line.over.send_replace(true);
            (line.controller_waits, line.names) = (false, None);
            line.named.clear();
            // The sessions are code of the host.
            let with = std::mem::take(&mut line.with);
            self.thrown_away.push(Box::new(with));
        }
        for node in self.nodes.iter_mut().flatten() {
            (node.leaving, node.run) = (true, None);
            (node.waits_for_the_store, node.not_yet) = (false, None);
            node.turn.send_replace(());
        }
    }

    // ---- What goes with a write

    /// How many writes are on the line. A memory graph has none.
    pub(super) fn on_the_line(&self) -> usize {
        let flow = self.flow.as_logged();
        flow.map_or(0, |flow| flow.flow().log().line().len())
    }

    /// The number of the first write of the action that has just happened. There were `before`
    /// writes on the line before it, and the lock was not open since.
    pub(super) fn write_after(&self, before: usize) -> Result<u64, FlowError> {
        let flow = self.flow.as_logged();
        let write = flow.and_then(|flow| Some(flow.flow().log().line().nth(before)?.number));
        // Every action of a logged flow that sends or erases something has a write.
        write.ok_or(FlowError::Refused {
            action: Action::Store,
            reason: Reason::NothingToStore,
        })
    }

    /// This goes with the first write of the action of this component that has just happened. There
    /// were `before` writes on the line before it, and the lock was not open since.
    ///
    /// A record that no write has yet goes with it, so the store never has what an object made with
    /// new settings without the record of them. An erase takes none ([`Self::is_erased`]).
    pub(super) fn goes_with(
        &mut self,
        at: Place,
        before: usize,
        mut with: With,
    ) -> Result<(), FlowError> {
        if self.line.is_none() {
            return Ok(());
        }
        let node = self.node_mut(at)?;
        if !with.data.is_erased && std::mem::take(&mut node.record_is_new) {
            with.data.record.clone_from(&node.record);
        }
        if with.session.is_none() && with.erasure.is_none() && with.data.is_empty() {
            return Ok(());
        }
        let number = match self.write_after(before) {
            Ok(number) => number,
            Err(error) => {
                self.thrown_away.push(Box::new(with));
                return Err(error);
            }
        };
        let Some(line) = self.line.as_mut() else {
            return Ok(());
        };
        if let Some(session) = &with.session {
            session.goes_onto_the_line();
        }
        line.with.insert(number, with);
        Ok(())
    }

    /// The record of the data of this component is on the line, when no write has taken it yet.
    /// Nothing else changes.
    fn writes_its_record(&mut self, at: Place) -> Result<(), RunnerError> {
        // It can have left since this was asked.
        let node = self.node(at).ok().filter(|node| node.record_is_new);
        let Some(with) = node.map(|node| With::of(node.id.clone())) else {
            return Ok(());
        };
        let before = self.on_the_line();
        match self.flow.writes_no_change(at) {
            Err(error) if super::flow::waits(&error) => {
                self.leaves_for_later(Rest::Record(at));
                Ok(())
            }
            written => {
                written?;
                self.observe(|| Observed::WritesNoChange(at));
                Ok(self.goes_with(at, before, with)?)
            }
        }
    }

    /// LG3, A14: the component begins again, or leaves, with the action that has just happened.
    /// The write of that action takes away its state, its indexes, its notices and what it said
    /// of its log, so nothing of an earlier epoch comes back as valid.
    ///
    /// G9: an error that the runner keeps for it is no part of an earlier epoch. When it `stays`
    /// in the graph, the same write has the error. It has the record too, because the component
    /// begins with this write. One that only leaves, or that begins with the next write, has none:
    /// after a crash between the two nothing says that there is data.
    pub(super) fn is_erased(
        &mut self,
        at: Place,
        before: usize,
        stays: bool,
    ) -> Result<(), FlowError> {
        if self.line.is_none() || self.is_a_sender_of_notices(at) {
            return Ok(());
        }
        let node = self.node(at)?;
        let mut with = With::of(node.id.clone());
        with.erasure = node.index.as_ref().map(commit::Index::erasure);
        with.data.is_erased = true;
        with.data.record = node.record.clone().filter(|_| stays);
        let lost = node.lost_at_the_load.iter().filter(|_| stays);
        let lost: Vec<Arc<str>> = lost.map(|input| input.port.as_str().into()).collect();
        with.data.in_error = lost.iter().map(|port| (port.clone(), true)).collect();
        let node = self.node_mut(at)?;
        node.stored_error = lost;
        node.record_is_new &= !stays;
        self.goes_with(at, before, with)
    }

    /// G9: the action that has just happened is the first with a write since a start request
    /// ended the error that the store has. That write takes the error away.
    pub(super) fn error_has_ended(&mut self, at: Place, before: usize) -> Result<(), FlowError> {
        let node = self.node_mut(at)?;
        if node.stored_error.is_empty() || !node.lost_at_the_load.is_empty() {
            return Ok(());
        }
        let ended = std::mem::take(&mut node.stored_error);
        let mut with = With::of(node.id.clone());
        with.data.in_error = ended.into_iter().map(|port| (port, false)).collect();
        self.goes_with(at, before, with)
    }

    /// The hidden sender of the notices of a component has the id of the component (C10).
    pub(super) fn is_a_sender_of_notices(&self, at: Place) -> bool {
        let node = self.node(at);
        node.is_ok_and(|node| self.places.get(&node.id) != Some(&at))
    }

    /// A call of an index was refused because the log is closed. That is the end of the graph,
    /// also when no write has met it. Returns whether that is so now: while a write is out, the
    /// answer to it comes first and says the cause.
    pub(crate) fn log_is_closed(&mut self, why: &str) -> bool {
        let Some(flow) = self.flow.as_logged() else {
            return true;
        };
        if self.has_failed() {
            return true;
        }
        if flow.flow().log().write_is_out() {
            return false;
        }
        self.store_failed(Arc::new(GraphLogError::Closed(why.to_owned())));
        true
    }

    // ---- A push, and the end of a step

    /// C6: a push of a source can be taken or refused now. It is asked before anything of it
    /// has happened. One that is refused does not wait for the store to hear so. A memory graph always says yes, and pays for no more than that.
    #[inline]
    pub(crate) fn can_push(
        &self,
        at: Place,
        owner: Owner,
        run: Option<u64>,
        writes: &StepWrites,
        place: Option<&InTheQueue<'_>>,
    ) -> Result<bool, RunnerError> {
        let Some(line) = &self.line else {
            return Ok(true);
        };
        self.require_a_store()?;
        let its_run = self.is_there(at, owner) && self.node(at)?.run == run;
        let (number, is_behind) = match place {
            Some(place) => (
                line.order.number_of_the_push(place.source, &place.turn),
                false,
            ),
            None => (
                None,
                its_run && line.order.has_a_queue(self.node(at)?.number),
            ),
        };
        let is_first = !is_behind && self.is_first(number);
        Ok(!its_run
            || (is_first && self.has_room() && !self.waits_for_an_answer(at, writes)?)
            || (self.is_followed(at) && self.require_right_push(at, owner, run, writes).is_err()))
    }

    /// Nothing is left of a call that changes the state or the switch of this component.
    fn is_followed(&self, at: Place) -> bool {
        !self.rest.iter().any(|rest| match rest {
            Rest::Report(of, _) | Rest::Command(of, _) | Rest::PutOff(of, _) => *of == at,
            // One that is to leave works on. The reader is no source, and the others do not work.
            Rest::IsToLeave(..)
            | Rest::Sent(_)
            | Rest::Settle
            | Rest::Moved(_)
            | Rest::Replan(_)
            | Rest::Exchange(_)
            | Rest::BeginsWith(_)
            | Rest::Removes(_)
            | Rest::Record(_) => false,
        })
    }

    /// The same for the end of a step.
    #[inline]
    pub(crate) fn can_take(&self, at: Place, writes: &StepWrites) -> Result<bool, RunnerError> {
        if self.line.is_none() {
            return Ok(true);
        }
        self.require_a_store()?;
        Ok(self.has_its_place(at) && !self.waits_for_an_answer(at, writes)?)
    }
}
