// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! G6, UF2: a component gets another object together with another plan and other inputs, in
//! one step.
//!
//! The new object is built beside the one that works, so the plan is there before it is
//! used ([`Staged`]). Until the exchange nothing of the graph knows of it (UF1).
//!
//! The exchange is one call under one lock. In the flow the component is without an object
//! for a moment, because only then can its definition change
//! ([`change_component`](drasi_graph_flow::GraphFlow::change_component)). Nothing is looked
//! at in that moment, so no reader sees its sender without an object (G10). Everything that
//! can be refused comes first, on a copy of the flow.
//!
//! P7: a reader of an OUT port that goes does not hold its sender back. When it is at rest,
//! it gives up what it holds as when its sender comes back as another one
//! ([`sender_back`](super::sender_back)), loses the connection, and keeps its object. A
//! reader that is not at rest cannot do that, so the controller stops it first.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc, Weak,
    },
};

use drasi_contracts::{
    contract::{
        graph_side::{ReadInPort, ReadOutPort, ReadPorts},
        IndexHandle, Need, Ports, Result as Answer,
    },
    Role,
};
use drasi_graph_flow::{
    Change, ComponentId as Place, Connection, FlowError, GraphError, Lifecycle, Object, Report,
};

use super::{commit, load, named, Asked, EndsAt, Owner, World};
use crate::{
    index::Indexes,
    state::Store,
    transforms::Form,
    watch::{Hears, PortNames},
    ComponentPlan, IndexStore, Input, ObjectNumber, Observed, RunnerError, Start,
};

/// A plan and inputs that were checked for a component, which has others until the exchange.
pub(crate) struct Staged {
    /// The component of the graph that it was checked for.
    number: u64,
    /// How many names the component had got by then. One that comes later stays.
    renames: u64,
    plan: ComponentPlan,
    inputs: Vec<Input>,
    index: Option<commit::Index>,
    /// It was the plan of the component at least once, so its side is one of the component.
    was_taken: AtomicBool,
}

impl Staged {
    pub(crate) fn plan(&self) -> &ComponentPlan {
        &self.plan
    }

    pub(crate) fn inputs(&self) -> &[Input] {
        &self.inputs
    }

    /// Asked with the lock.
    pub(crate) fn was_taken(&self) -> bool {
        self.was_taken.load(SeqCst)
    }

    /// The index for an object of this plan.
    pub(crate) fn index(&self) -> Answer<IndexHandle> {
        let handle = self.index.as_ref().map(commit::Index::handle);
        commit::handle_of(handle, &self.plan.ports)
    }
}

/// What a component had before the exchange.
pub(crate) struct Before {
    pub(crate) object: ObjectNumber,
    pub(crate) plan: ComponentPlan,
    pub(crate) inputs: Vec<Input>,
}

/// An exchange that nothing refuses.
struct Allowed {
    form: Form,
    change: Change,
    inputs: Vec<(Connection, Arc<str>)>,
    /// The readers with an object that has run which lose a connection.
    releases: BTreeSet<Place>,
}

const WITHOUT_AN_OBJECT: Report = Report {
    lifecycle: Lifecycle::AtRest,
    object: None,
};

/// The connection when `at` has these ports. None: its port goes.
fn stays(k: Connection, at: Place, ports: &BTreeMap<usize, usize>) -> Option<Connection> {
    let mut k = k;
    if k.from.component == at {
        k.from.port = *ports.get(&k.from.port)?;
    }
    Some(k)
}

impl World {
    // ---- Prepare

    /// Checks another plan and other inputs for a component that has an object and may work.
    /// The graph is the same after it.
    pub(crate) fn prepares(
        &mut self,
        plan: ComponentPlan,
        inputs: Vec<Input>,
    ) -> Result<(Place, Owner, Staged), RunnerError> {
        match self.may_prepare(&plan, &inputs) {
            Ok((at, number)) => {
                let index = self.index_of_a_plan(at, &plan.ports, plan.index.clone())?;
                let staged = Staged {
                    number,
                    renames: self.node(at)?.renames,
                    plan,
                    inputs,
                    index,
                    was_taken: AtomicBool::new(false),
                };
                Ok((at, Owner::Component(number), staged))
            }
            Err(error) => {
                // Its stores are code of the host.
                self.thrown_away.push(Box::new(plan));
                Err(error)
            }
        }
    }

    fn may_prepare(
        &mut self,
        plan: &ComponentPlan,
        inputs: &[Input],
    ) -> Result<(Place, u64), RunnerError> {
        self.takes_a_call()?;
        let at = self.place(&plan.id)?;
        // A reader that has to rest first can still do so.
        self.allows(at, plan, inputs, false)?;
        Ok((at, self.node(at)?.number))
    }

    /// C6, C7: a change of an index that fails is noted where the session of its component
    /// ends. So one store has one [`Indexes`], as long as an object or a plan has it: an object
    /// that is put back writes where its sessions look.
    fn index_of_a_plan(
        &mut self,
        at: Place,
        ports: &Ports,
        store: Option<IndexStore>,
    ) -> Result<Option<commit::Index>, FlowError> {
        let has_archive = commit::asks_for(ports, Need::Archive);
        let asks = has_archive || commit::asks_for(ports, Need::IndexStore);
        let Some(store) = store.filter(|_| asks) else {
            return Ok(None);
        };
        let node = self.node_mut(at)?;
        let its = node.index.iter().map(|index| index.indexes().clone());
        let known = node.indexes.iter().filter_map(Weak::upgrade);
        let same = its.chain(known).find(|known| known.are_all_of(&store));
        let indexes = same.unwrap_or_else(|| Indexes::of_the_host(store));
        node.knows(&indexes);
        Ok(Some(commit::Index::new(indexes, has_archive)))
    }

    /// Everything that refuses the exchange, but not what is said of the object. `now`: the
    /// readers of a port that goes have to be at rest.
    fn allows(
        &self,
        at: Place,
        plan: &ComponentPlan,
        inputs: &[Input],
        now: bool,
    ) -> Result<Allowed, RunnerError> {
        self.require_a_plan(at)?;
        let node = self.node(at)?;
        if self.is_logged() {
            return Err(RunnerError::NotInALoggedGraph(node.name.to_string()));
        }
        // An object that is gone is none to exchange, also when its data waits for the next one.
        if node.object.is_none() || node.data_waits {
            return Err(RunnerError::NotBuilt(node.name.to_string()));
        }
        self.require_role(at, plan.role)?;
        let form = self.require_what_it_names(plan)?;
        if plan.start == Start::FromProvider(plan.id.clone()) {
            return Err(RunnerError::UnknownComponent(plan.id.clone()));
        }
        let connections = self.connections_of(at, plan, inputs)?;
        // The flow knows a port by its number, and a port that stays has the same name.
        let (old, new) = (node.ports.out_ports(), plan.ports.out_ports());
        let place = |name: &str| new.iter().position(|port| port.name() == name);
        let ports = old.iter().enumerate();
        let ports = ports.filter_map(|(was, port)| Some((was, place(port.name())?)));
        let change = Change {
            definition: plan.definition(),
            ports_that_stay: ports.collect(),
            inputs: connections.iter().map(|k| k.from).collect(),
        };
        let releases = self.tries_the_exchange(at, &change, (&connections, inputs), now)?;
        let names = inputs.iter().map(|input| input.in_port.as_str().into());
        Ok(Allowed {
            form,
            change,
            inputs: connections.into_iter().zip(names).collect(),
            releases,
        })
    }

    /// The connections of these inputs, by the names of the ports.
    fn connections_of(
        &self,
        at: Place,
        plan: &ComponentPlan,
        inputs: &[Input],
    ) -> Result<Vec<Connection>, RunnerError> {
        let no_port = |component: &str, port: &str| RunnerError::NoSuchPort {
            component: component.to_owned(),
            port: port.to_owned(),
        };
        let ports = &plan.ports;
        let mut names = Vec::new();
        let mut connections = Vec::new();
        for input in inputs {
            if input.reader != plan.id {
                return Err(RunnerError::NotItsInput(input.clone()));
            }
            let sender = self.place(&input.sender)?;
            if sender == at {
                return Err(RunnerError::Cycle(input.clone()));
            }
            let Ok(from) = self.port(sender, &input.out_port) else {
                return Err(no_port(&self.name(sender)?, &input.out_port));
            };
            let name = input.in_port.as_str();
            let mut declared = ports.in_ports().iter();
            if !ports.has_inputs_of_definition() && !declared.any(|port| port.name() == name) {
                return Err(no_port(&plan.name, name));
            }
            if names.contains(&name) {
                return Err(RunnerError::HasASender {
                    component: plan.name.clone(),
                    port: name.to_owned(),
                });
            }
            names.push(name);
            connections.push(Connection { from, reader: at });
        }
        let fits = ports.in_ports_for(&names);
        fits.map_err(|error| RunnerError::Inputs {
            component: plan.name.clone(),
            error,
        })?;
        Ok(connections)
    }

    /// Does the exchange on a copy of the flow. Returns the readers that have to give up what
    /// they hold, because they lose a connection.
    fn tries_the_exchange(
        &self,
        at: Place,
        change: &Change,
        (connections, inputs): (&[Connection], &[Input]),
        now: bool,
    ) -> Result<BTreeSet<Place>, RunnerError> {
        let mut flow = self.flow.clone();
        let mut releases = BTreeSet::new();
        let _ = flow.changed(at, WITHOUT_AN_OBJECT)?;
        // Each input comes alone, so that a refusal can name it.
        let alone = Change {
            inputs: Vec::new(),
            ..change.clone()
        };
        loop {
            match flow.change_component(at, alone.clone()) {
                Err(GraphError::ReaderHasAnObject(k)) => {
                    let can = !now || self.rests_with_its_object(k.reader)?;
                    if !can || !releases.insert(k.reader) {
                        return Err(RunnerError::ReaderHasRun(self.input(k)?));
                    }
                    let _ = flow.changed(k.reader, WITHOUT_AN_OBJECT)?;
                }
                done => {
                    done?;
                    break;
                }
            }
        }
        for (connection, input) in connections.iter().zip(inputs) {
            let added = flow.add_connection(*connection);
            added.map_err(|error| named(error, input))?;
        }
        Ok(releases)
    }

    /// Nothing works for the component, and no `stop` of it is out.
    fn rests_with_its_object(&self, at: Place) -> Result<bool, FlowError> {
        let stops = matches!(self.lifecycle(at)?, Lifecycle::Stopping { .. });
        Ok(self.node(at)?.work.is_none() && !stops)
    }

    // ---- Exchange

    /// The ports of the component after the exchange, for the watcher. None: the exchange is
    /// refused.
    pub(crate) fn ports_to_exchange(&self, staged: &Staged) -> Option<PortNames> {
        let at = self.place(&staged.plan.id).ok()?;
        let node = self.node(at).ok()?;
        let can = self.has_room() && node.number == staged.number && node.work.is_none();
        let given = staged.inputs.iter();
        let given = given.map(|input| input.in_port.as_str().into());
        can.then(|| PortNames::of(&staged.plan, given))
    }

    /// The component has a new object, with this plan and these inputs. Nothing of a refused
    /// call has happened. `hears` is the answer of the watcher about the new ports.
    pub(crate) fn exchanges(
        &mut self,
        staged: &Staged,
        role: Role,
        hears: Option<Arc<Hears>>,
    ) -> Result<(ObjectNumber, Before), RunnerError> {
        self.takes_a_call()?;
        let plan = &staged.plan;
        let at = self.place(&plan.id)?;
        let name = self.name(at)?;
        if self.node(at)?.number != staged.number {
            return Err(RunnerError::PreparedForAnother(name));
        }
        self.require_no_work(at)?;
        let allowed = self.allows(at, plan, &staged.inputs, true)?;
        self.require_role(at, role)?;
        let before = self.before_an_exchange(at)?;
        let state = Store::new(plan.state.clone());
        if self.node(at)?.state.is(&state) {
            self.must_empty(at)?;
        } else {
            let (old, emptied) = state.clear();
            self.thrown_away.push(Box::new(old));
            if let Err(error) = emptied {
                self.thrown_away.push(Box::new(state));
                let component = name;
                return Err(RunnerError::State { component, error });
            }
        }
        // Nothing after this is refused: a copy of the flow has done it.
        let ports = &allowed.change.ports_that_stay;
        let mut again = Vec::new();
        for reader in &allowed.releases {
            // A store that cannot be emptied leaves it torn. That is a matter of the reader, and
            // not of this component.
            let _ = self.empties(*reader)?;
            let gives_up = self.gives_up(*reader)?;
            again.push((*reader, gives_up.with_inputs(|k| stays(k, at, ports))));
        }
        let number = self.takes_its_place_in_the_graph(at, (staged, hears), allowed, state)?;
        staged.was_taken.store(true, SeqCst);
        for (reader, again) in again {
            self.begins_again(reader, again)?;
        }
        self.settle()?;
        Ok((number, before))
    }

    /// The plan and the inputs that the component has now, with its name, its provider and its
    /// switch as they are now.
    fn before_an_exchange(&self, at: Place) -> Result<Before, RunnerError> {
        let node = self.node(at)?;
        let (Some(object), Some(plan)) = (node.object, &node.plan) else {
            return Err(RunnerError::NotBuilt(node.name.to_string()));
        };
        let inputs = self.in_ports.keys().copied();
        let inputs = inputs.filter(|k| k.reader == at && !self.is_for_notices(*k));
        let inputs = inputs.map(|k| self.input(k));
        Ok(Before {
            object: ObjectNumber(object.number),
            plan: ComponentPlan {
                name: node.name.to_string(),
                start: node.start.clone(),
                switched_on: self.flow.joint(at)?.on,
                ..ComponentPlan::clone(plan)
            },
            inputs: inputs.collect::<Result<_, _>>()?,
        })
    }

    /// The exchange itself. No component is looked at before the new object is there.
    fn takes_its_place_in_the_graph(
        &mut self,
        at: Place,
        (staged, hears): (&Staged, Option<Arc<Hears>>),
        allowed: Allowed,
        state: Store,
    ) -> Result<ObjectNumber, RunnerError> {
        let Allowed {
            form,
            change,
            inputs,
            ..
        } = allowed;
        let ports = change.ports_that_stay.clone();
        self.follows_at_once(at, WITHOUT_AN_OBJECT)?;
        self.flow.change_component(at, change.clone())?;
        self.observe(|| Observed::ChangedInPlace {
            component: at,
            change,
        });
        // C10: the sender of its notices goes with the ports that it was made for.
        if let Some(sender) = self.node_mut(at)?.notice_sender.take() {
            self.follows_at_once(sender, WITHOUT_AN_OBJECT)?;
            let epoch = self.epoch(sender);
            self.flow.remove_component(sender)?;
            self.epochs.left(epoch);
            self.observe(|| Observed::Removed(sender));
            let sender = self.nodes.get_mut(sender.0).and_then(Option::take);
            self.thrown_away.push(Box::new(sender));
        }
        self.moves_the_connections(at, &ports, inputs)?;

        let number = self.number();
        let object = Some(Object {
            number,
            keeps_data: false,
        });
        let node = self.node_mut(at)?;
        let index = staged.index.as_ref().map(commit::Index::another);
        if let Some(index) = &index {
            node.knows(index.indexes());
        }
        if let Some(old) = &node.index {
            // The controller has the object that writes there, and can put it back.
            let old = old.indexes().clone();
            node.knows(&old);
        }
        let plan = &staged.plan;
        if node.renames == staged.renames {
            node.name = plan.name.as_str().into();
        }
        node.start = plan.start.clone();
        node.logs = vec![load::PortLog::default(); form.out_ports().len()];
        node.ports = Arc::new(form);
        node.object = object;
        node.torn = false;
        node.inputs.clear();
        node.has_up_to.clear();
        // The readers that asked for the present state of the old object have given up their
        // loads (A8). What a provider was asked for is asked of the new object.
        let asks = std::mem::take(&mut node.asks).into_iter();
        let (old_asks, asks): (Vec<_>, Vec<_>) =
            asks.partition(|ask| matches!(ask.what, Asked::State { .. }));
        node.asks = asks;
        let old = (
            old_asks,
            node.plan.replace(Box::new(plan.clone())),
            std::mem::replace(&mut node.state, state),
            std::mem::replace(&mut node.index, index),
            node.loading.take(),
        );
        self.thrown_away.push(Box::new(old));
        self.is_heard_by(at, hears);
        self.begins_with_nothing(at)?;
        self.place_buffers();
        self.numbers_anew(at)?;
        let lifecycle = Lifecycle::AtRest;
        self.follows_at_once(at, Report { lifecycle, object })?;

        self.add_sender_of_notices(at, self.flow.joint(at)?.on)?;
        if let Some(sender) = self.node(at)?.notice_sender {
            self.node_mut(sender)?.object = object;
            self.report(sender, lifecycle)?;
        }
        Ok(ObjectNumber(number))
    }

    /// The flow follows a component, and nobody looks at the others yet.
    fn follows_at_once(&mut self, at: Place, report: Report) -> Result<(), FlowError> {
        let due = self.flow.changed(at, report)?;
        self.observe(|| Observed::Changed {
            component: at,
            report,
            due: Some(due),
        });
        Ok(())
    }

    /// What the runner knows of connections, after the change of the flow.
    fn moves_the_connections(
        &mut self,
        at: Place,
        ports: &BTreeMap<usize, usize>,
        inputs: Vec<(Connection, Arc<str>)>,
    ) -> Result<(), FlowError> {
        let others = std::mem::take(&mut self.in_ports).into_iter();
        let others = others.filter(|(k, _)| k.reader != at);
        let others = others.filter_map(|(k, port)| Some((stays(k, at, ports)?, port)));
        let inputs = inputs.into_iter();
        let inputs = inputs.map(|(k, name)| (k, EndsAt { name, number: 0 }));
        self.in_ports = others.chain(inputs).collect();
        self.renames_who_lost(|k| stays(k, at, ports).filter(|k| k.reader != at));
        for node in self.nodes.iter_mut().flatten() {
            node.readers.retain(|reader| *reader != at);
            // B4, S7: they were of records that no reader gets any more.
            node.has_up_to.retain(|k, _| k.from.component != at);
            node.slow_for.retain(|k| k.from.component != at);
            // G9: the error stays until a person starts the reader.
            let lost = std::mem::take(&mut node.lost_at_the_load).into_iter();
            node.lost_at_the_load = lost.filter_map(|k| stays(k, at, ports)).collect();
        }
        let connections: Vec<Connection> = self.in_ports.keys().copied().collect();
        let its = connections.iter().filter(|k| k.from.component == at);
        let its: BTreeSet<Place> = its.map(|k| k.reader).collect();
        self.node_mut(at)?
            .readers
            .retain(|reader| its.contains(reader));
        for k in connections.iter().filter(|k| k.reader == at) {
            let readers = &mut self.node_mut(k.from.component)?.readers;
            if !readers.contains(&at) {
                readers.push(at);
            }
        }
        Ok(())
    }
}

impl super::Node {
    /// An object or a plan of the component can have these indexes.
    fn knows(&mut self, indexes: &Arc<Indexes>) {
        self.indexes.retain(|known| known.strong_count() > 0);
        if !self
            .indexes
            .iter()
            .any(|known| known.ptr_eq(&Arc::downgrade(indexes)))
        {
            self.indexes.push(Arc::downgrade(indexes));
        }
    }
}
