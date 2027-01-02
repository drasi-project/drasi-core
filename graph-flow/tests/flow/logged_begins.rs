// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged graph that begins with a store that has data. In the models the
//! end of a process is the action `crash` (L4, LG4), so a new process is a
//! crash: the flow that it makes of the store does all that the flow does that
//! wrote the store and then crashed. [`Twin`] compares the two after every step
//! of the random scripts (`random_scripts.rs`, `random_states.rs`), and the
//! random test here does it for a graph that changes. The tests of a definition
//! that changed while no process was there have the names of their rules.
//!
//! What may differ between the two, and all of it:
//!
//! 1. The numbers of the writes: a new flow counts from 1.
//! 2. [`Entry::taken`](drasi_graph_flow::Entry::taken), and so what a ticket is
//!    made of: it counts the actions of one flow. No action depends on it.
//! 3. `accepted` of a source, until the crashed flow has answered "accepted"
//!    for all that the store had: a new process takes that as answered (L3).
//! 4. The value of `born` of a component that goes on: 1 in a new process.
//!    `keeps`, which is all that the flow asks of it, is the same.
//! 5. What an erase left that was open: the crashed flow knows by its `born`
//!    that a component was erased, and the store does not always say it. The
//!    caller repeats the report that the component is not in the graph, and
//!    from then on nothing differs. A component that is still not in the graph
//!    is released once more, by a write in which nothing is new.
//! 6. A component that has the place of another one, of which the store has data
//!    still. The caller of a new process gives the two their own places, so
//!    there is no such store for it (`lg3_lg5_…` and `c9_…` are the tests of that).
//! 7. A component whose beginning the store has not, and that leaves before it
//!    begins again. The crashed flow knows that it began once: it releases it by
//!    a write in which nothing is new, and refuses to remove it, or to change it
//!    in place, before that. A new process knows nothing of it, so there is
//!    nothing to release.

use std::collections::{BTreeMap, BTreeSet};

use drasi_graph_flow as core;
use drasi_graph_flow::{
    Action, ComponentDefinition, ComponentId, Connection, Due, FlowError, Followed, Graph, Joint,
    Lifecycle, Logged, LoggedGraphError, Logging, Phase, Place, Report, Stored, Switch, World,
    Write,
};

use crate::logged_changes::{Host, AHEAD, AUDIT, BIG_ORDERS, EMAIL, GONE, ORDERS, RETURNS};
use crate::logged_run::Kind;
use crate::model_run::Payload;
use crate::random_scripts::{campaign, Random};
use crate::states::{definition, from};
use crate::store::{Flow, GraphFlow, KeptLog, MemoryStore};

// ---- The new process

/// What a new process makes of the store of `flow`. The definition is the same.
pub(crate) fn new_flow(flow: &Flow<Payload, Logged<Payload>>) -> Flow<Payload, Logged<Payload>> {
    let log = flow.log();
    let (store, logging) = (log.store().clone(), log.logging().clone());
    let new = Flow::of_a_new_process(flow.graph().clone(), logging, store, flow.world().now);
    new.expect("the store has a whole graph")
}

/// The same with the states. Each switch is as the user set it last.
pub(crate) fn new_graph_flow(
    flow: &GraphFlow<Payload, Logged<Payload>>,
    in_graph: &BTreeSet<ComponentId>,
) -> GraphFlow<Payload, Logged<Payload>> {
    let old = flow.flow().graph();
    let on = |c| flow.joint(c).expect("a component of the graph").on;
    let is_as_defined = old.components().all(|(c, d)| d.switched_on == on(c));
    let graph = if is_as_defined {
        // It can have places that are free.
        old.clone()
    } else {
        let definitions = old.components().map(|(c, d)| ComponentDefinition {
            switched_on: on(c),
            ..d.clone()
        });
        Graph::new(definitions.collect(), old.connections()).expect("the same graph")
    };
    in_a_new_process(flow, graph, in_graph).expect("the store has a whole graph")
}

fn in_a_new_process(
    flow: &GraphFlow<Payload, Logged<Payload>>,
    graph: Graph,
    in_graph: &BTreeSet<ComponentId>,
) -> Result<GraphFlow<Payload, Logged<Payload>>, LoggedGraphError> {
    let log = flow.flow().log();
    let mut logging = log.logging().clone();
    let there: BTreeSet<ComponentId> = graph.components().map(|(c, _)| c).collect();
    logging.reactions.retain(|c| there.contains(c));
    let now = flow.flow().world().now;
    GraphFlow::of_a_new_process(graph, logging, log.store().clone(), now, in_graph)
}

// ---- The two side by side

/// The flow of a new process, beside the one that crashed.
#[derive(Clone, Debug)]
pub(crate) struct Twin<F> {
    new: F,
    /// The changes of each source that the store had when the new process began.
    made: Vec<u64>,
}

type Same = Result<(), String>;

impl<F> Twin<F> {
    pub(crate) fn new<L: Kind>(new: F, crashed: &Flow<Payload, L>) -> Self {
        let components = &crashed.world().components;
        Self {
            new,
            made: components.iter().map(|state| state.made).collect(),
        }
    }

    /// The new flow gets the call that the crashed one answered with `answer`.
    fn gets<L: Kind>(
        &mut self,
        crashed: &Flow<Payload, L>,
        (action, at, with): (Action, usize, usize),
        answer: Result<(), &FlowError>,
        act: impl FnOnce(&mut F) -> Result<(), FlowError>,
    ) -> Same {
        if action == Action::Accept && answer.is_ok() {
            let accepted = crashed
                .log()
                .as_logged()
                .and_then(|log| log.accepted(ComponentId(at)));
            if accepted.is_some_and(|accepted| accepted <= self.made[at]) {
                return Ok(());
            }
        }
        let new = act(&mut self.new);
        if new.as_ref().map(|_| ()) == answer {
            return Ok(());
        }
        Err(format!(
            "a new process answers {action:?} {at} {with} with {new:?}, and not with {answer:?}"
        ))
    }
}

impl<L: Kind> Twin<Flow<Payload, L>> {
    pub(crate) fn does(
        &mut self,
        crashed: &Flow<Payload, L>,
        call: (Action, usize, usize),
        answer: Result<(), &FlowError>,
        act: impl FnOnce(&mut Flow<Payload, L>) -> Result<(), FlowError>,
    ) -> Same {
        self.gets(crashed, call, answer, act)?;
        self.is_the_same(crashed)
    }

    pub(crate) fn is_the_same(&self, crashed: &Flow<Payload, L>) -> Same {
        same_flow(crashed, &self.new, &self.made)
    }
}

impl<L: Kind> Twin<GraphFlow<Payload, L>> {
    pub(crate) fn does(
        &mut self,
        crashed: &GraphFlow<Payload, L>,
        call: (Action, usize, usize),
        answer: Result<(), &FlowError>,
        act: impl FnOnce(&mut GraphFlow<Payload, L>) -> Result<(), FlowError>,
    ) -> Same {
        self.gets(crashed.flow(), call, answer, act)?;
        self.is_the_same(crashed)
    }

    pub(crate) fn changes(
        &mut self,
        crashed: &GraphFlow<Payload, L>,
        c: ComponentId,
        report: Report,
        answer: &Result<Due, FlowError>,
    ) -> Same {
        let new = self.new.changed(c, report);
        same("the answer to a report", answer, &new)?;
        self.is_the_same(crashed)
    }

    pub(crate) fn follows(
        &mut self,
        crashed: &GraphFlow<Payload, L>,
        c: ComponentId,
        report: Report,
        answer: &Result<Followed, FlowError>,
    ) -> Same {
        let new = self.new.follow(c, report);
        same("the answer of `follow`", answer, &new)?;
        self.is_the_same(crashed)
    }

    /// The new flow alone hears of a component.
    pub(crate) fn hears(&mut self, c: ComponentId, report: Report) {
        loop {
            match self.new.changed(c, report) {
                Err(error) if error.waits_for_the_store() => self.stores_all(),
                answer => {
                    assert_eq!(answer, Ok(Due::Nothing));
                    return;
                }
            }
        }
    }

    /// P5: the graph has begun to remove the component.
    pub(crate) fn leaves(&mut self, c: ComponentId) {
        assert_eq!(self.new.leaves(c), Ok(()));
    }

    pub(crate) fn stores_all(&mut self) {
        let waits = |flow: &GraphFlow<Payload, L>| {
            let log = flow.flow().log();
            log.as_logged().is_some_and(|log| log.line().len() > 0)
        };
        while waits(&self.new) {
            let stored = L::own_joined(
                &mut self.new,
                Action::Store,
                ComponentId(0),
                &BTreeSet::new(),
            );
            stored.expect("the store takes it");
        }
    }

    pub(crate) fn keeps(&self, c: ComponentId) -> bool {
        Self::kept_in(&self.new, c)
    }

    /// The model's `keeps`: a new object of the component goes on.
    pub(crate) fn kept_in(flow: &GraphFlow<Payload, L>, c: ComponentId) -> bool {
        let born = L::born(flow, c);
        born != 0 && flow.flow().world().components[c.0].epoch >= born
    }

    pub(crate) fn is_the_same(&self, crashed: &GraphFlow<Payload, L>) -> Same {
        same_flow(crashed.flow(), self.new.flow(), &self.made)?;
        let new = &self.new;
        same(
            "what is behind",
            &crashed.behind().collect::<Vec<_>>(),
            &new.behind().collect(),
        )?;
        for (c, _) in crashed.flow().graph().components() {
            same("a joint", &crashed.joint(c), &new.joint(c))?;
            let is_there = |joint: &Joint| joint.lifecycle != Lifecycle::NotInGraph;
            if !crashed.joint(c).is_ok_and(is_there) {
                // It has no object before the flow has followed that it left.
                continue;
            }
            let keeps = (Self::kept_in(crashed, c), Self::kept_in(new, c));
            same("`keeps`", &(c, keeps.0), &(c, keeps.1))?;
        }
        Ok(())
    }
}

fn same<T: PartialEq + std::fmt::Debug>(what: &str, crashed: &T, new: &T) -> Same {
    if crashed == new {
        return Ok(());
    }
    Err(format!(
        "{what} differs in a new process:\n{new:?}\nand after a crash:\n{crashed:?}"
    ))
}

/// Everything that a caller can see of the flow of the data, but for what the list above has.
fn same_flow<L: Kind>(crashed: &Flow<Payload, L>, new: &Flow<Payload, L>, made: &[u64]) -> Same {
    let (a, b) = (crashed.graph(), new.graph());
    let ids = |graph: &Graph| graph.components().map(|(c, _)| c).collect::<Vec<_>>();
    same("the components", &ids(a), &ids(b))?;
    same(
        "the connections",
        &a.connections().collect::<Vec<_>>(),
        &b.connections().collect(),
    )?;
    let world = |flow: &Flow<Payload, L>| {
        let mut world: World<Payload> = flow.world().clone();
        let inside = world.components.iter_mut().flat_map(|c| &mut c.inside);
        inside.for_each(|entry| entry.taken = 0);
        world
    };
    same("the world", &world(crashed), &world(new))?;
    let logs = (crashed.log(), new.log());
    let (Some(a), Some(b)) = (logs.0.as_logged(), logs.1.as_logged()) else {
        return Ok(());
    };
    let line = |log: &KeptLog<Payload, Logged<Payload>>| {
        let writes = log.line().map(|write| Write {
            number: 0,
            ..write.clone()
        });
        writes.collect::<Vec<_>>()
    };
    same("the line of writes", &line(&a), &line(&b))?;
    let now = |log: &KeptLog<Payload, Logged<Payload>>, flow: &Flow<Payload, L>| {
        (
            log.write_is_out(),
            log.has_failed(),
            flow.is_in_an_action(),
            log.logging().clone(),
        )
    };
    same("the log", &now(&a, crashed), &now(&b, new))?;
    same("the store", a.store().stored(), b.store().stored())?;
    for (at, made) in made.iter().enumerate() {
        let c = ComponentId(at);
        let accepted = a.accepted(c).map(|accepted| accepted.max(*made));
        same("`accepted`", &accepted, &b.accepted(c))?;
    }
    Ok(())
}

// ---- A definition that is the same

impl Host {
    /// The process has ended. Another one starts with this definition. `clock`
    /// is the Graph Time of its clock.
    fn in_a_new_process(&self, graph: Graph, clock: u64) -> Self {
        let mut host = self.clone();
        for (c, _) in graph.components().filter(|(c, _)| c.0 >= self.lives.len()) {
            assert_eq!(c.0, host.lives.len());
            host.lives.push((1, 0));
        }
        let mut logging = self.flow.flow().log().logging().clone();
        let there: BTreeSet<ComponentId> = graph.components().map(|(c, _)| c).collect();
        logging.reactions.retain(|c| there.contains(c));
        let store = self.flow.flow().log().store().clone();
        let flow = GraphFlow::of_a_new_process(graph, logging, store, clock, &self.in_graph);
        host.flow = flow.expect("the store has a whole graph");
        host.has_begun();
        host
    }

    /// The same definition. All that can be seen is as in the flow that crashed.
    fn goes_on_in_a_new_process(&self) -> Self {
        let mut crashed = self.clone();
        crashed.crashes();
        let new = self.in_a_new_process(self.graph(), self.now());
        let twin = Twin::new(new.flow.clone(), crashed.flow.flow());
        twin.is_the_same(&crashed.flow).expect("a crash");
        new
    }

    fn graph(&self) -> Graph {
        self.flow.flow().graph().clone()
    }

    fn now(&self) -> u64 {
        self.flow.flow().world().now
    }

    /// The process ends in the middle of this: the store never has it.
    fn does_not_store<R>(&mut self, action: impl FnOnce(&mut Self) -> R) {
        self.stores_all();
        self.copies = false;
        let writes = self.flow.flow().log().store().writes();
        self.flow.fails_next();
        action(self);
        if !self.flow.flow().log().has_failed() {
            assert_eq!(self.does(GraphFlow::store), Err(FlowError::StoreFailed));
        }
        self.copies = true;
        assert_eq!(self.flow.flow().log().store().writes(), writes);
    }
}

/// The definition with other connections, and with these components more.
fn changed(old: &Graph, connections: &[(ComponentId, ComponentId)], more: &[&[usize]]) -> Graph {
    let mut definitions: Vec<_> = old.components().map(|(_, d)| d.clone()).collect();
    definitions.extend(more.iter().map(|ports| definition(ports)));
    let connections = connections
        .iter()
        .map(|(sender, reader)| from(*sender, *reader));
    Graph::new(definitions, connections).expect("a graph")
}

#[test]
fn l4_a_new_process_goes_on_from_what_the_store_has() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        for _ in 0..3 {
            old.pushes(ORDERS);
        }
        assert_eq!(old.finishes(BIG_ORDERS).len(), 3);
        old.stores_all();
        let next = old.flow.flow().next_to_take(EMAIL).expect("a record");
        let ticket = old.does(|flow| flow.take(next)).expect("a record");
        old.waits(|flow| flow.process(ticket, Vec::new()));
        old.stores_all();
        let mut new = old.goes_on_in_a_new_process();
        new.comes_up();
        assert_eq!(new.finishes(EMAIL), [(BIG_ORDERS, 2), (BIG_ORDERS, 3)]);
        // L3: the store has the three changes, so the source has no answer to wait for.
        assert!(new.does(|flow| flow.accept(ORDERS)).is_err());
        assert_eq!(new.flow.flow().log().accepted(ORDERS), Some(3));
        new.pushes(ORDERS);
        new.stores_all();
        new.does(|flow| flow.accept(ORDERS)).expect("the fourth");
        assert_eq!(new.finishes(BIG_ORDERS), [(ORDERS, 4)]);
        assert_eq!(new.finishes(EMAIL), [(BIG_ORDERS, 4)]);
        // And one more process after that one.
        let mut last = new.goes_on_in_a_new_process();
        last.comes_up();
        last.pushes(ORDERS);
        assert_eq!(last.finishes(BIG_ORDERS), [(ORDERS, 5)]);
    }
}

/// Nothing happens before the store has the first write, and its numbers begin with 1.
#[test]
fn l1_l2_the_graph_as_it_wakes_up_is_the_first_write_of_a_new_process() {
    for ahead in AHEAD {
        let old = Host::chain(ahead);
        let logging = old.flow.flow().log().logging().clone();
        let flow =
            core::GraphFlow::logged(old.graph(), logging, old.disk(), old.now(), &old.in_graph);
        let mut flow = flow.expect("the store has a whole graph");
        assert!(flow.flow().is_in_an_action());
        let too_early = flow.changed(ORDERS, GONE);
        assert!(too_early.is_err_and(|error| error.waits_for_the_store()));
        let write = flow.next_write().expect("the first write");
        assert_eq!(write.number, 1);
        flow.store(write.number).expect("the store has it");
        assert!(!flow.flow().is_in_an_action());
    }
}

#[test]
fn l4_a_store_that_has_not_the_whole_graph_is_refused() {
    let mut old = Host::chain(2);
    old.pushes(ORDERS);
    old.stores_all();
    let with = |change: fn(&mut Stored<Payload>), in_graph: &[ComponentId]| {
        let mut stored = old.disk().clone();
        change(&mut stored);
        let in_graph = in_graph.iter().copied().collect();
        core::GraphFlow::logged(old.graph(), Logging::default(), &stored, 0, &in_graph)
    };
    assert!(with(|_| (), &[ORDERS]).is_ok());
    let failed = Err(LoggedGraphError::Flow(FlowError::StoreFailed));
    assert_eq!(with(|stored| stored.buffers.clear(), &[ORDERS]), failed);
    let unknown = Err(LoggedGraphError::Flow(FlowError::UnknownComponent(AUDIT)));
    assert_eq!(with(|_| (), &[AUDIT]), unknown);
}

#[test]
fn lg4_in_a_new_process_each_component_is_built_and_goes_on() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        old.pushes(ORDERS);
        old.stores_all();
        let mut new = old.goes_on_in_a_new_process();
        for c in [ORDERS, BIG_ORDERS, EMAIL] {
            assert_eq!(new.lifecycle(c), Lifecycle::AtRest);
            assert_eq!(new.object(c), None);
            new.builds(c);
            assert_eq!(new.state(c).switch, Switch::Off);
            assert_eq!(new.goes(c, Lifecycle::Running), Due::Nothing);
            assert_eq!(new.state(c).switch, Switch::On);
            assert_eq!((new.state(c).epoch, new.state(c).phase), (1, Phase::Ready));
        }
        assert_eq!(new.flow.behind().count(), 0);
        assert_eq!(new.finishes(BIG_ORDERS), [(ORDERS, 1)]);
        assert_eq!(new.finishes(EMAIL), [(BIG_ORDERS, 1)]);
    }
}

/// LG3: an erase that the store has is an erase in a new process too. One of a
/// reader is in the store. One of a source is not, so the graph repeats it.
#[test]
fn lg3_lg4_a_component_that_was_erased_begins_again_in_a_new_process() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        old.pushes(ORDERS);
        old.finishes(BIG_ORDERS);
        old.leaves(EMAIL);
        old.leaves(ORDERS);
        old.stores_all();
        old.in_graph.extend([ORDERS, EMAIL]);
        let mut new = old.in_a_new_process(old.graph(), old.now());
        assert_eq!(new.flow.born(EMAIL), Ok(0));
        assert_eq!(new.flow.born(ORDERS), Ok(1));
        assert_eq!(new.reports(ORDERS, GONE), Due::Nothing);
        assert_eq!(new.flow.born(ORDERS), Ok(0));
        new.comes_up_again(&[ORDERS]);
        for (c, epoch) in [(ORDERS, 2), (BIG_ORDERS, 2), (EMAIL, 2)] {
            assert_eq!(new.state(c).epoch, epoch, "{c:?}");
        }
        assert_eq!(new.state(ORDERS).made, 1);
    }
}

impl Host {
    fn comes_up_again(&mut self, left: &[ComponentId]) {
        self.in_graph.extend(left);
        for c in left {
            assert_eq!(self.reports(*c, Self::at_rest(None)), Due::Nothing);
        }
        self.comes_up();
    }
}

#[test]
fn lg4_a_component_whose_beginning_is_not_stored_begins_with_the_same_epoch_in_a_new_process() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        let audit = old.adds(&[], true);
        old.connects(BIG_ORDERS, audit);
        old.in_graph.insert(audit);
        old.does_not_store(|host| {
            let object = host.next_object();
            let _ = host.hears(audit, Host::at_rest(Some(object)));
        });
        assert_eq!(old.state(audit).epoch, 1);
        assert!(!old.disk().components.contains_key(&audit));
        let mut new = old.goes_on_in_a_new_process();
        assert_eq!((new.state(audit).epoch, new.flow.born(audit)), (0, Ok(0)));
        new.comes_up();
        assert_eq!((new.state(audit).epoch, new.flow.born(audit)), (1, Ok(1)));
        new.pushes(ORDERS);
        new.finishes(BIG_ORDERS);
        assert_eq!(new.finishes(audit), [(BIG_ORDERS, 1)]);
    }
}

#[test]
fn a16_a_change_that_the_store_does_not_have_is_pushed_again_with_its_old_number() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        old.pushes(ORDERS);
        old.does_not_store(|host| {
            let sent = host.sends(ORDERS);
            let _ = host.does(|flow| flow.create(ORDERS, 2, sent));
        });
        let port = from(ORDERS, BIG_ORDERS).from;
        let last = |host: &Host| {
            let at = host.graph().ports().position(|other| other == port);
            let buffer = &host.flow.flow().world().buffers[at.expect("the port")];
            let record = buffer.records.back().expect("a record");
            (record.epoch, record.number, record.step)
        };
        assert_eq!(last(&old), (1, 2, 2));
        let mut new = old.goes_on_in_a_new_process();
        assert_eq!((new.state(ORDERS).made, last(&new)), (1, (1, 1, 1)));
        new.comes_up();
        new.pushes(ORDERS);
        assert_eq!((new.state(ORDERS).made, last(&new)), (2, (1, 2, 2)));
        assert_eq!(new.finishes(BIG_ORDERS), [(ORDERS, 1), (ORDERS, 2)]);
    }
}

#[test]
fn a16_a_load_that_was_cut_begins_again_in_a_new_process() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        let audit = old.adds(&[], true);
        old.connects(ORDERS, audit);
        old.builds(audit);
        assert_eq!(old.goes(audit, Lifecycle::Running), Due::Nothing);
        old.waits(|flow| flow.open_streams(audit));
        old.stores_all();
        old.pushes(ORDERS);
        old.stores_all();
        assert_eq!(old.state(audit).phase, Phase::Loading);
        let mut new = old.goes_on_in_a_new_process();
        assert_eq!(new.state(audit).phase, Phase::New);
        assert_eq!(new.place(from(ORDERS, audit)), Some(Place::None));
        new.comes_up();
        assert_eq!(new.state(audit).phase, Phase::Ready);
        // The new load has the first change in it.
        new.pushes(ORDERS);
        assert_eq!(new.finishes(audit), [(ORDERS, 2)]);
    }
}

#[test]
fn c8_the_graph_time_of_a_new_process_is_never_before_the_stored_one() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        // Graph Time goes on when a component ceases.
        for _ in 0..3 {
            old.leaves(EMAIL);
            old.begins(EMAIL);
        }
        old.stores_all();
        let stored = old.disk().graph_time;
        assert!(stored > 2);
        for (clock, now) in [(0, stored), (stored - 1, stored), (stored + 7, stored + 7)] {
            let new = old.in_a_new_process(old.graph(), clock);
            assert_eq!(new.now(), now);
            assert_eq!(new.disk().graph_time, now);
        }
        // With an empty store it is the time of the clock.
        let nothing = Graph::new(Vec::new(), []).expect("a graph of nothing");
        let logging = Logging {
            ahead,
            ..Logging::default()
        };
        let stored: Stored<Payload> = Stored::default();
        let flow = core::Flow::logged(nothing, logging, &stored, 7).expect("a logged graph");
        assert_eq!(flow.world().now, 7);
    }
}

// ---- A definition that is not what the store has

/// Its graph has no such component, so the caller gives it the next number. Or
/// its graph has the place still, and the component is not in the graph.
#[test]
fn lg3_lg5_a_component_that_left_while_the_process_was_down_is_released_by_the_first_write() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        old.pushes(ORDERS);
        old.finishes(BIG_ORDERS);
        old.stores_all();
        old.in_graph.remove(&EMAIL);
        let k = from(BIG_ORDERS, EMAIL);
        assert_eq!(old.disk().buffers[&k.from].records.len(), 1);

        let definitions = vec![definition(&[4]), definition(&[4])];
        let without = Graph::new(definitions, [from(ORDERS, BIG_ORDERS)]).expect("a graph");
        let logging = Logging {
            ahead,
            ..Logging::default()
        };
        let mut flow =
            core::GraphFlow::logged(without.clone(), logging, old.disk(), 0, &old.in_graph)
                .expect("the store has a whole graph");
        let write = flow.next_write().expect("the first write");
        assert_eq!(write.removed_components, [(EMAIL, 1)]);
        assert_eq!(write.removed_readings, [k]);
        assert_eq!(flow.flow().graph().components().count(), 2);

        let mut new = old.in_a_new_process(without, old.now());
        assert!(!new.disk().components.contains_key(&EMAIL));
        assert!(!new.disk().readings.contains_key(&k));
        // C2: nothing is kept for it.
        assert!(new.disk().buffers[&k.from].records.is_empty());
        assert_eq!(new.disk().epochs[&EMAIL], 1);
        new.comes_up();
        new.pushes(ORDERS);
        assert_eq!(new.finishes(BIG_ORDERS), [(ORDERS, 2)]);
        assert_eq!(new.state(BIG_ORDERS).epoch, 1);

        let mut new = old.goes_on_in_a_new_process();
        assert!(new.flow.behind().any(|c| c == EMAIL));
        new.comes_up();
        assert_eq!(new.tries_to_forget(EMAIL), Ok(()));
        new.pushes(ORDERS);
        new.stores_all();
        assert!(!new.disk().components.contains_key(&EMAIL));
        assert_eq!(new.disk().epochs[&EMAIL], 1);
    }
}

/// The bare flow has no states that turn a switch on, so its definition says it.
#[test]
fn lg4_lg5_in_a_new_process_the_switch_of_a_component_that_came_is_as_its_definition_says() {
    let one = Graph::new(vec![definition(&[1])], []).expect("a graph");
    let mut old =
        Flow::logged(one, Logging::default(), MemoryStore::default()).expect("a logged graph");
    old.create(ORDERS, 1, Vec::new()).expect("a change");
    let mut off = definition(&[1]);
    off.switched_on = false;
    let three = Graph::new(vec![definition(&[1]), definition(&[1]), off], []).expect("a graph");
    let store: MemoryStore<Payload> = old.log().store().clone();
    let new = Flow::of_a_new_process(three, Logging::default(), store, 0).expect("a whole graph");
    let switches: Vec<Switch> = new.world().components.iter().map(|c| c.switch).collect();
    assert_eq!(switches, [Switch::On, Switch::On, Switch::Off]);
    // The first write says it.
    let stored = &new.log().store().stored().components;
    assert_eq!(stored[&BIG_ORDERS].switch, Switch::On);
}

/// `returns` leaves, two processes begin without it, and in the third it is
/// there again. [`Host`] looks at each id that the store ever had.
#[test]
fn c9_no_epoch_comes_twice_across_processes() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        let without = old.graph();
        assert_eq!(old.adds(&[4], false), RETURNS);
        old.begins(RETURNS);
        old.pushes(RETURNS);
        old.leaves(RETURNS);
        old.begins(RETURNS);
        old.pushes(RETURNS);
        old.stores_all();
        let with = old.graph();
        assert_eq!(old.disk().components[&RETURNS].epoch, 2);
        old.in_graph.remove(&RETURNS);
        let mut new = old.in_a_new_process(without.clone(), 0);
        assert_eq!(new.disk().epochs[&RETURNS], 2);
        new.comes_up();
        new.pushes(ORDERS);
        new.stores_all();
        let new = new.in_a_new_process(without, 0);
        assert_eq!(new.disk().epochs[&RETURNS], 2);
        // It is added while this process runs, and gets the place with its epoch.
        let mut added = new.clone();
        added.comes_up();
        assert_eq!(added.adds(&[4], false), RETURNS);
        added.begins(RETURNS);
        added.pushes(RETURNS);
        added.stores_all();
        assert_eq!(added.state(RETURNS).epoch, 3);
        // Or it is there when the next process begins.
        let mut back = new.clone();
        // Another component, as far as the ids of its records say.
        back.lives[RETURNS.0].0 += 1;
        back.in_graph.insert(RETURNS);
        let mut back = back.in_a_new_process(with, 0);
        assert_eq!(back.flow.born(RETURNS), Ok(0));
        assert_eq!(
            (back.state(RETURNS).epoch, back.state(RETURNS).made),
            (2, 0)
        );
        back.comes_up();
        back.pushes(RETURNS);
        back.stores_all();
        assert_eq!(back.state(RETURNS).epoch, 3);
        assert!(!back.disk().epochs.contains_key(&RETURNS));
    }
}

#[test]
fn g6_a_reader_whose_inputs_changed_while_the_process_was_down_begins_again() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        assert_eq!(old.adds(&[4], false), RETURNS);
        assert_eq!(old.adds(&[4], false), AUDIT);
        old.begins(RETURNS);
        old.builds(AUDIT);
        old.pushes(ORDERS);
        old.pushes(ORDERS);
        assert_eq!(old.finishes(BIG_ORDERS).len(), 2);
        old.pushes(RETURNS);
        old.stores_all();
        let to_email = (BIG_ORDERS, EMAIL);
        // One input more, another one, and none at all.
        let cases: [&[(ComponentId, ComponentId)]; 3] = [
            &[(ORDERS, BIG_ORDERS), (RETURNS, BIG_ORDERS), to_email],
            &[(RETURNS, BIG_ORDERS), to_email],
            &[to_email],
        ];
        for connections in cases {
            let mut new = old.in_a_new_process(changed(&old.graph(), connections, &[]), 0);
            let state = new.state(BIG_ORDERS);
            assert_eq!((state.epoch, state.steps), (2, 0), "{connections:?}");
            // The first write has the new epoch, and the next object does not begin it once more.
            assert_eq!(new.disk().components[&BIG_ORDERS].epoch, 2);
            assert_eq!(new.state(EMAIL).epoch, 1);
            new.comes_up();
            assert_eq!(new.state(BIG_ORDERS).epoch, 2);
            // B7: its reader lost its place.
            assert_eq!(new.state(EMAIL).epoch, 2);
            assert_eq!((new.state(ORDERS).epoch, new.state(ORDERS).made), (1, 2));
            if connections.len() > 1 {
                new.pushes(RETURNS);
                assert_eq!(new.finishes(BIG_ORDERS), [(RETURNS, 2)]);
            } else {
                new.pushes(BIG_ORDERS);
            }
            assert_eq!(new.finishes(EMAIL), [(BIG_ORDERS, 1)]);
        }
        // A source that sent gets an input: what it took from the outside stays.
        let source = [(ORDERS, BIG_ORDERS), to_email, (ORDERS, RETURNS)];
        let new = old.in_a_new_process(changed(&old.graph(), &source, &[]), 0);
        assert_eq!((new.state(RETURNS).epoch, new.state(RETURNS).made), (2, 1));
        // `audit` never ran, so there is nothing that it could go on with.
        let never_ran = [(ORDERS, BIG_ORDERS), to_email, (ORDERS, AUDIT)];
        let mut new = old.in_a_new_process(changed(&old.graph(), &never_ran, &[]), 0);
        assert_eq!(
            (new.state(AUDIT).epoch, new.state(AUDIT).phase),
            (1, Phase::New)
        );
        new.comes_up();
        assert_eq!(new.state(AUDIT).epoch, 1);
        for c in [ORDERS, BIG_ORDERS, EMAIL] {
            assert_eq!(new.state(c).epoch, 1);
        }
    }
}

/// The stored buffers are the OUT ports of before. One that went has the next number.
#[test]
fn g6_a_component_whose_out_ports_changed_while_the_process_was_down_begins_again() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        assert_eq!(old.adds(&[4, 4], false), RETURNS);
        old.begins(RETURNS);
        old.pushes(RETURNS);
        old.pushes(ORDERS);
        old.pushes(ORDERS);
        assert_eq!(old.finishes(BIG_ORDERS).len(), 2);
        old.stores_all();
        let with = |ports: [&[usize]; 4]| {
            let definitions = ports.map(definition).to_vec();
            Graph::new(definitions, old.graph().connections()).expect("a graph")
        };
        let cases: [(_, [&[usize]; 4], _); 3] = [
            (ORDERS, [&[4, 4], &[4], &[], &[4, 4]], [2, 2, 2, 1]),
            (EMAIL, [&[4], &[4], &[4], &[4, 4]], [1, 1, 2, 1]),
            (RETURNS, [&[4], &[4], &[], &[4]], [1, 1, 1, 2]),
        ];
        for (c, ports, epochs) in cases {
            let logging = old.flow.flow().log().logging().clone();
            let graph = with(ports);
            let flow =
                core::GraphFlow::logged(graph.clone(), logging, old.disk(), 0, &old.in_graph);
            let write = flow.expect("a whole graph").next_write();
            let write = write.expect("the first write");
            assert_eq!(write.removed_components, [(c, 1)]);
            let mut new = old.in_a_new_process(graph, 0);
            // The first write has it: the new epoch, and a buffer for each port that is there now.
            assert_eq!(new.disk().components[&c].epoch, 2);
            assert!(!new.disk().epochs.contains_key(&c));
            let buffers = new.disk().buffers.iter();
            let buffers = buffers.filter(|(port, _)| port.component == c);
            let buffers: Vec<_> = buffers
                .map(|(port, it)| (port.port, it.records.len()))
                .collect();
            let empty: Vec<_> = (0..ports[c.0].len()).map(|port| (port, 0)).collect();
            assert_eq!(buffers, empty);
            new.comes_up();
            // B7: its readers restart completely, and so do theirs. Nobody else does.
            let all = [ORDERS, BIG_ORDERS, EMAIL, RETURNS];
            assert_eq!(all.map(|c| new.state(c).epoch), epochs, "{c:?}");
            new.pushes(ORDERS);
            assert_eq!(new.finishes(BIG_ORDERS).len(), 1);
        }
    }
}

/// While the process is down `audit` leaves, `rush-orders` comes, and `email`
/// reads `returns` too. `audit` has its place still, or gives it to the new
/// component as the graph has it, and gets the next number.
#[test]
fn lg3_lg4_lg5_g6_one_leaves_one_comes_and_one_reads_another_while_the_process_is_down() {
    for ahead in AHEAD {
        let mut old = Host::chain(ahead);
        assert_eq!(old.adds(&[4], false), RETURNS);
        assert_eq!(old.adds(&[], true), AUDIT);
        old.connects(BIG_ORDERS, AUDIT);
        old.connects(RETURNS, AUDIT);
        old.begins(RETURNS);
        old.begins(AUDIT);
        old.pushes(ORDERS);
        old.pushes(RETURNS);
        assert_eq!(old.finishes(BIG_ORDERS), [(ORDERS, 1)]);
        assert_eq!(old.finishes(AUDIT).len(), 2);
        old.pushes(ORDERS);
        old.stores_all();
        for keeps_its_place in [true, false] {
            let (audit, rush_orders) = if keeps_its_place {
                (AUDIT, ComponentId(5))
            } else {
                (ComponentId(5), AUDIT)
            };
            let mut host = old.clone();
            let connections = [
                (ORDERS, BIG_ORDERS),
                (BIG_ORDERS, EMAIL),
                (RETURNS, EMAIL),
                (BIG_ORDERS, rush_orders),
            ];
            let mut graph = changed(&old.graph(), &connections, &[&[]]);
            if !keeps_its_place {
                let five: Vec<_> = graph.components().map(|(_, d)| d.clone()).take(5).collect();
                graph = Graph::new(five, graph.connections()).expect("a graph");
                host = host.with_another_number(AUDIT, audit);
            }
            host.in_graph.remove(&audit);
            host.in_graph.insert(rush_orders);
            let mut new = host.in_a_new_process(graph, 0);
            new.comes_up();
            if keeps_its_place {
                assert_eq!(new.tries_to_forget(audit), Ok(()));
            }
            let epochs: Vec<u64> = [ORDERS, BIG_ORDERS, RETURNS, EMAIL, rush_orders]
                .iter()
                .map(|c| new.state(*c).epoch)
                .collect();
            assert_eq!(epochs, [1, 1, 1, 2, 1]);
            // `big-orders` goes on in the middle of what it had.
            assert_eq!(new.finishes(BIG_ORDERS), [(ORDERS, 2)]);
            assert_eq!(new.finishes(rush_orders), [(BIG_ORDERS, 2)]);
            assert_eq!(new.finishes(EMAIL), [(BIG_ORDERS, 2)]);
            new.pushes(RETURNS);
            assert_eq!(new.finishes(EMAIL), [(RETURNS, 2)]);
            new.stores_all();
            assert!(!new.disk().components.contains_key(&audit));
            // Where it has its place still, it began again without its inputs before it left.
            let epoch = 1 + u64::from(keeps_its_place);
            assert_eq!(new.disk().epochs[&audit], epoch);
            assert!(new.disk().readings.keys().all(|k| k.reader != audit));
        }
    }
}

impl Host {
    /// The caller gives a component that sends nothing another number when it reads its store.
    fn with_another_number(&self, old: ComponentId, new: ComponentId) -> Self {
        let mut host = self.clone();
        let id = |c: ComponentId| if c == old { new } else { c };
        let mut stored = self.disk().clone();
        let components = std::mem::take(&mut stored.components);
        stored.components = components.into_iter().map(|(c, x)| (id(c), x)).collect();
        let readings = std::mem::take(&mut stored.readings);
        let moved = |(k, x): (Connection, _)| {
            let reader = id(k.reader);
            (Connection { reader, ..k }, x)
        };
        stored.readings = readings.into_iter().map(moved).collect();
        host.flow.has_the_store(MemoryStore::with(stored));
        host.stored = host
            .stored
            .into_iter()
            .map(|(c, far)| (id(ComponentId(c)).0, far))
            .collect();
        host.lives.push(self.lives[old.0]);
        host.lives[old.0] = (1, 0);
        host
    }
}

// ---- A new process is a crash

/// A script goes on in the flow that crashed and in the one of a new process,
/// from any moment of a graph whose components and connections come and go.
#[test]
fn l4_lg3_lg4_lg5_a_new_process_is_a_crash_in_random_scripts_of_a_graph_that_changes() {
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    let (times, first) = campaign();
    for seed in 0..30 * times {
        let mut random = Random::new((first << 32) + seed);
        let mut host = Host::nothing(random.one_of(&[0, 0, 1, 2, 4]));
        host.copies = false;
        for _ in 0..300 {
            host.any_step(&mut random);
            if !random.percent(5) || host.places().is_empty() {
                continue;
            }
            let mut old = host.clone();
            let moment = match random.below(3) {
                0 if !old.line.is_empty() => {
                    old.stores_without_an_answer();
                    "between a write and its answer"
                }
                1 => {
                    old.flow.fails_next();
                    if old.line.is_empty() {
                        let c = random.one_of(&old.places());
                        old.any_data(c);
                    } else {
                        let _ = old.does(GraphFlow::store);
                    }
                    if !old.flow.flow().log().has_failed() {
                        continue;
                    }
                    if old.flow.flow().is_in_an_action() {
                        "in the middle of an action"
                    } else {
                        "at a write that fails"
                    }
                }
                _ => "after a step",
            };
            if old.the_store_has_one_that_left() {
                *counts.entry("the place has another component").or_default() += 1;
                continue;
            }
            *counts.entry(moment).or_default() += 1;
            old.the_rest_is_the_same(&mut random, &mut counts);
        }
    }
    let all = [
        "between a write and its answer",
        "in the middle of an action",
        "at a write that fails",
        "after a step",
        "the place has another component",
        "an erase that was open",
        "a component is released once more",
        "one had not begun",
        "one that had not begun left",
        "a step in a new process",
    ];
    let left: Vec<_> = all
        .iter()
        .filter(|name| !counts.contains_key(*name))
        .collect();
    assert!(left.is_empty(), "no script reached {left:?}: {counts:?}");
}

impl Host {
    /// The store has data of a component whose place another one has now: number 6 of the list.
    fn the_store_has_one_that_left(&self) -> bool {
        let places = self.places();
        let mut stored = self.disk().components.keys().filter(|c| places.contains(c));
        stored.any(|c| {
            self.stored
                .get(&c.0)
                .is_some_and(|far| far.0 != self.lives[c.0].0)
        })
    }

    fn the_rest_is_the_same(&self, random: &mut Random, counts: &mut BTreeMap<&str, u64>) {
        let mut crashed = self.clone();
        crashed.crashes();
        let mut new = self.in_a_new_process(self.graph(), self.now());
        // Number 5: the erases that were open.
        for c in crashed.places() {
            let was_erased = Twin::kept_in(&new.flow, c) && !Twin::kept_in(&crashed.flow, c);
            if !was_erased {
                continue;
            }
            if self.in_graph.contains(&c) {
                for host in [&mut crashed, &mut new] {
                    assert_eq!(host.reports(c, GONE), Due::Nothing);
                    host.stores_all();
                    assert_eq!(host.reports(c, Self::at_rest(None)), Due::Nothing);
                    host.stores_all();
                }
                *counts.entry("an erase that was open").or_default() += 1;
            } else {
                // The crashed flow may have released it, and the new one does it once more.
                for host in [&mut crashed, &mut new] {
                    assert_eq!(host.reports(c, GONE), Due::Nothing);
                    host.stores_all();
                }
                *counts
                    .entry("a component is released once more")
                    .or_default() += 1;
            }
        }
        let mut twice = random.clone();
        let has_not_begun = |c: &ComponentId| {
            let born = crashed.flow.born(*c).unwrap_or_default();
            born != 0 && !Twin::kept_in(&crashed.flow, *c)
        };
        let not_begun: Vec<_> = crashed.places().into_iter().filter(has_not_begun).collect();
        if !not_begun.is_empty() {
            *counts.entry("one had not begun").or_default() += 1;
        }
        let mut made = Twin::new((), crashed.flow.flow()).made;
        for _ in 0..40 {
            // Number 3: every change that the store had is answered, as soon as the flow takes it.
            for (c, made) in made
                .iter()
                .enumerate()
                .map(|(c, made)| (ComponentId(c), made))
            {
                let accepted = |host: &Self| host.flow.flow().log().accepted(c);
                while accepted(&crashed).is_some_and(|accepted| accepted < *made)
                    && crashed.does(|flow| flow.accept(c)).is_ok()
                {}
            }
            let twin = Twin {
                new: new.flow.clone(),
                made: made.clone(),
            };
            twin.is_the_same(&crashed.flow)
                .unwrap_or_else(|wrong| panic!("{wrong}"));
            let step = crashed.any_step(random);
            let other = new.any_step(&mut twice);
            // Number 7: it left before it began again.
            let has_left = |c: &ComponentId| {
                let is_another = new.lives[c.0].0 != crashed.lives[c.0].0;
                crashed.flow.born(*c) == Ok(0) || !new.places().contains(c) || is_another
            };
            if not_begun.iter().any(has_left) {
                *counts.entry("one that had not begun left").or_default() += 1;
                return;
            }
            assert_eq!(other, step);
            let places = crashed.places();
            for (c, made) in made.iter_mut().enumerate() {
                let is_there = places.contains(&ComponentId(c));
                if !is_there || crashed.lives[c].0 != self.lives[c].0 {
                    // The source has left.
                    *made = 0;
                }
            }
            *counts.entry("a step in a new process").or_default() += 1;
        }
    }
}
