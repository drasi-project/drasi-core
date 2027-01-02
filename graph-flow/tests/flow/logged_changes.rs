// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A logged graph whose components and connections come and go while data
//! flows, and whose process ends at any moment (LG2 to LG5, C9). The name of a
//! test begins with its rule.
//!
//! After every step of [`Host`] each property of the models that says
//! something of one state is checked, and that the store with the line of writes has the
//! graph as it is. Then a copy of the graph crashes there, and has to be as the
//! store had it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroUsize;

use drasi_graph_flow as core;
use drasi_graph_flow::{
    Buffer, ComponentId, ComponentState, Connection, Due, FlowError, Graph, GraphError, Joint,
    Lifecycle, Logged, Logging, Object, Output, Phase, Place, PortId, Report, ReportFault, Stored,
    StoredComponent, StoredReading, Switch,
};

use crate::model_run::Payload;
use crate::properties::{Around, Ghost, JointSeen, Says, Seen, LOGGED, LOGGED_WITH_STATES, SHARED};
use crate::random_scripts::Random;
use crate::states::{definition, from, ABORT, DRAIN};
use crate::store::{store_next, GraphFlow, KeptLog, MemoryStore};
use crate::view::{Disk, Outside, Shape, View};
use crate::watch::act;

type Stores = Stored<Payload>;

/// `orders` and `returns` are sources. `big-orders` reads `orders`, and sends to `email` and `audit`.
pub(crate) const ORDERS: ComponentId = ComponentId(0);
pub(crate) const BIG_ORDERS: ComponentId = ComponentId(1);
pub(crate) const EMAIL: ComponentId = ComponentId(2);
pub(crate) const RETURNS: ComponentId = ComponentId(3);
pub(crate) const AUDIT: ComponentId = ComponentId(4);

pub(crate) const GONE: Report = Report {
    lifecycle: Lifecycle::NotInGraph,
    object: None,
};

/// What tells one component of a place from another: how many had the place
/// before, and how often the present one was added (LG3).
pub(crate) type Life = (u64, u64);

/// What a crash must give back: the use of the place, the epoch, the steps and the changes made.
pub(crate) type Far = BTreeMap<usize, (u64, u64, u64, u64)>;

/// A logged graph that is made step by step, with the plumbing that the test plays.
#[derive(Clone, Debug)]
pub(crate) struct Host {
    pub(crate) flow: GraphFlow<Payload, Logged<Payload>>,
    objects: u64,
    pub(crate) in_graph: BTreeSet<ComponentId>,
    pub(crate) lives: Vec<Life>,
    /// Who sent the record of a step: (component, epoch, step).
    sent: BTreeMap<(usize, u64, u64), Life>,
    /// C9: whose record each id was that the store ever had.
    ids: BTreeMap<(PortId, u64, u64), Life>,
    /// How far the graph was at the last write that the store has, and at each one on the line.
    pub(crate) stored: Far,
    pub(crate) line: VecDeque<Far>,
    pub(crate) writes: u64,
    /// The definition has dropped something, and no write came after it.
    pub(crate) dropped: bool,
    /// A copy that has crashed does not crash again.
    pub(crate) copies: bool,
}

impl Host {
    pub(crate) fn nothing(ahead: usize) -> Self {
        let graph = Graph::new(Vec::new(), []).expect("a graph of nothing");
        let logging = Logging {
            ahead,
            reactions: BTreeSet::new(),
        };
        let flow = GraphFlow::logged(graph, logging, MemoryStore::default());
        let mut host = Self {
            flow: flow.expect("a logged graph"),
            objects: 0,
            in_graph: BTreeSet::new(),
            lives: Vec::new(),
            sent: BTreeMap::new(),
            ids: BTreeMap::new(),
            stored: Far::new(),
            line: VecDeque::new(),
            writes: 1,
            dropped: false,
            copies: true,
        };
        host.looks();
        host
    }

    /// `orders`, `big-orders` and `email`, added to a graph of nothing. All run.
    pub(crate) fn chain(ahead: usize) -> Self {
        let mut host = Self::nothing(ahead);
        assert_eq!(host.adds(&[4], false), ORDERS);
        assert_eq!(host.adds(&[4], false), BIG_ORDERS);
        assert_eq!(host.adds(&[], true), EMAIL);
        host.connects(ORDERS, BIG_ORDERS);
        host.connects(BIG_ORDERS, EMAIL);
        for c in [ORDERS, BIG_ORDERS, EMAIL] {
            host.begins(c);
        }
        host
    }

    // ---- What the definition does

    pub(crate) fn tries_to_add(
        &mut self,
        ports: &[usize],
        is_reaction: bool,
    ) -> Result<ComponentId, GraphError> {
        let answer = self.flow.add_component(definition(ports), is_reaction);
        if let Ok(c) = answer {
            if self.lives.len() == c.0 {
                self.lives.push((0, 0));
            }
            self.lives[c.0] = (self.lives[c.0].0 + 1, 0);
        }
        self.looks();
        answer
    }

    pub(crate) fn adds(&mut self, ports: &[usize], is_reaction: bool) -> ComponentId {
        let answer = self.tries_to_add(ports, is_reaction);
        answer.expect("a component is added")
    }

    pub(crate) fn tries_to_forget(&mut self, c: ComponentId) -> Result<(), GraphError> {
        let answer = self.flow.remove_component(c);
        if answer.is_ok() {
            self.in_graph.remove(&c);
        }
        self.dropped |= answer.is_ok();
        self.looks();
        answer
    }

    /// For the data it is another component in the same place from then on.
    pub(crate) fn tries_to_change(
        &mut self,
        c: ComponentId,
        change: core::Change,
    ) -> Result<(), GraphError> {
        let answer = self.flow.change_component(c, change);
        if answer.is_ok() {
            self.lives[c.0] = (self.lives[c.0].0 + 1, 0);
        }
        self.dropped |= answer.is_ok();
        self.looks();
        answer
    }

    pub(crate) fn tries_to_connect(&mut self, k: Connection) -> Result<(), GraphError> {
        let answer = self.flow.add_connection(k);
        self.looks();
        answer
    }

    pub(crate) fn connects(&mut self, sender: ComponentId, reader: ComponentId) {
        let answer = self.tries_to_connect(from(sender, reader));
        answer.expect("a connection is added");
    }

    pub(crate) fn tries_to_disconnect(&mut self, k: Connection) -> Result<(), GraphError> {
        let answer = self.flow.remove_connection(k);
        self.dropped |= answer.is_ok();
        self.looks();
        answer
    }

    // ---- What the graph does with a component

    pub(crate) fn hears(&mut self, c: ComponentId, report: Report) -> Result<Due, FlowError> {
        let before = self.lifecycle(c);
        let answer = self.flow.changed(c, report);
        if answer.is_ok() {
            let comes = before == Lifecycle::NotInGraph && report != GONE;
            self.lives[c.0].1 += u64::from(comes);
        }
        self.looks();
        answer
    }

    /// Reports again after each step of the store that the flow waits for.
    pub(crate) fn reports(&mut self, c: ComponentId, report: Report) -> Due {
        if report == GONE {
            self.in_graph.remove(&c);
        } else {
            self.in_graph.insert(c);
        }
        loop {
            match self.hears(c, report) {
                Err(error) if error.waits_for_the_store() => self.stores(),
                answer => return answer.expect("a report that can be"),
            }
        }
    }

    pub(crate) fn at_rest(object: Option<Object>) -> Report {
        Report {
            lifecycle: Lifecycle::AtRest,
            object,
        }
    }

    pub(crate) fn next_object(&mut self) -> Object {
        self.objects += 1;
        Object {
            number: self.objects,
            keeps_data: false,
        }
    }

    pub(crate) fn builds(&mut self, c: ComponentId) {
        let object = self.next_object();
        assert_eq!(self.reports(c, Self::at_rest(Some(object))), Due::Nothing);
    }

    pub(crate) fn goes(&mut self, c: ComponentId, lifecycle: Lifecycle) -> Due {
        let object = self.object(c);
        self.reports(c, Report { lifecycle, object })
    }

    /// The component is built and started, and loads when it has no data.
    pub(crate) fn begins(&mut self, c: ComponentId) {
        self.builds(c);
        assert_eq!(self.goes(c, Lifecycle::Running), Due::Nothing);
        self.loads(c);
    }

    pub(crate) fn loads(&mut self, c: ComponentId) {
        if self.state(c).phase == Phase::New {
            self.waits(|flow| flow.open_streams(c));
            self.waits(|flow| flow.finish_load(c));
        }
    }

    pub(crate) fn loses_its_object(&mut self, c: ComponentId) {
        assert_eq!(self.goes(c, ABORT), Due::StopMayReturn);
        assert_eq!(self.goes(c, Lifecycle::AtRest), Due::Nothing);
        assert_eq!(self.reports(c, Self::at_rest(None)), Due::Nothing);
    }

    /// LG3: the component is erased through the line.
    pub(crate) fn leaves(&mut self, c: ComponentId) {
        self.loses_its_object(c);
        assert_eq!(self.reports(c, GONE), Due::Nothing);
    }

    // ---- The data

    pub(crate) fn does<R>(
        &mut self,
        action: impl FnOnce(&mut GraphFlow<Payload, Logged<Payload>>) -> Result<R, FlowError>,
    ) -> Result<R, FlowError> {
        let answer = action(&mut self.flow);
        self.looks();
        answer
    }

    pub(crate) fn waits<R>(
        &mut self,
        action: impl Fn(&mut GraphFlow<Payload, Logged<Payload>>) -> Result<R, FlowError>,
    ) -> R {
        loop {
            match self.does(&action) {
                Err(error) if error.waits_for_the_store() => self.stores(),
                answer => return answer.expect("the action happens"),
            }
        }
    }

    /// What the component sends in its next step.
    pub(crate) fn sends(&mut self, c: ComponentId) -> Vec<Output<Payload>> {
        let (epoch, step) = (self.state(c).epoch, self.state(c).steps + 1);
        self.sent.insert((c.0, epoch, step), self.lives[c.0]);
        let ports = self.flow.flow().graph().ports();
        ports
            .filter(|port| port.component == c)
            .map(|port| Output {
                port: port.port,
                payload: (c.0, port.port, epoch, step),
            })
            .collect()
    }

    pub(crate) fn pushes(&mut self, source: ComponentId) {
        let time = self.state(source).made + 1;
        let sent = self.sends(source);
        self.waits(|flow| flow.create(source, time, sent.clone()));
    }

    /// The component processes all that it can get. Returns the steps of its senders that it got.
    pub(crate) fn finishes(&mut self, c: ComponentId) -> Vec<(ComponentId, u64)> {
        let mut got = Vec::new();
        self.stores_all();
        while let Some(next) = self.flow.flow().next_to_take(c) {
            let ticket = self.does(|flow| flow.take(next)).expect("a record");
            let record = self.flow.flow().next_record(c).expect("a record").record;
            got.push((next.from.component, record.step));
            let sent = self.sends(c);
            self.waits(|flow| flow.process(ticket, sent.clone()));
            self.stores_all();
        }
        got
    }

    // ---- The store

    pub(crate) fn stores(&mut self) {
        self.does(GraphFlow::store).expect("the store takes it");
    }

    pub(crate) fn stores_all(&mut self) {
        while self.flow.flow().log().line().len() > 0 {
            self.stores();
        }
    }

    /// The store has the next write, and the flow never hears of it. Only a crash goes on.
    pub(crate) fn stores_without_an_answer(&mut self) {
        self.flow.store_without_an_answer();
        self.stored = self.line.pop_front().expect("a step on the line");
    }

    /// The process ends and starts again.
    pub(crate) fn crashes(&mut self) {
        let disk = self.disk().clone();
        let answer = self.flow.crash(&self.in_graph);
        answer.expect("a crash");
        self.is_as_stored(&disk);
        self.has_begun();
    }

    /// The process that has the new flow, or the one that crashed, looks at it for the first time.
    pub(crate) fn has_begun(&mut self) {
        self.line.clear();
        self.writes = self.writes_so_far() - 1;
        self.dropped = false;
        self.looks();
    }

    /// After a crash the graph builds and starts all that it has, and the
    /// flow has released what left. Then the data goes on.
    pub(crate) fn comes_up(&mut self) {
        for c in self.places() {
            if !self.in_graph.contains(&c) {
                assert_eq!(self.reports(c, GONE), Due::Nothing);
            } else if self.object(c).is_none() {
                self.builds(c);
                assert_eq!(self.goes(c, Lifecycle::Running), Due::Nothing);
            }
        }
        assert_eq!(self.flow.behind().count(), 0);
        self.up_again();
    }

    /// B2, B6: whoever has no data loads it, and a reader that lost its place begins again. Senders go first.
    pub(crate) fn up_again(&mut self) {
        for _ in 0..self.places().len() {
            for c in self.places() {
                if self.lifecycle(c) != Lifecycle::Running {
                    continue;
                }
                let _ = self.waits_or_not(|flow| flow.restart(c));
                if self.waits_or_not(|flow| flow.open_streams(c)) {
                    self.waits(|flow| flow.finish_load(c));
                }
            }
        }
    }

    pub(crate) fn waits_or_not(
        &mut self,
        action: impl Fn(&mut GraphFlow<Payload, Logged<Payload>>) -> Result<(), FlowError>,
    ) -> bool {
        self.stores_all();
        self.does(action).is_ok()
    }

    // ---- The questions

    pub(crate) fn places(&self) -> Vec<ComponentId> {
        let components = self.flow.flow().graph().components();
        components.map(|(c, _)| c).collect()
    }

    pub(crate) fn joint(&self, c: ComponentId) -> Joint {
        self.flow.joint(c).copied().unwrap_or(Joint {
            lifecycle: Lifecycle::NotInGraph,
            on: false,
            object: None,
            fresh: false,
            failed_for_its_error: false,
            removed: false,
            paused: false,
        })
    }

    pub(crate) fn lifecycle(&self, c: ComponentId) -> Lifecycle {
        self.joint(c).lifecycle
    }

    pub(crate) fn object(&self, c: ComponentId) -> Option<Object> {
        self.joint(c).object.map(|number| Object {
            number,
            keeps_data: false,
        })
    }

    pub(crate) fn state(&self, c: ComponentId) -> &ComponentState {
        &self.flow.flow().world().components[c.0]
    }

    pub(crate) fn disk(&self) -> &Stores {
        self.flow.flow().log().store().stored()
    }

    pub(crate) fn place(&self, k: Connection) -> Option<Place> {
        let flow = self.flow.flow();
        let at = flow.graph().connections().position(|other| other == k)?;
        Some(flow.world().readings[at].place)
    }

    pub(crate) fn writes_so_far(&self) -> u64 {
        let log = self.flow.flow().log();
        let line = log.line().len() as u64;
        log.store().writes() + line
    }

    // ---- What must hold after every step

    pub(crate) fn far(&self) -> Far {
        let far = |c: ComponentId| {
            let state = self.state(c);
            (self.lives[c.0].0, state.epoch, state.steps, state.made)
        };
        self.places().into_iter().map(|c| (c.0, far(c))).collect()
    }

    /// L4: each component is as at the last stored write. One that the store
    /// has nothing of is as at first. LG3: one of which the store has data that
    /// was made from other inputs begins again.
    pub(crate) fn is_as_stored(&self, disk: &Stores) {
        for (c, (used, epoch, steps, made)) in self.far() {
            match self.stored.get(&c).filter(|far| far.0 == used) {
                Some(far) if self.has_data_of_other_inputs(disk, ComponentId(c)) => {
                    assert_eq!((epoch, steps, made), (far.1 + 1, 0, far.3), "component {c}");
                }
                Some(far) => assert_eq!(*far, (used, epoch, steps, made), "component {c}"),
                None => assert_eq!((steps, made), (0, 0), "component {c}"),
            }
        }
    }

    pub(crate) fn has_data_of_other_inputs(&self, disk: &Stores, c: ComponentId) -> bool {
        let Some(row) = disk.components.get(&c) else {
            return false;
        };
        let of_it = || disk.readings.iter().filter(|(k, _)| k.reader == c);
        let there: BTreeSet<Connection> = of_it().map(|(k, _)| *k).collect();
        let connections = self.flow.flow().graph().connections();
        let now: BTreeSet<Connection> = connections.filter(|k| k.reader == c).collect();
        let holds = of_it().any(|(_, r)| r.place != Place::None || r.in_error);
        let loaded = !there.is_empty() && row.phase == Phase::Ready;
        there != now && (row.steps > 0 || holds || loaded)
    }

    pub(crate) fn looks(&mut self) {
        let log = self.flow.flow().log();
        if log.has_failed() || log.store().is_to_fail() {
            // The process ends here, and what the store has not is gone.
            return;
        }
        let now = self.writes_so_far();
        for _ in self.writes..now {
            let far = self.far();
            self.line.push_back(far);
            self.dropped = false;
        }
        self.writes = now;
        while self.line.len() > self.flow.flow().log().line().len() {
            self.stored = self.line.pop_front().expect("a step on the line");
        }
        self.no_id_comes_twice();
        self.the_store_has_every_step();
        self.the_properties_hold();
        if self.copies {
            let mut copy = self.clone();
            copy.copies = false;
            if !copy.line.is_empty() {
                // The process can end between a write and its answer too.
                let mut written = copy.clone();
                written.stores_without_an_answer();
                written.crashes();
            }
            copy.crashes();
        }
    }

    /// C9.
    pub(crate) fn no_id_comes_twice(&mut self) {
        let stored = self.flow.flow().log().store().stored();
        for (port, buffer) in &stored.buffers {
            for record in &buffer.records {
                let life = self.sent[&(port.component.0, record.epoch, record.step)];
                let id = (*port, record.epoch, record.number);
                let first = *self.ids.entry(id).or_insert(life);
                assert_eq!(first, life, "{id:?} is of two components");
            }
        }
    }

    /// L1: what the store has and the line together are the graph as it is, and
    /// what they do not have is as at first.
    pub(crate) fn the_store_has_every_step(&self) {
        let flow = self.flow.flow();
        let (graph, world) = (flow.graph(), flow.world());
        let mut all = self.disk().clone();
        for write in flow.log().line() {
            all.apply(write);
        }
        if !self.dropped {
            let places = self.places();
            assert!(all.components.keys().all(|c| places.contains(c)));
            assert!(all.parts.keys().all(|c| places.contains(c)));
            assert!(all.buffers.keys().all(|p| graph.ports().any(|q| q == *p)));
            let connected = |k: &Connection| graph.connections().any(|j| j == *k);
            assert!(all.readings.keys().all(connected));
        }
        for c in self.places() {
            let state = self.state(c);
            let used_by_a_former = self.dropped && self.lives[c.0].0 > 1;
            match all.components.get(&c) {
                Some(row) if !used_by_a_former => assert_eq!(
                    (row.epoch, row.steps, row.made, row.switch, row.passed),
                    (
                        state.epoch,
                        state.steps,
                        state.made,
                        state.switch,
                        state.passed
                    )
                ),
                Some(_) => {}
                None => {
                    assert_eq!((state.steps, state.made), (0, 0));
                    assert_eq!(state.switch, Switch::Off);
                    let epoch = all.epochs.get(&c).copied().unwrap_or_default();
                    assert_eq!(state.epoch, epoch);
                }
            }
        }
        if self.dropped {
            return;
        }
        for (port, buffer) in graph.ports().zip(&world.buffers) {
            match all.buffers.get(&port) {
                Some(stored) => assert_eq!(stored, buffer),
                None => assert_eq!((buffer.base, buffer.records.len()), (0, 0)),
            }
        }
        for (k, reading) in graph.connections().zip(&world.readings) {
            let loads = self.state(k.reader).phase == Phase::Loading;
            match all.readings.get(&k) {
                Some(row) if !loads => assert_eq!(
                    (row.place, row.in_error, row.done),
                    (reading.place, reading.in_error, reading.done)
                ),
                None if !loads => {
                    assert_eq!((reading.place, reading.in_error), (Place::None, false));
                }
                _ => {}
            }
        }
    }

    /// The properties of `lcg.qnt` and `graph_flow_logged.qnt` that say something of one state.
    /// What the models note of a step for others is empty here.
    pub(crate) fn the_properties_hold(&self) {
        let flow = self.flow.flow();
        let shape = Shape::of(flow.graph());
        let joints: Vec<Joint> = (0..shape.n).map(|c| self.joint(ComponentId(c))).collect();
        let reports: Vec<Report> = (0..shape.n)
            .map(|c| Report {
                lifecycle: joints[c].lifecycle,
                object: self.object(ComponentId(c)),
            })
            .collect();
        let components = &flow.world().components;
        let outside = Outside {
            changes: components.iter().map(|state| state.made).collect(),
            ..Outside::default()
        };
        let ghost = Ghost {
            cover: flow.world().readings.iter().map(|r| r.done).collect(),
            ..Ghost::default()
        };
        let log = flow.log();
        let disk = self.whole_disk(&shape);
        // The flow itself, on a copy.
        let asks = |action, at| {
            let copy = &mut flow.clone();
            act(copy, &shape, &outside, (action, at, 0)).map(|_| ())
        };
        let seen = Seen {
            v: View::new(&shape, &outside, flow.world()),
            ghost: &ghost,
            log: Some((&disk, log)),
            asks: &asks,
        };
        let born: Vec<u64> = (0..shape.n)
            .map(|c| self.flow.born(ComponentId(c)).unwrap_or_default())
            .collect();
        let around = Around {
            before: reports.iter().map(|report| report.lifecycle).collect(),
            had_object: reports.iter().map(|r| r.object.is_some()).collect(),
            reports,
            switch_then: components.iter().map(|state| state.switch).collect(),
            on: joints.iter().map(|joint| joint.on).collect(),
            first_on: joints.iter().map(|joint| joint.on).collect(),
            stopped: vec![false; shape.n],
            in_step: self.flow.behind().next().is_none(),
            settled: Some(false),
            requests: None,
            faults: 0,
            retries: vec![0; shape.n],
            by_request: vec![false; shape.n],
            failed: vec![false; shape.n],
            early: BTreeSet::new(),
            built: vec![false; shape.n],
            commands: 0,
            crashes: 0,
            erasures: 1,
            went_on: BTreeSet::new(),
            says: vec![Says::default(); shape.n],
            at_pause: BTreeSet::new(),
            cut: vec![None; shape.connections.len()],
            owed: BTreeSet::new(),
            owed_all: BTreeSet::new(),
        };
        let joint = JointSeen {
            seen: &seen,
            joints: &joints,
            born: &born,
            around: &around,
        };
        // This one asks for a row of every component, and `the_store_has_every_step` says it of this graph.
        let own = "the_line_of_writes_holds_every_step_in_order";
        for (name, holds) in SHARED.iter().chain(LOGGED).filter(|(name, _)| *name != own) {
            assert!(holds(&seen), "{name}");
        }
        for (name, holds) in LOGGED_WITH_STATES {
            assert!(
                *name == "the_rules_of_the_log_hold" || holds(&joint),
                "{name}"
            );
        }
    }

    /// The model's `disk`, which has every place from the beginning.
    pub(crate) fn whole_disk(&self, shape: &Shape) -> Disk {
        let log = self.flow.flow().log();
        let stored = self.disk();
        let row = |c: usize| {
            let kept = stored.components.get(&ComponentId(c)).copied();
            kept.unwrap_or(StoredComponent {
                switch: Switch::Off,
                drain_at: 0,
                phase: if shape.is_source(c) {
                    Phase::Ready
                } else {
                    Phase::New
                },
                since: Some(0),
                epoch: stored.epochs.get(&ComponentId(c)).copied().unwrap_or(0),
                steps: 0,
                made: 0,
                passed: 0,
                lates: 0,
            })
        };
        let line = log.line().len();
        let rows: Vec<StoredComponent> = (0..shape.n).map(row).collect();
        let end = |port: &PortId| {
            let buffer: Option<&Buffer<Payload>> = stored.buffers.get(port);
            buffer.map_or(0, |b| b.base + b.records.len() as u64)
        };
        Disk {
            reactions: log.logging().reactions.iter().map(|c| c.0).collect(),
            ahead: log.logging().ahead,
            line,
            writes: KeptLog::store(&log).writes(),
            made: rows.iter().map(|row| row.made).collect(),
            epoch: rows.iter().map(|row| row.epoch).collect(),
            steps: rows.iter().map(|row| row.steps).collect(),
            phase: rows.iter().map(|row| row.phase).collect(),
            end: shape.ports.iter().map(end).collect(),
            accepted: (0..shape.n)
                .map(|c| log.accepted(ComponentId(c)).unwrap_or_default())
                .collect(),
        }
    }
}

pub(crate) const AHEAD: [usize; 2] = [0, 2];

fn too_early(c: ComponentId) -> FlowError {
    FlowError::ImpossibleReport {
        component: c,
        fault: ReportFault::AddedAgainTooEarly,
    }
}

// ---- LG5: the four changes

/// The host makes the graph from nothing, and data flows through it.
#[test]
fn lg5_a_logged_graph_grows_from_nothing_while_data_flows() {
    for ahead in AHEAD {
        let mut host = Host::chain(ahead);
        host.pushes(ORDERS);
        assert_eq!(host.finishes(BIG_ORDERS), [(ORDERS, 1)]);
        assert_eq!(host.adds(&[2], false), RETURNS);
        assert_eq!(host.adds(&[], true), AUDIT);
        host.connects(BIG_ORDERS, AUDIT);
        host.connects(RETURNS, AUDIT);
        host.begins(RETURNS);
        host.begins(AUDIT);
        for source in [ORDERS, RETURNS] {
            host.pushes(source);
        }
        assert_eq!(host.finishes(BIG_ORDERS), [(ORDERS, 2)]);
        let got: BTreeSet<_> = host.finishes(AUDIT).into_iter().collect();
        assert_eq!(got, BTreeSet::from([(RETURNS, 1), (BIG_ORDERS, 2)]));
        assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 1), (BIG_ORDERS, 2)]);
        host.does(|flow| flow.accept(RETURNS))
            .expect("it is stored");
    }
}

#[test]
fn lg5_a_change_of_the_graph_puts_no_write_on_the_line_and_needs_no_room_there() {
    let mut host = Host::chain(2);
    host.stores_all();
    host.pushes(ORDERS);
    host.pushes(ORDERS);
    // The line is full, and a write is out.
    assert!(host.flow.flow().log().write_is_out());
    let before = host.writes_so_far();
    let audit = host.adds(&[], true);
    host.connects(BIG_ORDERS, audit);
    let k = from(BIG_ORDERS, audit);
    assert_eq!(host.tries_to_disconnect(k), Ok(()));
    assert_eq!(host.tries_to_forget(audit), Ok(()));
    assert_eq!(host.writes_so_far(), before);
}

/// The store has nothing of a component before the first step of it that is stored.
#[test]
fn lg5_the_store_has_nothing_of_what_was_added_before_its_first_step() {
    for ahead in AHEAD {
        let mut host = Host::chain(ahead);
        let audit = host.adds(&[3], true);
        host.connects(BIG_ORDERS, audit);
        host.pushes(ORDERS);
        host.stores_all();
        let k = from(BIG_ORDERS, audit);
        let port = from(audit, EMAIL).from;
        assert!(!host.disk().components.contains_key(&audit));
        assert!(!host.disk().buffers.contains_key(&port));
        assert!(!host.disk().readings.contains_key(&k));
        host.crashes();
        host.stores_all();
        assert!(!host.disk().components.contains_key(&audit));
        assert!(!host.disk().readings.contains_key(&k));
        host.in_graph.insert(audit);
        host.comes_up();
        host.stores_all();
        assert_eq!(host.disk().components[&audit].epoch, 1);
        assert_eq!(host.disk().readings[&k].place, Place::Placed);
    }
}

/// L2: at zero a step and its write are one action, so no change of the graph sees the middle.
#[test]
fn l2_lg5_a_change_of_the_graph_waits_for_the_end_of_an_action() {
    type Changes = core::GraphFlow<Payload, Logged<Payload>>;
    let graph = Graph::new(vec![definition(&[1]), definition(&[])], []).expect("a graph");
    let mut store = MemoryStore::default();
    let flow = Changes::logged(
        graph,
        Logging::default(),
        store.stored(),
        0,
        &BTreeSet::new(),
    );
    let mut flow = flow.expect("a logged graph");
    let k = from(ComponentId(0), ComponentId(1));
    let refused = |flow: &mut Changes, answer: GraphError| {
        let before = flow.clone();
        let added = flow.add_component(definition(&[]), true);
        assert_eq!(added, Err(answer.clone()));
        assert_eq!(flow.remove_component(ComponentId(1)), Err(answer.clone()));
        assert_eq!(flow.add_connection(k), Err(answer.clone()));
        let change = core::Change {
            definition: definition(&[1]),
            ports_that_stay: [].into(),
            inputs: Vec::new(),
        };
        let changed = flow.change_component(ComponentId(1), change);
        assert_eq!(changed, Err(answer.clone()));
        assert_eq!(*flow, before);
        flow.clone_from(&before);
    };
    // The graph at first, and then the first object of `orders`.
    refused(&mut flow, GraphError::WaitsForTheStore);
    store_next(&mut flow, &mut store).expect("the store takes it");
    let object = Object {
        number: 1,
        keeps_data: false,
    };
    let built = flow.changed(ComponentId(0), Host::at_rest(Some(object)));
    assert_eq!(built, Ok(Due::Nothing));
    refused(&mut flow, GraphError::WaitsForTheStore);
    let write = flow.next_write().expect("the beginning of `orders`");
    refused(&mut flow, GraphError::WaitsForTheStore);
    let mut failed = flow.clone();
    failed.store_failed(write.number).expect("the answer");
    refused(&mut failed, GraphError::StoreFailed);
    assert!(store.write(&write));
    flow.store(write.number).expect("the store has it");
    flow.add_connection(k).expect("the action is over");
    let there = flow.remove_connection(k);
    assert_eq!(there, Ok(()));
}

// ---- LG2, LG3: another definition in the same place

fn port(component: ComponentId, port: usize) -> PortId {
    PortId { component, port }
}

fn reads(number: usize, reader: ComponentId) -> Connection {
    Connection {
        from: port(BIG_ORDERS, number),
        reader,
    }
}

/// `email` reads the port 0 of `big-orders`, and `audit` its port 1. `big-orders` has sent two
/// records, and `email` has one of them.
fn two_readers(ahead: usize) -> Host {
    let mut host = Host::nothing(ahead);
    for ports in [&[4][..], &[4, 4], &[], &[4], &[]] {
        host.adds(ports, ports.is_empty());
    }
    host.connects(ORDERS, BIG_ORDERS);
    for k in [reads(0, EMAIL), reads(1, AUDIT)] {
        assert_eq!(host.tries_to_connect(k), Ok(()));
    }
    for c in [ORDERS, BIG_ORDERS, EMAIL, RETURNS, AUDIT] {
        host.begins(c);
    }
    host.pushes(ORDERS);
    host.finishes(BIG_ORDERS);
    host.finishes(EMAIL);
    host.pushes(ORDERS);
    host.finishes(BIG_ORDERS);
    host
}

/// It reads `returns` too, and has a new port. The port of `email` has this number now, and the
/// one of `audit` goes.
fn change_to(number: usize) -> core::Change {
    core::Change {
        definition: definition(&[2, 3]),
        ports_that_stay: [(0, number)].into(),
        inputs: vec![port(ORDERS, 0), port(RETURNS, 0)],
    }
}

#[test]
fn lg3_an_erased_component_gets_another_definition() {
    for (ahead, number) in [(0, 0), (0, 1), (2, 0), (2, 1)] {
        let mut host = two_readers(ahead);
        let refused = |host: &mut Host, why| {
            let before = host.flow.clone();
            let answer = host.tries_to_change(BIG_ORDERS, change_to(number));
            assert_eq!(answer, Err(why));
            assert_eq!(host.flow, before);
        };
        refused(&mut host, GraphError::HasAnObject(BIG_ORDERS));
        host.loses_its_object(BIG_ORDERS);
        refused(&mut host, GraphError::IsNotErased(BIG_ORDERS));
        assert_eq!(host.reports(BIG_ORDERS, GONE), Due::Nothing);
        let of_audit = reads(1, AUDIT);
        refused(&mut host, GraphError::ReaderHasAnObject(of_audit));
        host.loses_its_object(AUDIT);
        refused(&mut host, GraphError::ReaderKeepsItsData(of_audit));
        assert_eq!(host.reports(AUDIT, GONE), Due::Nothing);

        let writes = host.writes_so_far();
        let answer = host.tries_to_change(BIG_ORDERS, change_to(number));
        assert_eq!(answer, Ok(()));
        assert_eq!(host.writes_so_far(), writes, "no write is for the change");
        // B7: `email` keeps its object, and is where nothing comes.
        assert_eq!(host.place(reads(number, EMAIL)), Some(Place::Lost));
        // The next write is a step of another component.
        host.pushes(RETURNS);
        host.stores_all();
        let disk = host.disk();
        assert!(!disk.components.contains_key(&BIG_ORDERS));
        assert!(disk.buffers.keys().all(|p| p.component != BIG_ORDERS));
        let kept = disk.readings.keys();
        let kept: Vec<_> = kept.filter(|k| k.from.component == BIG_ORDERS).collect();
        assert!(disk.readings.keys().all(|k| k.reader != BIG_ORDERS));
        assert_eq!(kept, [&reads(number, EMAIL)]);
        assert_eq!(disk.readings[&reads(number, EMAIL)].place, Place::Lost);

        host.begins(BIG_ORDERS);
        assert_eq!(host.state(BIG_ORDERS).epoch, 2);
        host.up_again();
        host.pushes(ORDERS);
        host.pushes(RETURNS);
        assert_eq!(host.finishes(BIG_ORDERS).len(), 2);
        assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 1), (BIG_ORDERS, 2)]);
    }
}

/// What the flow and the store have. Where a reader has no place, neither says how far it was.
fn all_of(
    host: &Host,
) -> (
    Graph,
    core::World<Payload>,
    Vec<Joint>,
    Vec<Option<u64>>,
    Stores,
) {
    let (flow, mut disk) = (host.flow.flow(), host.disk().clone());
    let mut world = flow.world().clone();
    for reading in &mut world.readings {
        if reading.place == Place::None {
            (reading.done, reading.read) = (0, 0);
        }
    }
    disk.readings.retain(|_, row| row.place != Place::None);
    let of_all = host.places();
    let joints = of_all.iter().map(|c| host.joint(*c)).collect();
    let accepted = of_all.iter().map(|c| flow.log().accepted(*c)).collect();
    (flow.graph().clone(), world, joints, accepted, disk)
}

/// The steps that the store does not have yet are of the component before.
#[test]
fn lg3_a_changed_component_is_one_that_left_and_one_that_was_added() {
    let a_source = core::Change {
        inputs: Vec::new(),
        ..change_to(0)
    };
    let other_sizes = core::Change {
        definition: definition(&[2]),
        ports_that_stay: [(0, 0)].into(),
        inputs: Vec::new(),
    };
    let changes = [
        (BIG_ORDERS, change_to(1)),
        (BIG_ORDERS, a_source),
        (RETURNS, other_sizes),
    ];
    for (c, change) in changes {
        for steps_stored in 0..8 {
            let mut host = two_readers(8);
            host.stores_all();
            host.pushes(RETURNS);
            for leaves in [EMAIL, AUDIT, c] {
                host.leaves(leaves);
            }
            let line = host.flow.flow().log().line().len();
            for _ in 0..steps_stored.min(line) {
                host.stores();
            }
            let mut added = host.clone();
            assert_eq!(host.tries_to_change(c, change.clone()), Ok(()));
            let all: Vec<_> = added.flow.flow().graph().connections().collect();
            let read: Vec<_> = all.into_iter().filter(|k| k.from.component == c).collect();
            for k in &read {
                assert_eq!(added.tries_to_disconnect(*k), Ok(()));
            }
            assert_eq!(added.tries_to_forget(c), Ok(()));
            let sizes: Vec<_> = change.definition.ports.iter().map(|p| p.get()).collect();
            assert_eq!(added.adds(&sizes, false), c);
            let inputs = change.inputs.iter();
            let inputs = inputs.map(|from| Connection {
                from: *from,
                reader: c,
            });
            let stay = read.iter().filter_map(|k| {
                let number = change.ports_that_stay.get(&k.from.port)?;
                let from = port(c, *number);
                Some(Connection {
                    from,
                    reader: k.reader,
                })
            });
            for k in inputs.chain(stay) {
                assert_eq!(added.tries_to_connect(k), Ok(()));
            }
            assert_eq!(all_of(&host), all_of(&added), "{steps_stored}");
            for host in [&mut host, &mut added] {
                host.pushes(ORDERS);
                host.stores_all();
            }
            assert_eq!(all_of(&host), all_of(&added), "{steps_stored}");
            for host in [&mut host, &mut added] {
                for c in [c, EMAIL, AUDIT] {
                    host.begins(c);
                }
                host.pushes(RETURNS);
                host.finishes(BIG_ORDERS);
                host.stores_all();
            }
            assert_eq!(all_of(&host), all_of(&added), "{steps_stored}");
        }
    }
}

// ---- LG3: a removal

#[test]
fn lg3_a_component_whose_data_is_kept_is_not_forgotten() {
    for ahead in AHEAD {
        let mut host = Host::chain(ahead);
        host.pushes(ORDERS);
        assert_eq!(host.finishes(BIG_ORDERS), [(ORDERS, 1)]);
        let has = Err(GraphError::HasAnObject(EMAIL));
        assert_eq!(host.tries_to_forget(EMAIL), has);
        host.loses_its_object(EMAIL);
        let kept = Err(GraphError::IsNotErased(EMAIL));
        assert_eq!(host.tries_to_forget(EMAIL), kept);
        assert_eq!(host.place(from(BIG_ORDERS, EMAIL)), Some(Place::Placed));
        assert_eq!(host.reports(EMAIL, GONE), Due::Nothing);
        assert_eq!(host.tries_to_forget(EMAIL), Ok(()));
        host.pushes(ORDERS);
        host.stores_all();
        assert!(!host.disk().components.contains_key(&EMAIL));
        assert!(!host.disk().readings.contains_key(&from(BIG_ORDERS, EMAIL)));
        assert_eq!(host.disk().epochs[&EMAIL], 1);
        // C2: nothing is kept for it.
        assert_eq!(host.finishes(BIG_ORDERS), [(ORDERS, 2)]);
        host.stores_all();
        let port = from(BIG_ORDERS, EMAIL).from;
        assert!(host.disk().buffers[&port].records.is_empty());
    }
}

/// The report that the component left waits for the store. Until the flow has
/// followed it, nothing takes the component or its place for a new one.
#[test]
fn lg3_a_component_that_is_added_again_too_early_is_refused() {
    let mut host = Host::chain(2);
    host.pushes(ORDERS);
    host.finishes(BIG_ORDERS);
    host.loses_its_object(EMAIL);
    host.stores_all();
    host.pushes(ORDERS);
    host.pushes(ORDERS);
    host.in_graph.remove(&EMAIL);
    let waits = host.hears(EMAIL, GONE);
    assert!(waits.is_err_and(|error| error.waits_for_the_store()));
    let object = host.next_object();
    for again in [None, Some(object)] {
        let before = host.flow.clone();
        let answer = host.hears(EMAIL, Host::at_rest(again));
        assert_eq!(answer, Err(too_early(EMAIL)));
        assert_eq!(host.flow, before);
    }
    let kept = Err(GraphError::IsNotErased(EMAIL));
    assert_eq!(host.tries_to_forget(EMAIL), kept);
    assert_eq!(host.reports(EMAIL, GONE), Due::Nothing);
    host.begins(EMAIL);
    // It begins again, and gets nothing that was sent before.
    assert_eq!(host.state(EMAIL).epoch, 2);
    assert_eq!(host.finishes(EMAIL), []);
    assert_eq!(host.finishes(BIG_ORDERS), [(ORDERS, 2), (ORDERS, 3)]);
    assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 2), (BIG_ORDERS, 3)]);
}

/// The same over a crash: the removal was not released, so the definition of
/// the crash cannot have the component, and neither can the first report after it.
#[test]
fn lg3_lg4_a_component_that_is_added_again_too_early_at_a_crash_is_refused() {
    let mut host = Host::chain(2);
    host.loses_its_object(EMAIL);
    host.stores_all();
    host.pushes(ORDERS);
    host.pushes(ORDERS);
    host.copies = false;
    assert!(host.hears(EMAIL, GONE).is_err());
    let before = host.flow.clone();
    let again = host.flow.crash(&host.in_graph);
    assert_eq!(again, Err(too_early(EMAIL)));
    assert_eq!(host.flow, before);
    host.in_graph.remove(&EMAIL);
    host.copies = true;
    host.crashes();
    assert_eq!(
        host.hears(EMAIL, Host::at_rest(None)),
        Err(too_early(EMAIL))
    );
    host.comes_up();
    host.begins(EMAIL);
    assert_eq!(host.state(EMAIL).epoch, 2);
}

/// L2: at zero the erase is one action with its write. The process ends in the
/// middle of it, before the store has the write and after it.
#[test]
fn l2_lg3_lg4_a_crash_in_the_middle_of_a_removal() {
    type Changes = core::GraphFlow<Payload, Logged<Payload>>;
    for written in [false, true] {
        let graph = Graph::new(vec![definition(&[1])], []).expect("a graph");
        let mut store = MemoryStore::default();
        let flow = Changes::logged(
            graph,
            Logging::default(),
            store.stored(),
            0,
            &BTreeSet::new(),
        );
        let mut flow = flow.expect("a logged graph");
        store_next(&mut flow, &mut store).expect("the graph at first");
        let object = Object {
            number: 1,
            keeps_data: false,
        };
        let built = flow.changed(ORDERS, Host::at_rest(Some(object)));
        assert_eq!(built, Ok(Due::Nothing));
        store_next(&mut flow, &mut store).expect("its beginning");
        flow.create(ORDERS, 1, Vec::new())
            .expect_err("its switch is off");
        let gone = flow.changed(ORDERS, Host::at_rest(None));
        assert_eq!(gone, Ok(Due::Nothing));
        // The erase is an action, so its write is out until the answer.
        assert_eq!(flow.changed(ORDERS, GONE), Ok(Due::Nothing));
        assert!(flow.flow().is_in_an_action());
        assert_eq!(
            flow.remove_component(ORDERS),
            Err(GraphError::WaitsForTheStore)
        );
        let write = flow.next_write().expect("the erase");
        if written {
            assert!(store.write(&write));
        }
        flow.crash(&BTreeSet::new(), store.stored())
            .expect("a crash");
        assert_eq!(
            flow.remove_component(ORDERS),
            Err(GraphError::WaitsForTheStore)
        );
        store_next(&mut flow, &mut store).expect("the wake-up");
        assert_eq!(flow.remove_component(ORDERS), Ok(()));
        let id = flow.add_component(definition(&[1]), false);
        assert_eq!(id, Ok(ORDERS));
        let next = flow.changed(ORDERS, Host::at_rest(Some(object)));
        assert_eq!(next, Ok(Due::Nothing));
        store_next(&mut flow, &mut store).expect("the new beginning");
        assert_eq!(store.stored().components[&ORDERS].epoch, 2);
    }
}

// ---- C9: the epoch of a place that is used again

#[test]
fn c9_lg3_after_a_removal_and_a_crash_no_id_of_a_record_comes_twice() {
    for ahead in AHEAD {
        // The process ends before the store has the removal, and after it, and after one write more.
        for writes_after in 0..3 {
            let mut host = Host::chain(ahead);
            let audit = host.adds(&[4], false);
            host.connects(ORDERS, audit);
            host.begins(audit);
            for _ in 0..2 {
                host.pushes(ORDERS);
            }
            host.finishes(audit);
            let last = host.state(audit).epoch;
            host.leaves(audit);
            if writes_after > 0 {
                host.stores_all();
            }
            assert_eq!(host.tries_to_forget(audit), Ok(()));
            if writes_after > 1 {
                host.pushes(ORDERS);
                host.stores_all();
                assert_eq!(host.disk().epochs[&audit], last);
            }
            host.crashes();
            host.comes_up();
            host.stores_all();
            assert_eq!(host.disk().epochs[&audit], last);
            assert!(!host.disk().components.contains_key(&audit));
            assert_eq!(host.adds(&[4], false), audit);
            // A second crash, with a new component that has no stored step yet.
            host.crashes();
            assert_eq!((host.state(audit).made, host.state(audit).steps), (0, 0));
            host.stores_all();
            host.comes_up();
            // It has no inputs now, and it sends on the same port as the one before.
            host.begins(audit);
            host.pushes(audit);
            host.stores_all();
            assert_eq!(host.state(audit).epoch, last + 1);
            assert!(!host.disk().epochs.contains_key(&audit));
            host.does(|flow| flow.accept(audit))
                .expect("its own change");
            assert!(host.does(|flow| flow.accept(audit)).is_err());
        }
    }
}

/// A component takes the place of another, with the same connections, while the
/// store still has the first one. A crash gives it nothing of that one.
#[test]
fn lg3_lg4_a_new_component_in_a_place_gets_nothing_of_the_old_one_from_the_store() {
    for steps_stored in 0..5 {
        let mut host = Host::chain(4);
        host.pushes(ORDERS);
        host.finishes(BIG_ORDERS);
        host.stores_all();
        host.leaves(EMAIL);
        assert_eq!(host.tries_to_forget(EMAIL), Ok(()));
        assert_eq!(host.adds(&[], true), EMAIL);
        host.connects(BIG_ORDERS, EMAIL);
        host.begins(EMAIL);
        for _ in 0..steps_stored {
            if host.flow.flow().log().line().len() > 0 {
                host.stores();
            }
        }
        host.crashes();
        host.comes_up();
        assert_eq!(host.finishes(EMAIL), [], "{steps_stored}");
        host.pushes(ORDERS);
        host.finishes(BIG_ORDERS);
        assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 2)]);
    }
}

/// The store has the changes of the source that left later than the new source is there.
#[test]
fn l3_lg3_a_new_source_does_not_accept_the_changes_of_the_one_before() {
    let mut host = Host::nothing(8);
    let source = host.adds(&[4], false);
    host.begins(source);
    host.stores_all();
    host.pushes(source);
    host.pushes(source);
    host.leaves(source);
    assert_eq!(host.tries_to_forget(source), Ok(()));
    assert_eq!(host.adds(&[4], false), source);
    host.stores_all();
    assert!(host.does(|flow| flow.accept(source)).is_err());
    host.begins(source);
    host.pushes(source);
    assert!(host.does(|flow| flow.accept(source)).is_err());
    host.stores_all();
    host.does(|flow| flow.accept(source))
        .expect("its own change");
}

/// The place had epochs that the store never heard of. They come again for the
/// component that has it now, and a second crash keeps what that one has done.
#[test]
fn l4_c9_a_new_component_keeps_its_data_when_the_lost_epochs_come_again() {
    let mut host = Host::nothing(30);
    let source = host.adds(&[4], false);
    host.begins(source);
    host.stores_all();
    for _ in 0..3 {
        host.leaves(source);
        host.begins(source);
    }
    host.leaves(source);
    assert_eq!(host.state(source).epoch, 4);
    assert_eq!(host.tries_to_forget(source), Ok(()));
    assert_eq!(host.adds(&[4], false), source);
    host.crashes();
    host.comes_up();
    host.begins(source);
    host.pushes(source);
    host.stores_all();
    let state = host.state(source).clone();
    assert_eq!((state.epoch, state.made), (2, 1));
    host.crashes();
    assert_eq!((host.state(source).epoch, host.state(source).made), (2, 1));
}

// ---- LG2, LG3, L4: a connection

#[test]
fn lg2_a_reader_that_has_run_keeps_its_inputs_until_it_is_erased() {
    for ahead in AHEAD {
        let mut host = Host::chain(ahead);
        let returns = host.adds(&[4], false);
        host.begins(returns);
        host.pushes(ORDERS);
        host.finishes(BIG_ORDERS);
        let (old, new) = (from(ORDERS, BIG_ORDERS), from(returns, BIG_ORDERS));
        let has = |k| Err(GraphError::ReaderHasAnObject(k));
        assert_eq!(host.tries_to_connect(new), has(new));
        host.loses_its_object(BIG_ORDERS);
        // LG2: its next object would go on from its data, and no model says so with other inputs.
        let keeps = |k| Err(GraphError::ReaderKeepsItsData(k));
        assert_eq!(host.tries_to_connect(new), keeps(new));
        assert_eq!(host.tries_to_disconnect(old), keeps(old));
        // The way for it: erased, changed, and in the graph again.
        assert_eq!(host.reports(BIG_ORDERS, GONE), Due::Nothing);
        assert_eq!(host.tries_to_connect(new), Ok(()));
        assert_eq!(host.tries_to_disconnect(old), Ok(()));
        host.begins(BIG_ORDERS);
        host.stores_all();
        assert_eq!(host.state(BIG_ORDERS).epoch, 2);
        assert!(!host.disk().readings.contains_key(&old));
        // B7: `email` lost its place with the new epoch, and begins again.
        host.up_again();
        host.pushes(ORDERS);
        host.pushes(returns);
        assert_eq!(host.finishes(BIG_ORDERS), [(returns, 1)]);
        assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 1)]);
    }
}

/// The process ends before the change of the connections has a write, between
/// the next write and its answer, and after it.
#[test]
fn l4_lg3_after_a_crash_the_store_has_no_position_of_a_connection_that_is_gone() {
    for ahead in [0, 2, 6] {
        for case in 0..5 {
            let mut host = Host::chain(ahead);
            host.pushes(ORDERS);
            host.stores_all();
            let old = from(ORDERS, BIG_ORDERS);
            assert_eq!(host.disk().readings[&old].place, Place::Placed);
            assert_eq!(host.disk().buffers[&old.from].records.len(), 1);
            host.leaves(BIG_ORDERS);
            if case > 0 {
                host.stores_all();
            }
            assert_eq!(host.tries_to_disconnect(old), Ok(()));
            assert!(host.disk().readings.contains_key(&old));
            if case > 1 {
                host.pushes(ORDERS);
            }
            if case > 2 {
                host.stores_all();
                assert!(!host.disk().readings.contains_key(&old));
            }
            if case > 3 {
                host.begins(BIG_ORDERS);
            }
            host.crashes();
            host.stores_all();
            assert!(!host.disk().readings.contains_key(&old), "{case}");
            assert!(host.disk().buffers[&old.from].records.is_empty());
            // `big-orders` has no input any more, so it is a source.
            if case < 4 {
                host.comes_up();
                host.begins(BIG_ORDERS);
            } else {
                host.comes_up();
            }
            host.up_again();
            host.pushes(BIG_ORDERS);
            assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 1)]);
        }
    }
}

/// B1: a reader that never ran keeps its object when its inputs change, and a
/// crash finds it before its start, whatever the store has of the change.
#[test]
fn lg4_b1_a_reader_that_never_ran_waits_for_its_start_after_a_crash() {
    for ahead in AHEAD {
        let mut host = Host::chain(ahead);
        let audit = host.adds(&[], true);
        host.builds(audit);
        host.stores_all();
        // Its beginning is stored as that of a source.
        assert_eq!(host.disk().components[&audit].phase, Phase::Ready);
        let k = from(ORDERS, audit);
        assert_eq!(host.tries_to_connect(k), Ok(()));
        host.crashes();
        assert_eq!(host.state(audit).phase, Phase::New);
        host.stores_all();
        // Its next object goes on from nothing, so its inputs can change still.
        host.builds(audit);
        assert_eq!(host.state(audit).epoch, 1);
        assert_eq!(host.tries_to_disconnect(k), Ok(()));
        assert_eq!(host.state(audit).phase, Phase::Ready);
        assert_eq!(host.tries_to_connect(k), Ok(()));
        host.comes_up();
        assert_eq!(host.goes(audit, Lifecycle::Running), Due::Nothing);
        host.loads(audit);
        host.pushes(ORDERS);
        assert_eq!(host.finishes(audit), [(ORDERS, 1)]);
    }
}

/// The store has the reader as it was before it ran at all. So it begins
/// nothing again for its new input, and a second crash keeps what it has done.
#[test]
fn lg2_lg4_a_reader_that_got_an_input_goes_on_with_what_it_did_after_it() {
    let mut host = Host::chain(30);
    let audit = host.adds(&[4], false);
    let returns = host.adds(&[4], false);
    host.begins(returns);
    host.connects(ORDERS, audit);
    host.builds(audit);
    host.stores_all();
    assert_eq!(host.goes(audit, Lifecycle::Running), Due::Nothing);
    host.loads(audit);
    // `orders` begins again, so `audit` lost its place and begins again too (B7).
    host.leaves(ORDERS);
    host.begins(ORDERS);
    host.waits(|flow| flow.restart(audit));
    assert_eq!(host.state(audit).epoch, 2);
    host.loses_its_object(audit);
    assert_eq!(host.tries_to_connect(from(returns, audit)), Ok(()));
    host.crashes();
    assert_eq!(host.state(audit).epoch, 1);
    host.comes_up();
    host.pushes(ORDERS);
    assert_eq!(host.finishes(audit), [(ORDERS, 1)]);
    host.stores_all();
    host.crashes();
    assert_eq!((host.state(audit).epoch, host.state(audit).steps), (1, 1));
}

// ---- Five components, of which two leave and one comes back

#[test]
fn lg3_two_components_leave_and_one_comes_back_while_the_others_take_records() {
    for ahead in AHEAD {
        let mut host = Host::chain(ahead);
        assert_eq!(host.adds(&[4], false), RETURNS);
        assert_eq!(host.adds(&[], true), AUDIT);
        host.connects(BIG_ORDERS, AUDIT);
        host.connects(RETURNS, AUDIT);
        host.begins(RETURNS);
        host.begins(AUDIT);
        host.pushes(ORDERS);
        host.pushes(RETURNS);
        host.finishes(BIG_ORDERS);
        assert_eq!(host.finishes(AUDIT).len(), 2);
        // `audit` and `returns` leave. `email` has a record to take still.
        host.leaves(AUDIT);
        assert_eq!(host.tries_to_forget(AUDIT), Ok(()));
        host.pushes(ORDERS);
        host.leaves(RETURNS);
        assert_eq!(host.tries_to_forget(RETURNS), Ok(()));
        host.finishes(BIG_ORDERS);
        assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 1), (BIG_ORDERS, 2)]);
        // `audit` comes back, in the first place that is free. It reads `big-orders` only.
        let audit = host.adds(&[], true);
        assert_eq!(audit, RETURNS);
        host.connects(BIG_ORDERS, audit);
        host.pushes(ORDERS);
        host.begins(audit);
        host.finishes(BIG_ORDERS);
        assert_eq!(host.finishes(audit), [(BIG_ORDERS, 3)]);
        assert_eq!(host.finishes(EMAIL), [(BIG_ORDERS, 3)]);
        // The others did not notice.
        for c in [ORDERS, BIG_ORDERS, EMAIL] {
            assert_eq!(host.state(c).epoch, 1);
        }
        host.crashes();
        host.comes_up();
        host.pushes(ORDERS);
        host.finishes(BIG_ORDERS);
        for c in [audit, EMAIL] {
            assert_eq!(host.finishes(c), [(BIG_ORDERS, 4)]);
        }
    }
}

// ---- Random scripts

const PLACES: usize = 5;

impl Host {
    /// One step that can come now, whatever it is. Returns its name when it happened.
    pub(crate) fn any_step(&mut self, random: &mut Random) -> Option<&'static str> {
        let places = self.places();
        let what = random.below(106);
        if places.is_empty() || (what < 6 && places.len() < PLACES) {
            let ports: &[usize] = random.one_of(&[&[1], &[2, 1], &[3]]);
            let reaction = random.percent(30);
            let added = self.tries_to_add(ports, reaction);
            assert!(added.is_ok(), "{added:?}");
            return Some("add");
        }
        let c = random.one_of(&places);
        let k = Connection {
            from: PortId {
                component: random.one_of(&places),
                port: random.below(2),
            },
            reader: c,
        };
        let before = self.flow.clone();
        let (name, happened) = match what {
            0..=6 => ("forget", self.tries_to_forget(c).is_ok()),
            7..=18 => ("connect", self.tries_to_connect(k).is_ok()),
            19..=20 => {
                let read = self.flow.flow().graph().connections();
                let mine: Vec<_> = read.filter(|k| k.reader == c).collect();
                let gone = !mine.is_empty() && {
                    let k = random.one_of(&mine);
                    self.tries_to_disconnect(k).is_ok()
                };
                ("disconnect", gone)
            }
            21 => {
                self.crashes();
                return Some("crash");
            }
            22..=41 => {
                self.any_report(c, random);
                return Some("report");
            }
            42..=57 => {
                if self.flow.flow().log().line().len() > 0 {
                    self.stores();
                    return Some("store");
                }
                return None;
            }
            100.. => {
                let mut erased = places.clone();
                erased.retain(|c| self.lifecycle(*c) == Lifecycle::NotInGraph);
                let c = random.one_of(if erased.is_empty() { &places } else { &erased });
                let changed = self.tries_to_change(c, any_change(random, &places));
                let connections = self.flow.flow().graph().connections();
                let mut read = connections.filter(|k| k.from.component == c);
                let takes_a_place = read.any(|k| self.place(k) == Some(Place::Lost));
                let name = ["change", "change under a reader"][usize::from(takes_a_place)];
                (name, changed.is_ok())
            }
            _ => return self.any_data(c),
        };
        if happened {
            Some(name)
        } else {
            assert_eq!(
                self.flow, before,
                "`{name}` is refused and changes the flow"
            );
            None
        }
    }

    fn any_report(&mut self, c: ComponentId, random: &mut Random) {
        // The flow follows what it knows first, as the graph does.
        let c = self.flow.behind().next().unwrap_or(c);
        let joint = self.joint(c);
        let object = self.object(c);
        // Each state goes on to the next one more often than it goes back.
        let back = random.percent(20);
        let lifecycles = match (joint.lifecycle, object) {
            // While it leaves, it does not come back.
            (Lifecycle::NotInGraph, _) if self.flow.behind().any(|other| other == c) => {
                vec![(Lifecycle::NotInGraph, None)]
            }
            (Lifecycle::NotInGraph, _) => vec![(Lifecycle::AtRest, None)],
            (Lifecycle::AtRest, None) if back => vec![(Lifecycle::NotInGraph, None)],
            (Lifecycle::AtRest, None) => vec![(Lifecycle::AtRest, Some(self.next_object()))],
            (Lifecycle::AtRest, _) if back => vec![(Lifecycle::AtRest, None)],
            (Lifecycle::AtRest, _) => vec![(Lifecycle::Running, object)],
            (Lifecycle::Running, _) if back => vec![(ABORT, object), (DRAIN, object)],
            (Lifecycle::Stopping { .. }, _) if self.flow.stop_may_return(c) == Ok(true) => {
                vec![(Lifecycle::AtRest, object)]
            }
            (same, _) => vec![(same, object)],
        };
        let (lifecycle, object) = random.one_of(&lifecycles);
        let _ = self.reports(c, Report { lifecycle, object });
    }

    pub(crate) fn any_data(&mut self, c: ComponentId) -> Option<&'static str> {
        if let Some(k) = self.flow.flow().next_to_take(c) {
            if self.does(|flow| flow.take(k)).is_ok() {
                return Some("take");
            }
        }
        let sent = self.sends(c);
        let next = self.flow.flow().next_record(c).map(|next| next.ticket);
        if let Some(ticket) = next {
            let done = self.does(|flow| flow.process(ticket, sent));
            return done.is_ok().then_some("process");
        }
        let time = self.state(c).made + 1;
        if self.does(|flow| flow.create(c, time, sent)).is_ok() {
            return Some("create");
        }
        type Call =
            fn(&mut GraphFlow<Payload, Logged<Payload>>, ComponentId) -> Result<(), FlowError>;
        let calls: [(&str, Call); 6] = [
            ("open", |flow, c| flow.open_streams(c)),
            ("load", |flow, c| flow.finish_load(c)),
            ("restart", |flow, c| flow.restart(c)),
            ("drained", |flow, c| flow.finish_drain(c)),
            ("hold", |flow, c| flow.hold(c)),
            ("accept", |flow, c| flow.accept(c)),
        ];
        for (name, call) in calls {
            if self.does(|flow| call(flow, c)).is_ok() {
                return Some(name);
            }
        }
        None
    }
}

/// Other ports, of which some stay, and other inputs.
fn any_change(random: &mut Random, places: &[ComponentId]) -> core::Change {
    let ports: &[usize] = random.one_of(&[&[1], &[2, 1], &[3, 1]]);
    let stay: &[(usize, usize)] = random.one_of(&[&[(0, 0)], &[(0, 1)], &[(0, 1), (1, 0)], &[]]);
    let inputs = (0..random.below(3)).map(|_| PortId {
        component: random.one_of(places),
        port: random.below(2),
    });
    core::Change {
        definition: definition(ports),
        ports_that_stay: stay.iter().copied().collect(),
        inputs: inputs.collect(),
    }
}

/// What every step above is checked for, in scripts that no one wrote. A crash comes after each step too.
#[test]
fn lg3_lg4_lg5_c9_the_rules_hold_in_random_scripts_of_a_logged_graph_that_changes() {
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    for seed in 0..30 {
        let mut random = Random::new(seed);
        let ahead = random.one_of(&[0, 1, 2, 4]);
        let begins_with_data = seed % 2 == 0;
        let mut host = if begins_with_data {
            two_readers(ahead)
        } else {
            Host::nothing(ahead)
        };
        for _ in 0..400 {
            if let Some(name) = host.any_step(&mut random) {
                *counts.entry(name).or_default() += 1;
            }
            let reused = host.lives.iter().filter(|life| life.0 > 1).count();
            *counts.entry("a place is used again").or_default() += reused as u64;
        }
    }
    let all = [
        "add",
        "change",
        "change under a reader",
        "forget",
        "connect",
        "disconnect",
        "crash",
        "report",
        "store",
        "take",
        "process",
        "create",
        "open",
        "load",
        "restart",
        "drained",
        "hold",
        "accept",
        "a place is used again",
    ];
    let left: Vec<_> = all
        .iter()
        .filter(|name| !counts.contains_key(*name))
        .collect();
    assert!(left.is_empty(), "no script reached {left:?}: {counts:?}");
}

#[test]
fn lg3_a_definition_without_a_port_leaves_no_buffer_in_the_store() {
    // The next component of the place has fewer ports than the one before.
    let mut host = Host::nothing(1);
    let first = host.adds(&[2, 2], false);
    host.begins(first);
    host.pushes(first);
    host.leaves(first);
    assert_eq!(host.tries_to_forget(first), Ok(()));
    assert_eq!(host.adds(&[1], false), first);
    host.begins(first);
    host.stores_all();
    assert_eq!(host.disk().buffers.len(), 1);
    let none: Option<&StoredReading> = host.disk().readings.values().next();
    assert_eq!(none, None);
    let size = NonZeroUsize::MIN.get();
    assert!(host.disk().buffers.values().all(|b| b.size == size));
}
