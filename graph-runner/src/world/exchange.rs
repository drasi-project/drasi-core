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
//!
//! # In a logged graph
//!
//! The data does not go with the object (LG2), and no model says what of it would be right for
//! another plan. So the component leaves the graph first, by a write that erases it (LG3), and
//! so does each reader that loses a connection. The exchange itself is the [`Rest`] of the call:
//! nothing else happens between the two. The write with which the new object begins takes away
//! what the component was before. A crash between them leaves components that have nothing, and
//! begin.
//!
//! A component that has no object gets its other plan by the same two halves, and no object
//! ([`World::gets_its_place`]).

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

use super::{
    commit, load, named, names_of,
    sender_back::{releases, Again},
    Asked, EndsAt, Owner, Rest, World,
};
use crate::{
    index::Indexes,
    state::Store,
    transforms::Form,
    watch::{Hears, PortNames},
    ComponentPlan, IndexStore, Input, LaterIndex, ObjectNumber, Observed, RunnerError, Start,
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
    /// UF3: the index of a logged graph is one and the same for all objects of the component. So
    /// the new object has each call of it refused until the exchange.
    later: Option<LaterIndex>,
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
        if let Some(later) = &self.later {
            return later.handle();
        }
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
    /// The readers that have run and lose a connection.
    releases: BTreeSet<Place>,
}

/// What is left of an exchange when the readers that lose a connection hold nothing any more and,
/// in a logged graph, the component neither.
pub(super) struct Exchange {
    pub(super) at: Place,
    pub(super) plan: ComponentPlan,
    /// How many names the component had got when the plan was prepared.
    renames: u64,
    pub(super) form: Arc<Form>,
    change: Change,
    inputs: Vec<(Connection, Arc<str>)>,
    state: Store,
    hears: Option<Arc<Hears>>,
    /// The readers that lost a connection and begin again.
    readers: Vec<(Place, Again)>,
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

    /// Checks another plan and other inputs for a component that may work. The graph is the same
    /// after it.
    pub(crate) fn prepares(
        &mut self,
        plan: ComponentPlan,
        inputs: Vec<Input>,
    ) -> Result<(Place, Owner, Staged), RunnerError> {
        match self.may_prepare(&plan, &inputs) {
            Ok((at, number)) => {
                let index = self.index_of_a_plan(at, &plan.ports, plan.index.clone())?;
                let later = self.is_logged().then(|| LaterIndex::new(&plan.ports, true));
                let staged = Staged {
                    number,
                    renames: self.node(at)?.renames,
                    plan,
                    inputs,
                    index,
                    later,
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
        self.takes_a_call_without_a_write()?;
        let at = self.place(&plan.id)?;
        // A reader that has to rest first can still do so.
        self.allows(at, plan, inputs, false)?;
        Ok((at, self.node(at)?.number))
    }

    /// C6, C7: a change of an index that fails is noted where the session of its component
    /// ends. So one store has one [`Indexes`], as long as an object or a plan has it: an object
    /// that is put back writes where its sessions look. A logged graph has one store for each
    /// component.
    fn index_of_a_plan(
        &mut self,
        at: Place,
        ports: &Ports,
        store: Option<IndexStore>,
    ) -> Result<Option<commit::Index>, FlowError> {
        let has_archive = commit::asks_for(ports, Need::Archive);
        let asks = has_archive || commit::asks_for(ports, Need::IndexStore);
        if !asks || (store.is_none() && self.line.is_none()) {
            return Ok(None);
        }
        let node = self.node(at)?;
        let its = node.index.iter().map(|index| index.indexes().clone());
        let mut known = its.chain(node.indexes.iter().filter_map(Weak::upgrade));
        let indexes = match (store, &self.line) {
            (Some(store), _) => {
                let same = known.find(|known| known.are_all_of(&store));
                same.unwrap_or_else(|| Indexes::of_the_host(store))
            }
            (None, Some(line)) => known.next().unwrap_or_else(|| line.indexes(&node.id)),
            (None, None) => return Ok(None),
        };
        self.node_mut(at)?.knows(&indexes);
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
        // An object that is gone is none to exchange, also when its data waits for the next one. In
        // a logged graph the component can get its place without one.
        if !self.is_logged() && (node.object.is_none() || node.data_waits) {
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
        let mut lose = BTreeSet::new();
        let holds_nothing = Report {
            lifecycle: self.holds_nothing_as(),
            object: None,
        };
        releases(&mut flow, at, holds_nothing)?;
        // Each input comes alone, so that a refusal can name it.
        let alone = Change {
            inputs: Vec::new(),
            ..change.clone()
        };
        loop {
            match flow.change_component(at, alone.clone()) {
                Err(GraphError::ReaderHasAnObject(k) | GraphError::ReaderKeepsItsData(k)) => {
                    let can = !now || self.rests_with_its_object(k.reader)?;
                    if !can || !lose.insert(k.reader) {
                        return Err(RunnerError::ReaderHasRun(self.input(k)?));
                    }
                    releases(&mut flow, k.reader, holds_nothing)?;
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
        Ok(lose)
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
        record: Option<Arc<[u8]>>,
        hears: Option<Arc<Hears>>,
    ) -> Result<(ObjectNumber, Before), RunnerError> {
        let (at, allowed) = self.may_take(staged)?;
        self.require_role(at, role)?;
        let before = self.before_an_exchange(at)?;
        let number = self.number();
        let object = Object {
            number,
            keeps_data: false,
        };
        self.takes_the_plan(at, (staged, hears), allowed, (Some(object), record))?;
        if let (Some(later), Some(index)) = (&staged.later, &self.node(at)?.index) {
            later.is_of(index.indexes());
        }
        staged.was_taken.store(true, SeqCst);
        Ok((ObjectNumber(number), before))
    }

    /// A component of a logged graph that has no object gets this plan and these inputs. It holds
    /// nothing after it.
    pub(crate) fn gets_its_place(
        &mut self,
        staged: &Staged,
        hears: Option<Arc<Hears>>,
    ) -> Result<(), RunnerError> {
        let at = self.place(&staged.plan.id)?;
        if !self.is_logged() {
            return Err(RunnerError::InAMemoryGraph(self.name(at)?));
        }
        if self.node(at)?.object.is_some() {
            return Err(RunnerError::HasAnObject(self.name(at)?));
        }
        let (at, allowed) = self.may_take(staged)?;
        self.takes_the_plan(at, (staged, hears), allowed, (None, None))
    }

    /// Everything of the two calls that can be refused, but for a store that cannot be emptied.
    fn may_take(&mut self, staged: &Staged) -> Result<(Place, Allowed), RunnerError> {
        self.takes_a_call()?;
        let at = self.place(&staged.plan.id)?;
        if self.node(at)?.number != staged.number {
            return Err(RunnerError::PreparedForAnother(self.name(at)?));
        }
        self.require_no_work(at)?;
        let allowed = self.allows(at, &staged.plan, &staged.inputs, true)?;
        Ok((at, allowed))
    }

    /// The component gives up what it holds, and the rest of the call gives it the plan.
    fn takes_the_plan(
        &mut self,
        at: Place,
        (staged, hears): (&Staged, Option<Arc<Hears>>),
        allowed: Allowed,
        (object, record): (Option<Object>, Option<Arc<[u8]>>),
    ) -> Result<(), RunnerError> {
        let state = match self.is_logged() {
            true => self.node(at)?.state.clone(),
            false => Store::new(staged.plan.state.clone()),
        };
        if self.node(at)?.state.is(&state) {
            self.must_empty(at)?;
        } else {
            let (old, emptied) = state.clear();
            self.thrown_away.push(Box::new(old));
            if let Err(error) = emptied {
                self.thrown_away.push(Box::new(state));
                let component = self.name(at)?;
                return Err(RunnerError::State { component, error });
            }
        }
        // Nothing after this is refused: a copy of the flow has done it.
        if self.is_logged() {
            self.node_mut(at)?.object = None;
            self.moves(at, Lifecycle::NotInGraph, false)?;
        }
        let Allowed {
            form,
            change,
            inputs,
            releases,
        } = allowed;
        // P7: a reader of an OUT port that goes gives up what it held there, and its error with it.
        let goes =
            |k: &Connection| k.reader != at && stays(*k, at, &change.ports_that_stay).is_none();
        let gone = self.in_ports.iter().filter(|(k, _)| goes(k));
        let gone: Vec<_> = gone
            .map(|(k, port)| (k.reader, port.name.clone()))
            .collect();
        for (reader, port) in &gone {
            let lost = &mut self.node_mut(*reader)?.lost_at_the_load;
            lost.retain(|lost| *lost.port != **port);
        }
        let mut readers = Vec::new();
        for reader in releases {
            // A store that cannot be emptied leaves it torn. That is a matter of the reader, and
            // not of this component.
            let _ = self.empties(reader)?;
            let is_gone = |port: &str| gone.iter().any(|(it, its)| *it == reader && **its == *port);
            readers.push((reader, self.gives_up(reader)?.without(is_gone)));
        }
        // The write of the new beginning has it, and no erase does.
        self.has_record(at, record)?;
        // From now on the index answers for the new object, also while the rest waits.
        let index = staged.index.as_ref().map(commit::Index::another);
        let node = self.node_mut(at)?;
        if let Some(index) = &index {
            node.knows(index.indexes());
        }
        if let Some(old) = &node.index {
            // The controller has the object that writes there, and can put it back.
            let old = old.indexes().clone();
            node.knows(&old);
        }
        (node.object, node.torn) = (object, false);
        let old = std::mem::replace(&mut node.index, index);
        self.thrown_away.push(Box::new(old));
        self.follows(Rest::Exchange(Box::new(Exchange {
            at,
            plan: staged.plan.clone(),
            renames: staged.renames,
            form: Arc::new(form),
            change,
            inputs,
            state,
            hears,
            readers,
        })))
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
    pub(super) fn takes_its_place_in_the_graph(
        &mut self,
        exchange: Box<Exchange>,
    ) -> Result<(), RunnerError> {
        if !self.is_free() {
            self.leaves_for_later(Rest::Exchange(exchange));
            return Ok(());
        }
        let Exchange {
            at,
            plan,
            renames,
            form,
            change,
            inputs,
            state,
            hears,
            readers,
        } = *exchange;
        // The answer is code of the host. When one of these fails, the last of it still goes after
        // the lock is open.
        self.thrown_away.push(Box::new(hears.clone()));
        let ports = change.ports_that_stay.clone();
        // In a logged graph the two have left already.
        let goes = (!self.is_logged()).then_some(WITHOUT_AN_OBJECT);
        if let Some(goes) = goes {
            self.follows_at_once(at, goes)?;
        }
        self.definition_changes();
        let epoch = self.epoch(at);
        self.flow.change_component(at, change.clone())?;
        self.epochs.left(epoch);
        self.counts_its_pushes_anew(at);
        self.observe(|| Observed::ChangedInPlace {
            component: at,
            out_ports: names_of(form.out_ports()),
            in_ports: inputs.iter().map(|(_, name)| name.to_string()).collect(),
            change,
        });
        // C10: the sender of its notices goes with the ports that it was made for.
        if let Some(sender) = self.node_mut(at)?.notice_sender.take() {
            if let Some(goes) = goes {
                self.follows_at_once(sender, goes)?;
            }
            let epoch = self.epoch(sender);
            self.flow.remove_component(sender)?;
            self.epochs.left(epoch);
            self.observe(|| Observed::Removed(sender));
            let sender = self.nodes.get_mut(sender.0).and_then(Option::take);
            self.thrown_away.push(Box::new(sender));
        }
        self.moves_the_connections(at, &ports, inputs)?;

        let node = self.node_mut(at)?;
        if node.renames == renames {
            node.name = plan.name.as_str().into();
        }
        node.start = plan.start.clone();
        node.logs = vec![load::PortLog::default(); form.out_ports().len()];
        node.ports = form;
        node.sizes.clear();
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
            node.plan.replace(Box::new(plan)),
            std::mem::replace(&mut node.state, state),
            node.loading.take(),
        );
        let object = node.object;
        self.thrown_away.push(Box::new(old));
        self.is_heard_by(at, hears);
        self.begins_with_nothing(at)?;
        self.place_buffers();
        self.numbers_anew(at)?;
        let (lifecycle, is_logged) = (Lifecycle::AtRest, self.is_logged());
        let begins = Report { lifecycle, object };
        if !is_logged {
            self.follows_at_once(at, begins)?;
        }
        if let Some(sender) = self.adds_the_sender_of_notices(at, self.flow.joint(at)?.on)? {
            self.node_mut(sender)?.object = object;
            self.follows_at_once(sender, begins)?;
        }
        if is_logged {
            // After the last change of the definition, because its write can be the middle of an
            // action. And after the sender of its notices, as everything that begins ([`Self::moves`]).
            self.follows_at_once(at, begins)?;
        }
        for (reader, again) in readers {
            self.begins_again(reader, again)?;
        }
        self.settle()
    }

    /// The flow follows a component, and nobody looks at the others yet.
    fn follows_at_once(&mut self, at: Place, report: Report) -> Result<(), RunnerError> {
        match self.rest.is_empty() {
            true => self.hears(at, report).map(|_| ()),
            false => {
                self.leaves_for_later(Rest::Report(at, report));
                Ok(())
            }
        }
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
