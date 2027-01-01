// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A place holder: a component of a logged graph that is in the definition and has no plan now,
//! because its plugin is not installed, for example. Its data stays (LG2), and only a removal
//! erases it (LG3).
//!
//! For the flow, for the store and for every other component it is a component of the plan that
//! is at rest and has no object. So all that the rest of the runner does for such a component,
//! it does for a place holder. The one difference: the runner knows only what the log has of its
//! ports, so it can get no object until a call gives the plan. When the plan comes, the result
//! is the same as if the graph had begun with it.

use std::{collections::BTreeSet, num::NonZeroUsize, sync::Arc};

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadOutPort, ReadPorts},
    ChangeStream, Ports,
};
use drasi_graph_flow::{Command, ComponentId as Place, Connection, GraphError, Lifecycle};

use super::{
    load::{Asked, Given},
    sender_back::Again,
    Rest, World,
};
use crate::{
    stored_form::StoredGraph,
    transforms::Form,
    watch::{Hears, PortNames},
    ComponentPlan, Input, RunnerError, Start, WithoutAPlan,
};

/// What the plan of a place holder does.
enum Comes {
    /// It has the ports that the log has: the component goes on from its data.
    GoesOn(Form),
    /// G6: it has others, or another role.
    BeginsAgain(Connected),
}

/// What is connected to a place holder that begins again.
struct Connected {
    /// All inputs of the component and of its readers.
    inputs: Vec<(Connection, Input)>,
    /// The readers that hold something. They begin again too.
    readers: Vec<Place>,
}

/// The plan of a place holder that begins again with it. The flow keeps nothing for the
/// component any more, nor for its readers.
pub(super) struct BeginsWith {
    pub(super) at: Place,
    pub(super) plan: ComponentPlan,
    inputs: Vec<(Connection, Input)>,
    /// The readers that had something, each with what it begins again with (B7).
    readers: Vec<(Place, Again)>,
    hears: Option<Arc<Hears>>,
}

impl World {
    // ---- The beginning

    /// LG2: the components that the log has are in the graph, with the ports that the log has
    /// of them. One that it lacks has nothing to keep, and comes later as a new one.
    pub(super) fn adds_place_holders(
        &mut self,
        without: Vec<WithoutAPlan>,
        inputs: &[Input],
        stored: &StoredGraph,
    ) -> Result<(), RunnerError> {
        for it in without {
            if self.places.contains_key(&it.id) {
                return Err(RunnerError::IsThere(it.id));
            }
            let Some(rows) = stored.of_a_component(&it.id, false) else {
                continue;
            };
            let mut ports = Ports::default();
            for port in rows.buffers.keys() {
                ports.output(port);
            }
            let its = inputs.iter().filter(|input| input.reader == it.id);
            for input in its.filter(|input| stored.has_input(input)) {
                ports.input(&input.in_port);
            }
            let of_notices = stored.of_a_component(&it.id, true);
            for port in of_notices.into_iter().flat_map(|rows| rows.buffers.keys()) {
                ports.notice(port);
            }
            let sizes = rows.buffers.iter();
            let sizes = sizes
                .filter_map(|(port, buffer)| Some((port.clone(), NonZeroUsize::new(buffer.size)?)));
            let id = it.id.clone();
            let plan = ComponentPlan {
                // Its provider may come later, or be a place holder that comes after it.
                start: match &it.start {
                    Start::FromProvider(_) => Start::FromMissingProvider,
                    start => start.clone(),
                },
                switched_on: it.switched_on,
                reorder_window: it.reorder_window,
                buffers: sizes.collect(),
                ..ComponentPlan::new(it.id, it.name, it.role, ports)
            };
            self.adds(plan, None)?;
            let at = self.place(&id)?;
            let node = self.node_mut(at)?;
            (node.plan, node.start) = (None, it.start);
            node.has_no_plan = true;
        }
        Ok(())
    }

    /// The caller connects these when the plans have come.
    pub(crate) fn inputs_not_connected(&self) -> Vec<Input> {
        self.not_connected.clone()
    }

    pub(super) fn require_a_plan(&self, at: Place) -> Result<(), RunnerError> {
        let node = self.node(at)?;
        match node.has_no_plan {
            true => Err(RunnerError::HasNoPlan(node.name.to_string())),
            false => Ok(()),
        }
    }

    /// The other ports of a place holder are not known.
    pub(super) fn require_known_ports(&self, input: &Input) -> Result<(), RunnerError> {
        self.require_a_plan(self.place(&input.reader)?)?;
        let sender = self.place(&input.sender)?;
        match self.port(sender, &input.out_port) {
            Ok(_) => Ok(()),
            Err(_) => self.require_a_plan(sender),
        }
    }

    // ---- The plan comes

    /// The ports of a place holder that gets this plan, for the watcher. When it goes on, the
    /// flow has its OUT ports in the order of the log. None: the plan is refused.
    pub(crate) fn ports_to_get(&self, plan: &ComponentPlan) -> Option<PortNames> {
        let at = self.place(&plan.id).ok()?;
        let node = self.node(at).ok()?;
        if !self.has_room() || !node.has_no_plan {
            return None;
        }
        let now = self.ports_now(at)?;
        let new = PortNames::of(plan, now.ins);
        Some(match self.goes_on_as(at, plan).ok()? {
            true => PortNames {
                ins: new.ins,
                component: now.component,
                outs: now.outs,
                notices: now.notices,
            },
            false => new,
        })
    }

    /// `hears` is the answer of the watcher about the ports of the plan.
    pub(crate) fn gets_its_plan(
        &mut self,
        plan: ComponentPlan,
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        match self.may_get(&plan) {
            Ok((at, Comes::GoesOn(form))) => self.goes_on_with(at, (plan, form), hears),
            Ok((at, Comes::BeginsAgain(its))) => self.gives_all_up(at, plan, its, hears),
            Err(error) => {
                // A plan can have code of the host.
                self.thrown_away.push(Box::new(plan));
                Err(error)
            }
        }
    }

    /// All that can be refused.
    fn may_get(&mut self, plan: &ComponentPlan) -> Result<(Place, Comes), RunnerError> {
        self.takes_a_call()?;
        let at = self.place(&plan.id)?;
        let node = self.node(at)?;
        if !node.has_no_plan {
            return Err(RunnerError::HasAPlan(node.name.to_string()));
        }
        let form = self.require_what_it_names(plan)?;
        if plan.start == Start::FromProvider(plan.id.clone()) {
            return Err(RunnerError::UnknownComponent(plan.id.clone()));
        }
        self.require_the_same_definition(at, plan)?;
        let its = self.in_ports.iter();
        let mut its = its.filter(|(k, _)| k.reader == at && !self.is_for_notices(**k));
        let declared = |port: &str| {
            let mut ports = plan.ports.in_ports().iter();
            plan.ports.has_inputs_of_definition() || ports.any(|has| has.name() == port)
        };
        if let Some((_, port)) = its.find(|(_, port)| !declared(port)) {
            return Err(no_such_port(plan, port));
        }
        Ok(match self.goes_on_as(at, plan)? {
            true => (at, Comes::GoesOn(form)),
            false => (at, Comes::BeginsAgain(self.may_begin_again(at, plan)?)),
        })
    }

    /// The component can go on from its data: it has the ports that the log has.
    fn goes_on_as(&self, at: Place, plan: &ComponentPlan) -> Result<bool, RunnerError> {
        let node = self.node(at)?;
        Ok(node.role == plan.role && has_the_same_ports(&node.ports, &plan.ports))
    }

    /// The flow has the way to start and the window of a component in its definition, and
    /// nothing changes that of one that keeps its data.
    fn require_the_same_definition(
        &self,
        at: Place,
        plan: &ComponentPlan,
    ) -> Result<(), RunnerError> {
        let (new, mut all) = (plan.definition(), self.flow.graph().components());
        let has = all.find(|(place, _)| *place == at);
        let (_, has) = has.ok_or_else(|| RunnerError::UnknownComponent(plan.id.clone()))?;
        let differs = match (new.start == has.start, new.window == has.window) {
            (true, true) => return Ok(()),
            (false, true) => "way to start",
            (true, false) => "window of the join",
            (false, false) => "way to start and another window of the join",
        };
        Err(RunnerError::OtherDefinition {
            component: self.name(at)?,
            differs,
        })
    }

    /// What is connected to the component, when each reader can give up what it holds and reads a
    /// port that the plan has. All of them are asked about here, before the first one gives
    /// something up: after that the flow can be in the middle of an action, and it says nothing
    /// about the next one.
    fn may_begin_again(&self, at: Place, plan: &ComponentPlan) -> Result<Connected, RunnerError> {
        let its = self.in_ports.keys().copied();
        let its = its.filter(|k| k.reader == at || k.from.component == at);
        let its = its.filter(|k| !self.is_for_notices(*k));
        let (mut inputs, mut readers) = (Vec::new(), Vec::new());
        for connection in its {
            let input = self.input(connection)?;
            if connection.from.component == at {
                let mut outs = plan.ports.out_ports().iter();
                if !outs.any(|port| port.name() == input.out_port) {
                    return Err(no_such_port(plan, &input.out_port));
                }
                let reader = connection.reader;
                if !readers.contains(&reader) && self.holds_something(connection)? {
                    let stops = matches!(self.lifecycle(reader)?, Lifecycle::Stopping { .. });
                    if stops || self.node(reader)?.work.is_some() {
                        return Err(RunnerError::ReaderHasRun(input));
                    }
                    readers.push(reader);
                }
            }
            inputs.push((connection, input));
        }
        Ok(Connected { inputs, readers })
    }

    /// The reader of the connection has run: it cannot lose the connection as it is.
    fn holds_something(&self, connection: Connection) -> Result<bool, RunnerError> {
        match self.flow.clone().remove_connection(connection) {
            Ok(()) => Ok(false),
            Err(GraphError::ReaderHasAnObject(_) | GraphError::ReaderKeepsItsData(_)) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    /// It is a component of the plan from now on, with the data that it has.
    fn goes_on_with(
        &mut self,
        at: Place,
        (plan, form): (ComponentPlan, Form),
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        // The flow has the ports in the order of the log.
        let form = form.in_the_order_of(&self.node(at)?.ports);
        let sizes = plan.definition_in(form.out_ports()).ports;
        let sizes = self.sizes_to_change(at, &sizes);
        let index = self.index_for(&plan.id, &form, None);
        let (name, switched_on) = (plan.name.as_str().into(), plan.switched_on);
        let node = self.node_mut(at)?;
        (node.ports, node.start) = (Arc::new(form), plan.start.clone());
        (node.index, node.sizes) = (index, sizes);
        (node.plan, node.has_no_plan) = (Some(Box::new(plan)), false);
        self.is_heard_by(at, hears);
        self.renamed(at, name)?;
        self.answers_for_ports_without_a_state(at)?;
        // LG5: the switch is as the plan says. One that has left the graph has none.
        let is_there = self.lifecycle(at)? != Lifecycle::NotInGraph;
        match switched_on {
            on if !is_there || self.flow.joint(at)?.on == on => self.settle(),
            true => self.switches(at, Command::Start),
            false => self.switches(at, Command::Stop),
        }
    }

    /// B2: a reader that began to load meanwhile asked for the present state of each port. A
    /// port that gives none adds nothing, and nobody would answer.
    fn answers_for_ports_without_a_state(&mut self, at: Place) -> Result<(), RunnerError> {
        let node = self.node_mut(at)?;
        let ports = node.ports.clone();
        let gives_none = |asked: &Asked| match asked {
            Asked::State { port, .. } => {
                let mut ports = ports.out_ports().iter();
                ports.any(|it| it.name() == port && !it.gives_state())
            }
            Asked::Data(_) => false,
        };
        let asks = std::mem::take(&mut node.asks).into_iter();
        let (none, asks): (Vec<_>, Vec<_>) = asks.partition(|ask| gives_none(&ask.what));
        node.asks = asks;
        for ask in none {
            // A reader that has given up its load does not hear it.
            let _ = ask.answer.send(Ok(Given {
                log_position: None,
                changes: Some(ChangeStream::empty()),
            }));
            self.thrown_away.push(Box::new(ask.what));
        }
        Ok(())
    }

    /// G6, LG3: the log gets the erasure of the component and of each reader that had
    /// something. Nothing after this is refused.
    fn gives_all_up(
        &mut self,
        at: Place,
        plan: ComponentPlan,
        Connected { inputs, readers }: Connected,
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        let gives_up = readers.into_iter().map(|reader| {
            self.must_empty(reader)?;
            Ok((reader, self.gives_up(reader)?))
        });
        let readers = gives_up.collect::<Result<Vec<_>, RunnerError>>()?;
        self.is_erased_whole(at)?;
        let begins = BeginsWith {
            at,
            plan,
            inputs,
            readers,
            hears,
        };
        self.follows(Rest::BeginsWith(Box::new(begins)))
    }

    /// The component comes back with its plan, and each reader that had something begins again.
    pub(super) fn begins_with_its_plan(
        &mut self,
        begins: Box<BeginsWith>,
    ) -> Result<(), RunnerError> {
        if !self.is_free() {
            self.leaves_for_later(Rest::BeginsWith(begins));
            return Ok(());
        }
        let BeginsWith {
            at,
            plan,
            inputs,
            readers,
            hears,
        } = *begins;
        // As in `replans`.
        self.thrown_away.push(Box::new(hears.clone()));
        for (old, input) in &inputs {
            if old.from.component == at {
                self.disconnects(input)?;
                self.node_mut(old.reader)?.has_up_to.remove(old);
            }
        }
        // What the log had of it is gone.
        let (id, has_begun) = (plan.id.clone(), self.node(at)?.has_begun);
        self.removes(at)?;
        self.adds(plan, hears)?;
        if has_begun {
            self.tells_began_again(self.place(&id)?);
        }
        let mut now = Vec::new();
        for (old, input) in &inputs {
            self.connects(input)?;
            now.push((*old, self.connection(input)?));
        }
        for (reader, again) in readers {
            let of_now = |k: Connection| {
                let moved = now.iter().find(|(old, _)| *old == k);
                Some(moved.map_or(k, |(_, new)| *new))
            };
            self.begins_again(reader, again.with_inputs(of_now))?;
        }
        self.settle()
    }

    // ---- The removal

    /// LG3: a removal erases through the line what the log has of the component, and then the flow
    /// forgets it. So goes a place holder, and a component that has no data and whose sender of
    /// notices has some ([`Self::log_has_something_of`]).
    pub(super) fn erases_and_removes(&mut self, at: Place) -> Result<(), RunnerError> {
        if let Some(read) = self.in_ports.keys().find(|k| k.from.component == at) {
            return Err(RunnerError::HasAReader {
                component: self.name(at)?,
                reader: self.name(read.reader)?,
            });
        }
        self.is_erased_whole(at)?;
        self.follows(Rest::Removes(at))
    }

    pub(super) fn removes_what_is_erased(&mut self, at: Place) -> Result<(), RunnerError> {
        if !self.is_free() {
            self.leaves_for_later(Rest::Removes(at));
            return Ok(());
        }
        self.removes(at)?;
        self.settle()
    }

    fn is_erased_whole(&mut self, at: Place) -> Result<(), RunnerError> {
        self.must_empty(at)?;
        self.moves(at, Lifecycle::NotInGraph, false)
    }
}

fn no_such_port(plan: &ComponentPlan, port: &str) -> RunnerError {
    RunnerError::NoSuchPort {
        component: plan.name.clone(),
        port: port.to_owned(),
    }
}

/// The same OUT ports and the same ports for notices, by their names.
fn has_the_same_ports(old: &Ports, new: &Ports) -> bool {
    fn of(ports: &Ports) -> (BTreeSet<&str>, BTreeSet<&str>) {
        let outs = ports.out_ports().iter().map(ReadOutPort::name);
        let notices = ports.notice_ports().iter().map(String::as_str);
        (outs.collect(), notices.collect())
    }
    of(old) == of(new)
}
