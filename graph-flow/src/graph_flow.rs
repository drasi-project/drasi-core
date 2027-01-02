// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The states of the components and the flow together, as the design models
//! `lib/spec/graph_flow.qnt` and `lib/spec/unit_flow.qnt` join them for the
//! memory graph, and `lib/spec/graph_flow_logged.qnt` for the logged graph:
//! which state lets data flow, what a stop and a removal do to the data, what a
//! new object of a component begins with, and a crash.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::action::{Action, FlowError, Reason};
use crate::flow::{Command, Flow, ObjectEvent, Output, Ticket};
use crate::graph::{
    ComponentDefinition, ComponentId, Connection, Graph, GraphError, PortId, Start,
};
use crate::log::{Log, Logged, Logging, Memory};
use crate::stored::{Stored, Write};
use crate::world::{Phase, Switch};

mod in_place;

pub use in_place::Change;

/// What the flow must know of the state of a component. The states of the
/// design are in `lib/spec/component_state.qnt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    /// The component is not in the graph.
    NotInGraph,
    /// It is in the graph, in any state but the two below.
    AtRest,
    /// Running.
    Running,
    /// Stopping: the graph called `stop`, and it has not returned.
    Stopping {
        /// G4: the call was with `StopMode::Abort`, and not with `StopMode::Drain`.
        abort: bool,
    },
}

/// The initialized object of a component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    /// Which object it is. Two objects of one component have different numbers.
    pub number: u64,
    /// UF2: what the component answered when it was asked what the planned
    /// change loses. It matters only when this object takes the place of
    /// another in one step (a switch, or a switch back). An object of a
    /// component that had none always begins again (G6).
    pub keeps_data: bool,
}

/// What the graph says about one component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// Its state.
    pub lifecycle: Lifecycle,
    /// Its object. A staged object is not one: it takes no part in the flow (UF3).
    pub object: Option<Object>,
}

/// Why the graph cannot have said the truth about a component, or left out a state between two reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportFault {
    /// A component that is not in the graph has an object.
    ObjectOutsideTheGraph,
    /// A component is Running or Stopping without an object.
    StartedWithoutAnObject,
    /// A component went from Stopping to Running with no state in between.
    RunningAfterStopping,
    /// A component is Running or Stopping with an object that the flow had not
    /// seen before. An object is there, or is switched to, before it is started.
    StartedWithANewObject,
    /// In a logged graph an object took the place of another in one step. No
    /// model joins a switch of a host with the logged graph.
    ExchangedInALoggedGraph,
    /// LG3: a component of a logged graph was reported as not in the graph, the
    /// flow has not released what it keeps for it, and now it is in the graph
    /// again. It would go on with the data of the one that left. Report first
    /// that it is not in the graph, until the flow has followed that.
    AddedAgainTooEarly,
}

/// What the graph must do now for the component that it reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Due {
    /// Nothing.
    Nothing,
    /// G9: fail the component for its error: call `stop` with
    /// `StopMode::Abort`, and record a failure that the graph does not retry.
    /// The flow takes the component as Stopping from now on.
    FailForItsError,
    /// G4: `stop` may return, because the component does not process any more.
    /// When the drain goes on, [`GraphFlow::stop_may_return`] says later that it is over.
    StopMayReturn,
}

/// What one step of [`GraphFlow::follow`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Followed {
    /// The flow has followed the component: there was nothing to do.
    Everything,
    /// The flow did one step. There can be another one to do.
    OneStep,
    /// G9, LG6: the component is in error, and the graph must fail it, as
    /// [`Due::FailForItsError`] says. Its flow stops in the next step.
    Fails,
}

/// What joins the state of one component with its flow. The model's `Joint`
/// has a set of components for each of the fields but the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Joint {
    /// The state that the graph reported last, and that the flow has followed.
    /// In a logged graph it is [`Lifecycle::NotInGraph`] from the first such
    /// report on, also while the release of the component waits for the store.
    pub lifecycle: Lifecycle,
    /// G3: the switch as the user set it. [`ComponentState::switch`](crate::ComponentState::switch) is its effect.
    pub on: bool,
    /// The number of the object that the flow has taken note of. The model's `live`.
    pub object: Option<u64>,
    /// G6: the present object began again, and has not processed yet.
    pub fresh: bool,
    /// G9: the graph has failed the component for its error, and the error has
    /// not ended. The model's `errors`.
    pub failed_for_its_error: bool,
    /// P5: the graph has begun to remove the component ([`GraphFlow::leaves`]).
    /// The model's `retire`.
    pub removed: bool,
    /// G4: it was Running, and is at rest without a stop, for a moment of a
    /// change. The model's `atPause`.
    pub paused: bool,
}

impl Joint {
    fn first(on: bool) -> Self {
        Self {
            lifecycle: Lifecycle::NotInGraph,
            on,
            object: None,
            fresh: false,
            failed_for_its_error: false,
            removed: false,
            paused: false,
        }
    }

    /// G4: whether the component is paused after this report.
    fn pauses(&self, report: Report) -> bool {
        report.lifecycle == Lifecycle::AtRest
            && report.object.is_some()
            && (self.paused || self.lifecycle == Lifecycle::Running)
    }

    fn check(&self, report: Report) -> Result<(), ReportFault> {
        let started = matches!(
            report.lifecycle,
            Lifecycle::Running | Lifecycle::Stopping { .. }
        );
        match report.object {
            Some(_) if report.lifecycle == Lifecycle::NotInGraph => {
                Err(ReportFault::ObjectOutsideTheGraph)
            }
            None if started => Err(ReportFault::StartedWithoutAnObject),
            Some(object) if started && self.object != Some(object.number) => {
                Err(ReportFault::StartedWithANewObject)
            }
            _ if report.lifecycle == Lifecycle::Running
                && matches!(self.lifecycle, Lifecycle::Stopping { .. }) =>
            {
                Err(ReportFault::RunningAfterStopping)
            }
            _ => Ok(()),
        }
    }

    /// G1, G4: a component that left Running drains, or stops at once. G1, G3:
    /// a component that is Running with its switch on starts. The model's `flowEvent`.
    fn flow_event(&self, lifecycle: Lifecycle, switch: Switch) -> Option<Command> {
        match (switch, lifecycle) {
            (Switch::On, Lifecycle::Running) => None,
            (Switch::On, Lifecycle::Stopping { abort: false }) => Some(Command::Drain),
            (Switch::On, _) => Some(Command::Stop),
            (Switch::Draining, Lifecycle::Running | Lifecycle::Stopping { abort: false }) => None,
            (Switch::Draining, _) => Some(Command::Stop),
            (Switch::Off, Lifecycle::Running) if self.on => Some(Command::Start),
            (Switch::Off, _) => None,
        }
    }

    /// G5, G6, UF2: the object is gone, the component has a new one, or
    /// another one is in its place. The model's `objectEvent`.
    fn object_event(&self, object: Option<Object>) -> Option<ObjectEvent> {
        match (self.object, object) {
            (Some(_), None) => Some(ObjectEvent::Gone),
            (None, Some(_)) => Some(ObjectEvent::New),
            (Some(old), Some(new)) if old != new.number && !new.keeps_data => {
                Some(ObjectEvent::BeginsAgain)
            }
            _ => None,
        }
    }
}

/// The flow of a graph whose components have states, and come and go.
///
/// The graph calls [`changed`](Self::changed) whenever something about one
/// component changed, and does what the answer says. The steps of the data are
/// the methods of [`Flow`] with the same names, and [`flow`](Self::flow)
/// answers every question about the data. As in the model, no step of the data
/// and no command comes while the flow has not followed a component: a push
/// or a reduce can take the place of a reader, and [`behind`](Self::behind) names it then.
///
/// A component is first added ([`add_component`](Self::add_component)) and is
/// then not in the graph until a report says so. A component that leaves the
/// graph can stay here, as in the model: the buffers of its OUT ports stay for
/// its readers (G5), and it can be in the graph again under the same id.
/// [`remove_component`](Self::remove_component) forgets it.
///
/// In a logged graph the definition is not on the line of writes (LG5), and
/// what the flow keeps for a component changes only through the line. So the
/// changes of the graph put no write on the line, and in the middle of an
/// action they are refused as every action is ([`GraphError::WaitsForTheStore`]).
///
/// In a logged graph (`L` is [`Logged`]) each change of the flow that follows a
/// state goes onto the line of writes (LG1). When the line is full,
/// [`changed`](Self::changed) says that it waits for the store, and
/// [`behind`](Self::behind) names the component until it was called again.
/// Until then only the answer of the store ([`store`](Self::store)) and
/// [`accept`](Self::accept) go on. While the flow
/// [is in an action](Flow::is_in_an_action), `accept` waits too, and so does
/// every call that changes what the flow knows of a component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphFlow<P, L = Memory> {
    flow: Flow<P, L>,
    /// In the order of the ids of the components.
    joints: Vec<Joint>,
    /// The components that are Running and that a push made lose their place,
    /// so [`changed`](Self::changed) has to be called for them. In a logged
    /// graph also those that wait for the store, or that a crash left behind.
    behind: BTreeSet<ComponentId>,
    /// LG2, LG3: the epoch with which each component began, since it was added.
    /// Zero: the graph keeps nothing for it. Empty in a memory graph.
    born: Vec<u64>,
}

impl<P> GraphFlow<P> {
    /// The flow at first: no component is in the graph yet. The switch of each
    /// is as its definition says. S9: a component that grows its buffer before
    /// a push is refused, because no model joins that with the states. It can
    /// check for itself, and call [`resize`](Self::resize).
    pub fn new(graph: Graph) -> Result<Self, GraphError> {
        let joints = first_joints(&graph)?;
        Ok(Self {
            flow: Flow::switched_off(graph),
            joints,
            behind: BTreeSet::new(),
            born: Vec::new(),
        })
    }

    // ---- A graph that changes

    /// Adds a component without inputs. It is not in the graph until a report
    /// says so. An id of a component that was removed can be used again.
    pub fn add_component(
        &mut self,
        definition: ComponentDefinition,
    ) -> Result<ComponentId, GraphError> {
        self.added(definition)
    }
}

/// What only a logged graph does.
impl<P: Clone, T> GraphFlow<P, Logged<P, T>> {
    /// The flow of a logged graph, from what the store has: every start of a
    /// process makes it with this one call. `graph`, `stored` and `graph_time`
    /// are as for [`Flow::logged`], and `in_graph` is as for [`crash`](Self::crash).
    ///
    /// With an empty store it is the graph at first, as [`new`](GraphFlow::new)
    /// makes the one of a memory graph. Else it is what [`crash`](Self::crash)
    /// makes of the flow that wrote `stored` (LG4): no component has an object,
    /// and [`behind`](Self::behind) names the components that the flow has to
    /// follow first. LG5: each switch is as `graph` says
    /// ([`ComponentDefinition::switched_on`]), which must be as the user set it last.
    ///
    /// A component that the store has and the definition has not is released
    /// (LG3). There are two ways to name it. When `graph` has no such component,
    /// as [`Flow::logged`] says, the first write releases it, and there is no more
    /// to do. When `graph` has its place still and `in_graph` does not name it,
    /// it is reported as [`Lifecycle::NotInGraph`] and removed, as after a crash.
    ///
    /// # Which components go on
    ///
    /// In the model a new object goes on when `keeps` holds
    /// (`graph_flow_logged.qnt`: `born != 0 and epoch >= born`), and else its
    /// component begins again. `born` is not stored. It is zero from the
    /// beginning and from an erase on (`follow`: `released`), and else the epoch
    /// of a beginning (`follow`: `begunAgain`), which is never zero and is in the
    /// same write. So a component goes on when the store has it with an epoch
    /// that is not zero, unless
    ///
    /// - it is a reader that has its starting data and no position, not even a
    ///   lost one: only an erase leaves that, and the component begins again;
    /// - its inputs or its OUT ports are others now: it has begun again already, in the first
    ///   write, and its object goes on from that beginning.
    ///
    /// # An erase that was open
    ///
    /// An erase is a report that a component is not in the graph (LG3). It is open
    /// until the store has what follows it: the first write after
    /// [`remove_component`](Self::remove_component), or the new beginning of a
    /// component that was added again under its old id. Before that a component
    /// can look in `stored` as if it had stayed: always when the store has not
    /// the erase, and also when it has, for a source and for a reader that
    /// never had its starting data. So the caller stores beside the data whose
    /// data it is, in the write with which a component begins. In a new process it
    /// reports a component whose data is of another definition, or has no such
    /// mark, as [`Lifecycle::NotInGraph`] ([`changed`](Self::changed))
    /// before it gives it an object. The component then begins again.
    pub fn logged(
        graph: Graph,
        logging: Logging,
        stored: &Stored<P, T>,
        graph_time: u64,
        in_graph: &BTreeSet<ComponentId>,
    ) -> Result<Self, LoggedGraphError> {
        first_joints(&graph)?;
        let unknown = |c: &&ComponentId| graph.definition(c.0).is_none();
        if let Some(unknown) = in_graph.iter().find(unknown) {
            return Err(FlowError::UnknownComponent(*unknown).into());
        }
        let flow = Flow::logged_switched_off(graph, logging, stored, graph_time)?;
        // The flow can have more places than the graph that it was given.
        let joints = first_joints(flow.graph())?;
        let inputs = stored.inputs();
        let goes_on = |c: ComponentId| {
            let row = stored.components.get(&c);
            let row = row.filter(|row| row.epoch > 0 && flow.graph().definition(c.0).is_some());
            let released = |row| inputs.get(&c).is_some_and(|i| i.were_released(row));
            row.is_some_and(|row| !released(row))
        };
        // It began with the first epoch or with a later one. `keeps` is the same for both.
        let born = (0..joints.len()).map(|c| u64::from(goes_on(ComponentId(c))));
        let mut joined = Self {
            born: born.collect(),
            joints,
            behind: BTreeSet::new(),
            flow,
        };
        joined.comes_back(in_graph, stored);
        Ok(joined)
    }

    /// LG4, LG5, LG6: the states of the components when the process has started again.
    fn comes_back(&mut self, in_graph: &BTreeSet<ComponentId>, stored: &Stored<P, T>) {
        for (c, joint) in self.joints.iter_mut().enumerate() {
            *joint = Joint {
                lifecycle: if in_graph.contains(&ComponentId(c)) {
                    Lifecycle::AtRest
                } else {
                    Lifecycle::NotInGraph
                },
                object: None,
                fresh: false,
                failed_for_its_error: false,
                on: joint.on,
                // A crash forgets that a component was to leave. One that the definition does not
                // have any more is not in the graph.
                removed: false,
                paused: false,
            };
        }
        for c in (0..self.joints.len()).map(ComponentId) {
            let epoch = self.flow.state(c).map_or(0, |state| state.epoch);
            let begun = stored.components.get(&c).is_some_and(|x| x.epoch < epoch);
            if let Some(born) = self.born.get_mut(c.0).filter(|_| begun) {
                // LG3: it has begun again for its other ports, so its next object does not do that once more.
                *born = if in_graph.contains(&c) { epoch } else { 0 };
            }
            self.note_behind(c);
        }
    }

    /// [`Flow::next_write`]. The store goes on also while the flow has not followed a component (LG1).
    pub fn next_write(&mut self) -> Option<Arc<Write<P, T>>> {
        self.flow.next_write()
    }

    /// [`Flow::store`]. As [`next_write`](Self::next_write), at any time.
    pub fn store(&mut self, number: u64) -> Result<(), FlowError> {
        self.flow.store(number)
    }

    /// Adds a component without inputs, as [`add_component`](GraphFlow::add_component)
    /// does in a memory graph. L3: a reaction is given a record only when the
    /// store has it. The store has nothing of the component before its first stored step.
    ///
    /// As every change of the graph it is refused in the middle of an action
    /// ([`GraphError::WaitsForTheStore`]).
    pub fn add_component(
        &mut self,
        definition: ComponentDefinition,
        is_reaction: bool,
    ) -> Result<ComponentId, GraphError> {
        let component = self.added(definition)?;
        if is_reaction {
            self.flow.add_reaction(component);
        }
        Ok(component)
    }

    /// [`Flow::store_failed`].
    pub fn store_failed(&mut self, number: u64) -> Result<(), FlowError> {
        self.flow.store_failed(number)
    }

    /// [`Flow::with_part`]. [`changed`](Self::changed) can put more than one
    /// write on the line: the part is in the first.
    pub fn with_part<R>(
        &mut self,
        part: T,
        action: impl FnOnce(&mut Self) -> Result<R, FlowError>,
    ) -> (Result<R, FlowError>, Option<T>) {
        let outer = self.flow.exchange_part(Some(part));
        let answer = action(self);
        (answer, self.flow.exchange_part(outer))
    }

    /// [`Flow::accept`]. This goes on also while the flow has not followed a component.
    pub fn accept(&mut self, source: ComponentId) -> Result<(), FlowError> {
        self.flow.accept(source)
    }

    /// LG4: the process ends at any moment, and starts again. The data is as
    /// the store has it. No component has an object, and none is failed for its
    /// error any more (LG6). LG5: a crash takes back no part of the definition.
    /// Each switch is as the user set it, and `in_graph` names the components
    /// that the definition has. The graph says it, and not the last report: a
    /// component can have come or gone, and the flow had not followed that yet.
    /// [`behind`](Self::behind) names the components that the flow has to
    /// follow before anything else. `stored` is as for [`Flow::crash`].
    ///
    /// The components and the connections stay as the four changes of the graph
    /// left them, whether the store had heard of a change or not: what the
    /// store has of a component or a connection that is gone is released by the
    /// write that this puts on the line. A component whose inputs changed had
    /// been erased for that, so it does not go on with what the store has of it from
    /// before: when the store has data of it from other inputs than it has now,
    /// it begins again in that same write, and its next object goes on from there.
    /// So the caller gives no graph. A change of the definition that the flow had
    /// not heard of before the crash comes after it: when the store has that write, the caller reports each
    /// component that left as [`Lifecycle::NotInGraph`], and then makes the
    /// changes as always. Only from that write on do the parts of the
    /// store ([`Stored::parts`]) have none of a component that is gone.
    ///
    /// A component that was reported as not in the graph, and that the flow had
    /// not released, cannot be in `in_graph`: it was added again too early
    /// ([`ReportFault::AddedAgainTooEarly`]). Leave it out, report it as not in
    /// the graph after the crash, and then as added.
    pub fn crash(
        &mut self,
        in_graph: &BTreeSet<ComponentId>,
        stored: &Stored<P, T>,
    ) -> Result<(), FlowError> {
        for component in in_graph {
            self.flow.state(*component)?;
            self.require_not_leaving(*component, Lifecycle::AtRest)?;
        }
        self.flow.crash_switched_off(stored)?;
        self.comes_back(in_graph, stored);
        Ok(())
    }

    /// LG2, LG3: the epoch with which the component began, since it was added.
    /// Zero: the graph keeps nothing for it. The model's `born`, which outlives
    /// a crash as the definition does (LG5). In a new process it is only known
    /// that a component goes on ([`logged`](Self::logged)), and this is 1 for it.
    pub fn born(&self, component: ComponentId) -> Result<u64, FlowError> {
        self.born
            .get(component.0)
            .copied()
            .ok_or(FlowError::UnknownComponent(component))
    }
}

/// What both graphs do.
impl<P, L: Log<P>> GraphFlow<P, L> {
    /// The flow of the data: its graph, its state and its questions.
    pub fn flow(&self) -> &Flow<P, L> {
        &self.flow
    }

    // ---- A graph that changes. LG5: in a logged graph the definition is not on
    // the line of writes, so none of these puts a write there or needs room on it.

    fn added(&mut self, definition: ComponentDefinition) -> Result<ComponentId, GraphError> {
        let joint = Joint::first(definition.switched_on);
        let (graph, id) = self.flow.graph().with_component(definition.clone())?;
        keeps_its_buffers(id, &definition)?;
        self.flow.may_move()?;
        self.flow.move_to(graph);
        match self.joints.get_mut(id.0) {
            Some(place) => *place = joint,
            None => self.joints.push(joint),
        }
        if L::LOGGED && self.born.len() < self.joints.len() {
            self.born.push(0);
        }
        Ok(id)
    }

    /// Forgets a component that has no object, with the connections that it
    /// reads and the buffers of its OUT ports. It must have no reader.
    ///
    /// In a logged graph the data of a component outlives its object, and only
    /// its removal from the graph erases it (LG3). So the component is first
    /// reported as [`Lifecycle::NotInGraph`] ([`changed`](Self::changed)):
    /// that step releases what the flow keeps for it, through the line of
    /// writes. Before it is on the line the component is not forgotten
    /// ([`GraphError::IsNotErased`]), and so nothing else gets its id. The next
    /// write says that it is gone, and its epoch stays in the store (C9).
    pub fn remove_component(&mut self, component: ComponentId) -> Result<(), GraphError> {
        let graph = self.flow.graph().without_component(component)?;
        if self.has_object(component) {
            return Err(GraphError::HasAnObject(component));
        }
        if self.is_kept(component) || !self.is_off(component) {
            return Err(GraphError::IsNotErased(component));
        }
        self.flow.may_move()?;
        self.flow.move_to(graph);
        self.set(component, Joint::first(false));
        self.behind.remove(&component);
        Ok(())
    }

    /// Connects a reader that has no object, or one whose object begins again and
    /// has never run: it holds nothing yet. K6: the connections make no cycle.
    ///
    /// In a logged graph a reader without an object can hold data (LG2). One
    /// that has run is refused ([`GraphError::ReaderKeepsItsData`]), and has to
    /// be erased first: report it as [`Lifecycle::NotInGraph`], change its
    /// connections, and report it as in the graph again (LG3).
    pub fn add_connection(&mut self, connection: Connection) -> Result<(), GraphError> {
        let graph = self.flow.graph().with_connection(connection)?;
        self.change_inputs(connection, graph)
    }

    /// Takes away a connection of a reader, as [`add_connection`](Self::add_connection)
    /// makes one. In a logged graph the next write takes its position out of the store.
    pub fn remove_connection(&mut self, connection: Connection) -> Result<(), GraphError> {
        let graph = self.flow.graph().without_connection(connection)?;
        self.change_inputs(connection, graph)
    }

    fn change_inputs(&mut self, connection: Connection, graph: Graph) -> Result<(), GraphError> {
        let reader = connection.reader;
        if self.has_run(reader) {
            return Err(GraphError::ReaderHasAnObject(connection));
        }
        if L::LOGGED && !self.holds_nothing(reader) {
            return Err(GraphError::ReaderKeepsItsData(connection));
        }
        self.flow.may_move()?;
        self.flow.move_to(graph);
        Ok(())
    }

    /// The component has an object, and that one has been started. So it takes no other
    /// connection, also when it holds nothing yet, as a reader that waits for its sender (G10).
    pub fn has_run(&self, component: ComponentId) -> bool {
        self.joints.get(component.0).is_some_and(|joint| {
            // `fresh` ends at the first start, and a switch that is off holds nothing back here.
            let holds_nothing = joint.fresh && joint.lifecycle == Lifecycle::AtRest;
            joint.object.is_some() && !holds_nothing
        })
    }

    /// LG3: the graph keeps something for the component. Only its removal from the graph releases that.
    fn is_kept(&self, component: ComponentId) -> bool {
        L::LOGGED && (self.born_with(component) != 0 || self.holds_a_place(component))
    }

    fn born_with(&self, component: ComponentId) -> u64 {
        self.born.get(component.0).copied().unwrap_or_default()
    }

    /// LG2: the graph has the beginning of the component, so a new object of it goes on. The model's `keeps`.
    fn keeps(&self, component: ComponentId) -> bool {
        let born = self.born_with(component);
        let state = self.flow.state(component);
        born != 0 && state.is_ok_and(|state| state.epoch >= born)
    }

    /// The component is as one that has never run: what its next object goes on with is nothing. A
    /// component of a logged graph that was erased is so too (LG3).
    pub fn holds_nothing(&self, component: ComponentId) -> bool {
        let (graph, world) = (self.flow.graph(), self.flow.world());
        self.is_off(component)
            && !world.holds_a_place(graph, component.0)
            && !(self.keeps(component) && world.has_run(graph, component.0))
    }

    fn is_off(&self, component: ComponentId) -> bool {
        self.switch(component) == Ok(Switch::Off)
    }

    // ---- The states of the components

    /// The flow follows one component: its state (G1, G4), its object (G5, G6,
    /// UF2) and its error (G9), in this order. The answer says what the graph
    /// must do now.
    ///
    /// The graph calls it after each change of the state or of the object of a
    /// component, for a component that [`behind`](Self::behind) names, and as
    /// often as it likes: the same report again changes nothing.
    ///
    /// In a logged graph it can wait for the store
    /// ([`FlowError::waits_for_the_store`]). The graph then calls it again with
    /// the same report after a [`Flow::store`]. Where the store may be no step
    /// behind, the call waits after each step that leaves another one, or the
    /// return of `stop`, to do.
    pub fn changed(&mut self, component: ComponentId, report: Report) -> Result<Due, FlowError> {
        let mut report = report;
        let mut due = Due::Nothing;
        loop {
            match self.follow(component, report) {
                Ok(Followed::Everything) => break,
                Ok(Followed::OneStep) => {}
                Ok(Followed::Fails) => {
                    // The state of the component changes in this same step, so the flow follows that too.
                    due = Due::FailForItsError;
                    report.lifecycle = Lifecycle::Stopping { abort: true };
                }
                // The graph must hear of the error now. The flow stops with its next report.
                Err(error) if due != Due::Nothing && error.waits_for_the_store() => {
                    return Ok(due);
                }
                Err(error) => return Err(error),
            }
        }
        if due == Due::Nothing && self.has_stopped(component)? {
            // The return of `stop` is an action of the models too.
            self.flow.require_no_action(Action::Command)?;
            return Ok(Due::StopMayReturn);
        }
        Ok(due)
    }

    /// One step of [`changed`](Self::changed), which takes all of them: the
    /// models' `follow`. The flow follows the state and the object of the
    /// component in one step, and its error in a step after that.
    pub fn follow(
        &mut self,
        component: ComponentId,
        report: Report,
    ) -> Result<Followed, FlowError> {
        let joint = *self.joint(component)?;
        joint
            .check(report)
            .map_err(|fault| FlowError::ImpossibleReport { component, fault })?;
        self.require_not_leaving(component, report.lifecycle)?;
        if self.flow.is_in_an_action() {
            return self.follow_later(component, &joint, report);
        }
        let command = joint.flow_event(report.lifecycle, self.switch(component)?);
        let object = self.object_event(component, &joint, report)?;
        if command.is_some() || object.is_some() {
            if let Err(error) = self.flow.follow(component, command, object) {
                if error.waits_for_the_store() {
                    self.behind.insert(component);
                    self.note_leaving(component, report.lifecycle);
                }
                return Err(error);
            }
        }
        // LG2: a new object that goes on from nothing is as one that begins.
        let from_nothing = L::LOGGED
            && joint.object.is_none()
            && report.object.is_some()
            && self.holds_nothing(component);
        let number = report.object.map(|object| object.number);
        let exchanged = joint.object.is_some() && joint.object != number;
        let begins = matches!(object, Some(ObjectEvent::New | ObjectEvent::BeginsAgain));
        self.set(
            component,
            Joint {
                lifecycle: report.lifecycle,
                object: number,
                fresh: begins || from_nothing || (joint.fresh && command != Some(Command::Start)),
                failed_for_its_error: joint.failed_for_its_error && !exchanged,
                removed: joint.removed && report.lifecycle != Lifecycle::NotInGraph,
                paused: joint.pauses(report),
                ..joint
            },
        );
        self.follow_who_leaves(component);
        if L::LOGGED && object.is_some() {
            let epoch = self.flow.state(component)?.epoch;
            if let Some(born) = self.born.get_mut(component.0) {
                *born = if begins { epoch } else { 0 };
            }
        }
        let moved = command.is_some() || object.is_some() || joint.object != number;
        let followed = if moved {
            Followed::OneStep
        } else {
            self.follow_error(component)?
        };
        self.note_behind(component);
        Ok(followed)
    }

    /// P5: the graph has begun to remove the component, in whatever state it is. From the moment
    /// when it is off it holds no reader back (S1), and neither does a reader of it that has
    /// stopped because of that (G5). That ends when it has a new object. The graph calls this
    /// before it reports that a component stops for the removal.
    ///
    /// Nothing goes onto the line of a logged graph for it, and a crash forgets it. In the middle
    /// of an action it is refused ([`FlowError::waits_for_the_store`]).
    pub fn leaves(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.is_removed(component, true)
    }

    /// The component stays in the graph after all, so [`leaves`](Self::leaves) is taken back.
    pub fn stays(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.is_removed(component, false)
    }

    fn is_removed(&mut self, component: ComponentId, removed: bool) -> Result<(), FlowError> {
        let joint = *self.joint(component)?;
        self.flow.require_no_action(Action::Command)?;
        self.set(component, Joint { removed, ..joint });
        self.follow_who_leaves(component);
        Ok(())
    }

    /// The component leaves the graph, until it has a new object. The model's `hasLeft`.
    fn has_left(&self, component: ComponentId) -> bool {
        let leaves = self.flow.state(component).is_ok_and(|state| state.leaves);
        let joint = self.joint(component);
        joint.is_ok_and(|joint| joint.removed || (leaves && joint.object.is_none()))
    }

    /// The component leaves, or a sender of it does. When that one has a new object it begins
    /// again, and this one has lost its place on it until it has restarted completely (B7). A
    /// reader that has not begun itself still holds its readers, and so does a component that is
    /// paused. The model's `leavesForGood`.
    fn leaves_for_good(&self, component: ComponentId) -> bool {
        let (Ok(joint), Ok(state)) = (self.joint(component), self.flow.state(component)) else {
            return false;
        };
        let (graph, c) = (self.flow.graph(), component.0);
        let mut senders = graph.senders(c).map(ComponentId);
        !joint.paused
            && (self.has_left(component)
                || (state.phase == Phase::Ready && senders.any(|sender| self.has_left(sender)))
                || (state.leaves && self.flow.world().has_lost(graph, c)))
    }

    /// Something about the component has changed that says who leaves for good: the component, its
    /// readers, and their readers in turn when such a one has no object.
    fn follow_who_leaves(&mut self, component: ComponentId) {
        let mut look_at = vec![component];
        while let Some(component) = look_at.pop() {
            let graph = self.flow.graph();
            let ports = graph.outputs(component.0).iter();
            let links = ports.flat_map(|port| graph.readers(*port)).copied();
            let readers = links.filter_map(|k| Some(graph.link(k)?.id.reader));
            let mut changes: Vec<(ComponentId, bool)> = std::iter::once(component)
                .chain(readers)
                .map(|c| (c, self.leaves_for_good(c)))
                .collect();
            changes.retain(|(c, leaves)| {
                let state = self.flow.state(*c);
                state.is_ok_and(|state| state.leaves != *leaves)
            });
            if !changes.is_empty() {
                self.flow.set_who_leaves(&changes);
                look_at.extend(changes.into_iter().map(|(c, _)| c));
            }
        }
    }

    /// L2: the flow is in the middle of an action, so nothing is followed now.
    /// A report that asks for nothing new needs no answer of the store.
    fn follow_later(
        &mut self,
        component: ComponentId,
        joint: &Joint,
        report: Report,
    ) -> Result<Followed, FlowError> {
        self.note_behind(component);
        let object = report.object.map(|object| object.number);
        if (joint.lifecycle, joint.object) != (report.lifecycle, object) {
            self.behind.insert(component);
            self.note_leaving(component, report.lifecycle);
        }
        if self.behind.contains(&component) {
            self.flow.require_no_action(Action::Command)?;
        }
        Ok(Followed::Everything)
    }

    /// LG3: the graph said that the component left, and the flow could not
    /// release it yet. It must not come back before that.
    fn note_leaving(&mut self, component: ComponentId, lifecycle: Lifecycle) {
        if !L::LOGGED || lifecycle != Lifecycle::NotInGraph {
            return;
        }
        if let Some(joint) = self.joints.get_mut(component.0) {
            joint.lifecycle = lifecycle;
        }
    }

    /// LG3: a component that left the graph comes back only when nothing is kept for it any more.
    fn require_not_leaving(
        &self,
        component: ComponentId,
        lifecycle: Lifecycle,
    ) -> Result<(), FlowError> {
        let left = self.joint(component)?.lifecycle == Lifecycle::NotInGraph;
        if left && lifecycle != Lifecycle::NotInGraph && self.is_kept(component) {
            return Err(FlowError::ImpossibleReport {
                component,
                fault: ReportFault::AddedAgainTooEarly,
            });
        }
        Ok(())
    }

    /// What becomes of the data at a change of the object. In a memory graph:
    /// G5, G6, UF2. In a logged graph the data outlives the object: a new one
    /// goes on (LG2), or begins again where the graph has not the beginning of
    /// the component (LG3, LG4), and only a removal erases (LG3).
    fn object_event(
        &self,
        component: ComponentId,
        joint: &Joint,
        report: Report,
    ) -> Result<Option<ObjectEvent>, FlowError> {
        if !L::LOGGED {
            return Ok(joint.object_event(report.object));
        }
        Ok(match (joint.object, report.object) {
            (Some(old), Some(new)) if old != new.number => {
                return Err(FlowError::ImpossibleReport {
                    component,
                    fault: ReportFault::ExchangedInALoggedGraph,
                });
            }
            (None, Some(_)) => (!self.keeps(component)).then_some(ObjectEvent::New),
            (None, None) if report.lifecycle == Lifecycle::NotInGraph => {
                self.is_kept(component).then_some(ObjectEvent::Gone)
            }
            _ => None,
        })
    }

    /// The component has a position, has lost one, or is in error. The model's `holdsAPlace`.
    fn holds_a_place(&self, component: ComponentId) -> bool {
        let world = self.flow.world();
        world.holds_a_place(self.flow.graph(), component.0)
    }

    /// G9, LG6: a component that is Running and in error is failed. When the
    /// graph has failed it before, a start request has made it Running again,
    /// and the error ends. The model's `errorEvent`.
    fn follow_error(&mut self, component: ComponentId) -> Result<Followed, FlowError> {
        let joint = *self.joint(component)?;
        if joint.lifecycle != Lifecycle::Running || !self.is_in_error(component)? {
            return Ok(Followed::Everything);
        }
        let ends = joint.failed_for_its_error;
        if ends {
            if let Err(error) = self.flow.start_again(component) {
                if error.waits_for_the_store() {
                    self.behind.insert(component);
                }
                return Err(error);
            }
        }
        self.set(
            component,
            Joint {
                lifecycle: if ends {
                    joint.lifecycle
                } else {
                    Lifecycle::Stopping { abort: true }
                },
                failed_for_its_error: !ends,
                ..joint
            },
        );
        Ok(if ends {
            Followed::OneStep
        } else {
            Followed::Fails
        })
    }

    /// Notes whether the flow has to do more for the component, with what the graph said last of it.
    fn note_behind(&mut self, component: ComponentId) {
        let due = || -> Result<bool, FlowError> {
            let joint = self.joint(component)?;
            let command = joint.flow_event(joint.lifecycle, self.switch(component)?);
            let erased = L::LOGGED
                && joint.lifecycle == Lifecycle::NotInGraph
                && joint.object.is_none()
                && self.is_kept(component);
            let runs = joint.lifecycle == Lifecycle::Running;
            Ok(command.is_some() || erased || (runs && self.is_in_error(component)?))
        };
        if due().unwrap_or_default() {
            self.behind.insert(component);
        } else {
            self.behind.remove(&component);
        }
    }

    /// The store gets a write of this component in which nothing of the flow has changed, because
    /// the caller has something of its own for it. It waits for the store as any other write does.
    ///
    /// # Errors
    ///
    /// Refuses it while the store is as far behind as it may be.
    pub fn writes_no_change(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.joint(component)?;
        self.flow.follow(component, None, None)
    }

    /// G3, F2: the user sets the switch of a component that is in the graph,
    /// in any state. It has its effect now only when the component is Running.
    /// A stop is accepted in a drain too, although the switch of the user is off then: it
    /// ends a drain that the user asked for, and a drain for a stop of the component goes
    /// on (G4).
    pub fn command(&mut self, component: ComponentId, command: Command) -> Result<(), FlowError> {
        let joint = *self.joint(component)?;
        self.require_followed()?;
        if joint.lifecycle == Lifecycle::NotInGraph {
            return Err(FlowError::NotInTheGraph(component));
        }
        let on = command == Command::Start;
        // LG5: also a command that has no effect on the flow now is an action.
        self.flow.require_no_action(Action::Command)?;
        if joint.on == on && !(command == Command::Stop && self.drains(component)?) {
            return Err(FlowError::Refused {
                action: Action::Command,
                reason: Reason::SwitchIsThere,
            });
        }
        let runs = joint.lifecycle == Lifecycle::Running;
        if runs {
            self.flow.command(component, command)?;
        }
        let fresh = joint.fresh && !(on && runs);
        self.set(component, Joint { on, fresh, ..joint });
        Ok(())
    }

    // ---- The questions

    /// What joins the state of a component with its flow. [`Joint::on`] is the
    /// switch as the user set it (G3).
    pub fn joint(&self, component: ComponentId) -> Result<&Joint, FlowError> {
        self.flow.state(component)?;
        self.joints
            .get(component.0)
            .ok_or(FlowError::UnknownComponent(component))
    }

    /// G1, G3: the effect of the switch: whether data flows through the component now.
    pub fn switch(&self, component: ComponentId) -> Result<Switch, FlowError> {
        Ok(self.flow.state(component)?.switch)
    }

    /// F2: the component processes what waited when its drain was asked for.
    pub fn drains(&self, component: ComponentId) -> Result<bool, FlowError> {
        Ok(self.switch(component)? == Switch::Draining)
    }

    /// S3: a push took the place of the component, and the error has not
    /// ended. G9: the graph fails it, at once or when it is Running again.
    pub fn is_in_error(&self, component: ComponentId) -> Result<bool, FlowError> {
        self.flow.state(component)?;
        Ok(self.flow.world().in_error(self.flow.graph(), component.0))
    }

    /// G7, G10: the senders without an object that the component waits for
    /// before it takes its place. None for a component that has its place
    /// already, or that loads from its inputs. The answer does not look at the
    /// state or the switch of the component, which can hold it back too.
    /// The model's `withoutAnObject`, where `waitsForAnObject` holds.
    pub fn senders_without_an_object(
        &self,
        component: ComponentId,
    ) -> Result<BTreeSet<ComponentId>, FlowError> {
        let state = self.flow.state(component)?;
        let graph = self.flow.graph();
        let from_inputs = graph.start(component.0) == Some(Start::FromInputs);
        if from_inputs || state.phase == Phase::Ready {
            return Ok(BTreeSet::new());
        }
        let senders = graph.senders(component.0).map(ComponentId);
        Ok(senders.filter(|sender| !self.has_object(*sender)).collect())
    }

    /// G4: the component is Stopping and its drain is over, or the stop ended
    /// the processing at once: `stop` may return. Any step of the data can end a drain.
    /// While the flow [is in an action](Flow::is_in_an_action), no `stop` returns.
    pub fn stop_may_return(&self, component: ComponentId) -> Result<bool, FlowError> {
        Ok(self.has_stopped(component)? && !self.flow.is_in_an_action())
    }

    fn has_stopped(&self, component: ComponentId) -> Result<bool, FlowError> {
        let stopping = matches!(self.joint(component)?.lifecycle, Lifecycle::Stopping { .. });
        Ok(stopping && self.switch(component)? == Switch::Off)
    }

    /// C5: how many ticks the join of a component still waits for a sender that
    /// lags: until one of the records that it can take has been there for its window, in
    /// which the join worked. None: it has nothing to take, takes it now, or takes nothing
    /// now. [`tick`](Self::tick) makes it one less.
    pub fn window_left(&self, component: ComponentId) -> Result<Option<u64>, FlowError> {
        self.flow.state(component)?;
        let world = self.flow.world();
        Ok(world.waits_window(self.flow.graph(), component.0))
    }

    /// The components that the flow has not followed yet: each is Running, and
    /// a push took its place (G9). In a logged graph also each one whose flow
    /// waits for the store (LG1), or was left behind by a crash (LG4). The graph
    /// calls [`changed`](Self::changed) for each, with the state that it has.
    pub fn behind(&self) -> impl Iterator<Item = ComponentId> + '_ {
        self.behind.iter().copied()
    }

    // ---- The steps of the data

    /// [`Flow::create`].
    pub fn create(
        &mut self,
        source: ComponentId,
        source_time: u64,
        outputs: Vec<Output<P>>,
    ) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.create(source, source_time, outputs)?;
        self.note_errors(source);
        Ok(())
    }

    /// [`Flow::take`].
    pub fn take(&mut self, connection: Connection) -> Result<Ticket, FlowError> {
        self.require_followed()?;
        self.flow.take(connection)
    }

    /// [`Flow::process`]. A stale ticket is refused as such also while the flow
    /// has not followed a component.
    pub fn process(&mut self, ticket: Ticket, outputs: Vec<Output<P>>) -> Result<(), FlowError> {
        self.flow.require_fresh(ticket)?;
        self.require_followed()?;
        self.flow.process(ticket, outputs)?;
        self.note_errors(ticket.connection().reader);
        Ok(())
    }

    /// [`Flow::hold`].
    pub fn hold(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.hold(component)
    }

    /// [`Flow::begin`]. G10: it is refused with [`Reason::SenderHasNoObject`]
    /// while a sender of the component has no object.
    pub fn begin(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.require_followed()?;
        self.require_objects(component, Action::Begin)?;
        self.flow.begin(component)?;
        self.follow_who_leaves(component);
        Ok(())
    }

    /// [`Flow::open_streams`].
    pub fn open_streams(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.open_streams(component)
    }

    /// [`Flow::finish_load`]. G10: for a component that loads from a provider
    /// it is refused as [`begin`](Self::begin) is. The load stays as it is.
    pub fn finish_load(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.require_followed()?;
        self.require_objects(component, Action::FinishLoad)?;
        self.flow.finish_load(component)?;
        self.follow_who_leaves(component);
        Ok(())
    }

    /// [`Flow::restart`].
    pub fn restart(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.restart(component)?;
        self.follow_who_leaves(component);
        Ok(())
    }

    /// [`Flow::finish_drain`].
    pub fn finish_drain(&mut self, component: ComponentId) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.finish_drain(component)
    }

    /// [`Flow::resize`], S8, where a push by the component can happen: data
    /// flows through it now. As at a push, a reader can lose its place.
    pub fn resize(&mut self, port: PortId, size: NonZeroUsize) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.require_normal(port.component, Action::Resize)?;
        self.flow.resize(port, size)?;
        self.note_errors(port.component);
        Ok(())
    }

    /// [`Flow::tick`].
    pub fn tick(&mut self) -> Result<(), FlowError> {
        self.require_followed()?;
        self.flow.tick()
    }

    /// [`Flow::tick_by`].
    pub fn tick_by(&mut self, n: u64) -> Result<u64, FlowError> {
        self.require_followed()?;
        self.flow.tick_by(n)
    }

    // ---- What the methods share

    fn set(&mut self, component: ComponentId, joint: Joint) {
        if let Some(place) = self.joints.get_mut(component.0) {
            *place = joint;
        }
    }

    fn has_object(&self, component: ComponentId) -> bool {
        self.joints
            .get(component.0)
            .is_some_and(|joint| joint.object.is_some())
    }

    /// The flow follows the states at once: no other step is taken before it.
    fn require_followed(&self) -> Result<(), FlowError> {
        match self.behind.first() {
            Some(component) => Err(FlowError::NotFollowed(*component)),
            None => Ok(()),
        }
    }

    /// G10: a component takes its place only when each of its senders has an object.
    fn require_objects(&self, component: ComponentId, action: Action) -> Result<(), FlowError> {
        if self.senders_without_an_object(component)?.is_empty() {
            return Ok(());
        }
        Err(FlowError::Refused {
            action,
            reason: Reason::SenderHasNoObject,
        })
    }

    /// Only a push and a reduce make a component lose its place here, so only
    /// the readers of the component that did it can be in error now.
    fn note_errors(&mut self, sender: ComponentId) {
        let graph = self.flow.graph();
        for port in graph.outputs(sender.0) {
            for k in graph.readers(*port) {
                let in_error = self
                    .flow
                    .world()
                    .readings
                    .get(*k)
                    .is_some_and(|r| r.in_error);
                let Some(reader) = graph
                    .link(*k)
                    .map(|link| link.id.reader)
                    .filter(|_| in_error)
                else {
                    continue;
                };
                let runs = |joint: &Joint| joint.lifecycle == Lifecycle::Running;
                if self.joints.get(reader.0).is_some_and(runs) {
                    self.behind.insert(reader);
                }
            }
        }
    }
}

fn first_joints(graph: &Graph) -> Result<Vec<Joint>, GraphError> {
    for (id, definition) in graph.components() {
        keeps_its_buffers(id, definition)?;
    }
    Ok((0..graph.len())
        .map(|c| Joint::first(graph.definition(c).is_some_and(|d| d.switched_on)))
        .collect())
}

/// Why the flow of a logged graph cannot be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoggedGraphError {
    /// The graph is not one that the models have.
    Graph(GraphError),
    /// The store has not a whole graph, or a component is named that is not in the graph.
    Flow(FlowError),
}

impl std::fmt::Display for LoggedGraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Graph(error) => error.fmt(f),
            Self::Flow(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for LoggedGraphError {}

impl From<GraphError> for LoggedGraphError {
    fn from(error: GraphError) -> Self {
        Self::Graph(error)
    }
}

impl From<FlowError> for LoggedGraphError {
    fn from(error: FlowError) -> Self {
        Self::Flow(error)
    }
}

/// S9, and the bounds of `graph_flow.qnt`: no push makes a buffer larger by itself.
fn keeps_its_buffers(id: ComponentId, definition: &ComponentDefinition) -> Result<(), GraphError> {
    if definition.grows_before_push {
        return Err(GraphError::GrowsBeforePush(id));
    }
    Ok(())
}
