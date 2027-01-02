// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The state of the flow, and what follows from a step at once. It mirrors
//! the type `World` of `mcg.qnt`, and the functions here have the names of the
//! model's where they do the same.
//!
//! Every number here goes up by at most one in one action, apart from the size
//! of a buffer, and [`Flow`](crate::Flow) counts its actions and stops at the
//! largest number. So the additions that saturate never do.

use std::collections::{BTreeMap, VecDeque};

use crate::flow::Command;
use crate::graph::{ComponentId, Connection, Graph, PortId, Start};
use crate::log::Former;
use crate::stored::{Stored, StoredComponent};

/// One change as a component sent it (C2). The number of a record on its port,
/// its epoch, its component and its port are the last link of its id (C9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record<P> {
    /// Its number on its port. The first record of an epoch has the number 1.
    pub number: u64,
    /// The epoch of its component.
    pub epoch: u64,
    /// The step of its component that sent it.
    pub step: u64,
    /// C8: the time in the change.
    pub source_time: u64,
    /// A1: the Graph Time at which it was pushed.
    pub graph_time: u64,
    /// What the component sent. The flow never looks at it.
    pub payload: P,
}

/// F1, F2: the switch of a component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// Data flows.
    On,
    /// No data flows.
    Off,
    /// The component processes what waited when the drain was asked for.
    Draining,
}

/// Where a component is in its start (B1 to B3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// It has no starting data and does not load.
    New,
    /// It loads its starting data.
    Loading,
    /// It has its starting data.
    Ready,
}

/// The position of a reader on one IN port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A3: it has none, and nothing is kept for it.
    None,
    /// C2: it has its position.
    Placed,
    /// S3, B7: it has lost it.
    Lost,
}

/// A reference to a record in the buffer of an OUT port (C2, C5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The place of the connection in [`World::readings`].
    pub reading: usize,
    /// The number of the record on its port.
    pub number: u64,
    /// Which take of the flow brought it here. The model has no such number:
    /// a [`Ticket`](crate::Ticket) needs it, and no action depends on it.
    pub taken: u64,
}

/// The state of one component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentState {
    /// F1: its switch. The model's `flow`.
    pub switch: Switch,
    /// F2: the Graph Time at which its last drain was asked for. The model's `drainAt`.
    pub drain_at: u64,
    /// S5: it has failed.
    pub failed: bool,
    /// B1 to B3: where it is in its start.
    pub phase: Phase,
    /// S1: it waits for a sender. The model's `mode` is `Held`.
    pub held: bool,
    /// S1: the Graph Time at which it ceased processing. None while it is
    /// normal, which the model writes as -1.
    pub since: Option<u64>,
    /// S1, G5: it or a sender of it leaves the graph for good, so nothing more comes from it once
    /// it is off. Nobody waits for it then.
    pub leaves: bool,
    /// A6: it goes up when the buffers of the component begin again.
    pub epoch: u64,
    /// The steps that it has taken in this epoch.
    pub steps: u64,
    /// The changes that a source has taken from the outside.
    pub made: u64,
    /// C5: the inside buffer.
    pub inside: VecDeque<Entry>,
    /// C5: the ticks that the join has waited for a sender that lags.
    pub waited: u64,
    /// C5: the ticks since the join began to work, up to its window. The window of a
    /// record begins when the record arrives, or when the join began to work again, if
    /// that is later.
    pub worked: u64,
    /// C5: the latest Source Time that it has processed.
    pub passed: u64,
    /// C5: the count of late records.
    pub lates: u64,
}

/// The buffer of one OUT port (C2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Buffer<P> {
    /// The records, the oldest first. The model's `buf`.
    pub records: VecDeque<Record<P>>,
    /// S8: how many records it can hold now.
    pub size: usize,
    /// How many records have left it in this epoch.
    pub base: u64,
}

/// C5: the tick at which each record of the buffer of one OUT port was pushed. The
/// model has the age in the record. A record is stored once and never rewritten, so
/// here is what [`World::ticks`] was at its push, and its age is the difference.
///
/// Records of one tick have one entry together. A record from the store of a logged
/// graph has none: it was there before the first tick (A14).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arrivals {
    /// The number of a record, and the tick at which it and those after it were pushed.
    since: VecDeque<(u64, u64)>,
}

/// What a reader has done with one IN port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    /// Its position. The model's `placed` and `lost`, which no connection is in both of.
    pub place: Place,
    /// S3: a push or a reduce took its place, so the reader is in error. The model's `off`.
    pub in_error: bool,
    /// How many records of the port it has processed, or has in its starting data.
    pub done: u64,
    /// How many records the join has read into the inside buffer.
    pub read: u64,
}

/// The state of the whole flow: the model's world `w`.
///
/// The model has the age of a record in the record. Here [`World::age`] gives it, from
/// `ticks` and `arrivals`, which are not in the model.
///
/// Three fields of the model's world are not here. `cover` and `broke` are for
/// the model's checks only: in every run `cover` is `done` and `broke` is
/// empty. `used` counts what a small example graph bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct World<P> {
    /// C8: the Graph Time.
    pub now: u64,
    /// The components, in the order of [`Graph::components`].
    pub components: Vec<ComponentState>,
    /// The buffers of the OUT ports, in the order of [`Graph::ports`].
    pub buffers: Vec<Buffer<P>>,
    /// The IN ports, in the order of [`Graph::connections`].
    pub readings: Vec<Reading>,
    /// C5: all the ticks so far. One tick is for the whole world.
    pub ticks: u64,
    /// C5: when the records of each OUT port arrived, in the order of [`Graph::ports`].
    pub arrivals: Vec<Arrivals>,
}

/// What the join of a component would do now.
pub(crate) struct Join {
    /// The connection whose next record it takes, by the Source Times.
    pub(crate) first: Option<usize>,
    /// Another sender is normal and has no record for it.
    pub(crate) lagging: bool,
    /// The largest age of the records that it can take, one of each sender (the model's `firsts`).
    oldest: u64,
}

impl Arrivals {
    /// A record was pushed. `base` is how many records have left the buffer.
    fn pushed(&mut self, number: u64, ticks: u64, base: u64) {
        if self.since.back().is_none_or(|(_, last)| *last != ticks) {
            self.since.push_back((number, ticks));
        }
        // An entry is of no use any more when the next one begins at or before the oldest record.
        while self
            .since
            .get(1)
            .is_some_and(|(next, _)| *next <= base.saturating_add(1))
        {
            self.since.pop_front();
        }
    }

    /// The tick at which the record with this number was pushed.
    fn of(&self, number: u64) -> u64 {
        let after = self.since.partition_point(|(first, _)| *first <= number);
        let entry = after.checked_sub(1).and_then(|at| self.since.get(at));
        entry.map_or(0, |(_, ticks)| *ticks)
    }
}

impl<P> Buffer<P> {
    pub(crate) fn empty(size: usize) -> Self {
        Self {
            records: VecDeque::new(),
            size,
            base: 0,
        }
    }

    /// The number of the last record.
    pub(crate) fn end(&self) -> u64 {
        self.base
            .saturating_add(u64::try_from(self.records.len()).unwrap_or(u64::MAX))
    }

    pub(crate) fn full(&self) -> bool {
        self.records.len() >= self.size
    }

    /// The records with a larger number, the oldest first. It looks at no
    /// other record, so a reader that is far behind does not make it slower.
    pub(crate) fn sent_after(&self, number: u64) -> impl Iterator<Item = &Record<P>> {
        let old = usize::try_from(number.saturating_sub(self.base)).unwrap_or(usize::MAX);
        self.records.range(old.min(self.records.len())..)
    }

    fn drop_oldest(&mut self) {
        if self.records.pop_front().is_some() {
            self.base = self.base.saturating_add(1);
        }
    }
}

impl ComponentState {
    pub(crate) fn first(source: bool, switched_on: bool) -> Self {
        Self {
            switch: if switched_on { Switch::On } else { Switch::Off },
            drain_at: 0,
            failed: false,
            phase: first_phase(source),
            held: false,
            since: (!source || !switched_on).then_some(0),
            leaves: false,
            epoch: 0,
            steps: 0,
            made: 0,
            inside: VecDeque::new(),
            waited: 0,
            worked: 0,
            passed: 0,
            lates: 0,
        }
    }
}

/// The state in the store is of the component that has the place now, and not
/// of one that left it. Every epoch of the later one is higher (C9).
pub(crate) fn stands_for(
    graph: &Graph,
    former: &BTreeMap<ComponentId, Former>,
    c: ComponentId,
    row: &StoredComponent,
) -> bool {
    graph.definition(c.0).is_some() && former.get(&c).is_none_or(|former| row.epoch > former.epoch)
}

/// A source has no starting data to load.
fn first_phase(source: bool) -> Phase {
    if source {
        Phase::Ready
    } else {
        Phase::New
    }
}

impl Reading {
    pub(crate) const FIRST: Self = Self {
        place: Place::None,
        in_error: false,
        done: 0,
        read: 0,
    };
}

impl<P> World<P> {
    /// The graph at first. The model's `FIRST`.
    pub(crate) fn first(graph: &Graph) -> Self {
        let components = (0..graph.len())
            .map(|c| {
                let on = graph.definition(c).is_some_and(|d| d.switched_on);
                ComponentState::first(graph.is_source(c), on)
            })
            .collect();
        let mut world = Self {
            now: 0,
            components,
            buffers: Vec::new(),
            readings: Vec::new(),
            ticks: 0,
            arrivals: Vec::new(),
        };
        world.empty_buffers(graph);
        world
    }

    /// Every switch is off, as in a graph whose components do not run yet.
    pub(crate) fn switch_off(&mut self) {
        for state in &mut self.components {
            state.switch = Switch::Off;
            state.since = Some(0);
        }
    }

    /// Every buffer is empty and has its first size, and no reader has a position.
    pub(crate) fn empty_buffers(&mut self, graph: &Graph) {
        self.buffers = graph
            .all_ports()
            .iter()
            .map(|port| Buffer::empty(port.first_size.get()))
            .collect();
        self.readings = graph.connections().map(|_| Reading::FIRST).collect();
        self.arrivals = vec![Arrivals::default(); self.buffers.len()];
    }

    /// The graph has changed. Everything that is in both graphs keeps its
    /// state. A component that is new is as at first and its switch is off. So
    /// is a place whose component was removed, and only its epoch goes on: so
    /// no two records of one place have the same id.
    pub(crate) fn moved(&mut self, old: &Graph, new: &Graph) {
        for c in 0..new.len() {
            let source = new.is_source(c);
            match self.components.get_mut(c) {
                None => self.components.push(ComponentState::first(source, false)),
                Some(state) if old.definition(c).is_some() && new.definition(c).is_none() => {
                    *state = ComponentState {
                        epoch: state.epoch,
                        since: state.since,
                        ..ComponentState::first(source, false)
                    };
                }
                // Only the inputs of a component that holds nothing change. One that
                // has run has no object, and gets its phase when it begins again.
                Some(state) if old.is_source(c) != source && state.steps == 0 => {
                    state.phase = first_phase(source);
                }
                Some(_) => {}
            }
        }
        let buffers = std::mem::take(&mut self.buffers).into_iter();
        let buffers = buffers.zip(std::mem::take(&mut self.arrivals));
        let mut buffers: BTreeMap<PortId, (Buffer<P>, Arrivals)> =
            old.ports().zip(buffers).collect();
        (self.buffers, self.arrivals) = new
            .all_ports()
            .iter()
            .map(|port| {
                buffers.remove(&port.id).unwrap_or_else(|| {
                    let buffer = Buffer::empty(port.first_size.get());
                    (buffer, Arrivals::default())
                })
            })
            .unzip();
        let before: Vec<Connection> = old.connections().collect();
        let readings: BTreeMap<Connection, Reading> = before
            .iter()
            .copied()
            .zip(self.readings.drain(..))
            .collect();
        self.readings = new
            .connections()
            .map(|k| readings.get(&k).copied().unwrap_or(Reading::FIRST))
            .collect();
        for state in &mut self.components {
            state.inside.retain_mut(|entry| {
                let at = before.get(entry.reading).and_then(|k| new.connection(*k));
                entry.reading = at.unwrap_or(entry.reading);
                at.is_some()
            });
        }
    }

    /// The component has something of a run: it has a step in its epoch, its
    /// start has begun, or it has a position, has lost one or is in error.
    pub(crate) fn has_run(&self, graph: &Graph, c: usize) -> bool {
        self.holds_a_place(graph, c)
            || self.components.get(c).is_some_and(|state| {
                state.steps > 0 || state.phase != first_phase(graph.is_source(c))
            })
    }

    /// The component has a position, has lost one, or is in error. The model's `holdsAPlace`.
    pub(crate) fn holds_a_place(&self, graph: &Graph, c: usize) -> bool {
        self.any_input(graph, c, |reading| {
            reading.place != Place::None || reading.in_error
        })
    }

    // ---- L4: the logged graph after a crash

    /// The graph as the store has it. A14: nothing is read, waits or has
    /// failed, and every record has been in its buffer for no tick (C5). LG5: the graph
    /// is the one of the definition now, and `former` says which places had another
    /// component before. What the store does not have of a component or a connection is
    /// as at first. None: the store does not have a whole graph.
    pub(crate) fn from_stored<T>(
        graph: &Graph,
        stored: &Stored<P, T>,
        former: &BTreeMap<ComponentId, Former>,
    ) -> Option<Self>
    where
        P: Clone,
    {
        if stored.is_empty() {
            return None;
        }
        let row = |c: ComponentId| {
            let row = stored.components.get(&c)?;
            stands_for(graph, former, c, row).then_some(row)
        };
        let reading = |k: Connection| {
            row(k.reader)?;
            stored.readings.get(&k).map(|row| Reading {
                place: row.place,
                in_error: row.in_error,
                done: row.done,
                read: row.done,
            })
        };
        let component = |c| {
            let id = ComponentId(c);
            let source = graph.is_source(c);
            let Some(row) = row(id) else {
                let old = stored.components.get(&id).map(|row| row.epoch);
                let epoch = old.or_else(|| stored.epochs.get(&id).copied());
                return ComponentState {
                    epoch: epoch.unwrap_or_default(),
                    ..ComponentState::first(source, false)
                };
            };
            // Only a component that has not run gets or loses an input, and it then waits for its start.
            let mut inputs = graph.inputs(c).iter().filter_map(|k| graph.link(*k));
            let phase = if source || inputs.any(|link| reading(link.id).is_none()) {
                first_phase(source)
            } else {
                row.phase
            };
            ComponentState {
                switch: row.switch,
                drain_at: row.drain_at,
                failed: false,
                phase,
                held: false,
                since: row.since,
                leaves: false,
                epoch: row.epoch,
                steps: row.steps,
                made: row.made,
                inside: VecDeque::new(),
                waited: 0,
                worked: 0,
                passed: row.passed,
                lates: row.lates,
            }
        };
        // G6: a component with a new OUT port begins again. Nobody had a place there, so where
        // somebody had one, the store has lost the buffer.
        let is_new = |port| !stored.readings.keys().any(|k| k.from == port);
        let buffer = |port: &crate::graph::Port| {
            let has = row(port.id.component).and_then(|_| stored.buffers.get(&port.id));
            let none = row(port.id.component).is_none() || (has.is_none() && is_new(port.id));
            match none {
                true => Some(Buffer::empty(port.first_size.get())),
                false => has.cloned(),
            }
        };
        Some(Self {
            now: stored.graph_time,
            components: (0..graph.len()).map(component).collect(),
            buffers: graph
                .all_ports()
                .iter()
                .map(buffer)
                .collect::<Option<_>>()?,
            readings: graph
                .connections()
                .map(|k| reading(k).unwrap_or(Reading::FIRST))
                .collect(),
            ticks: 0,
            arrivals: vec![Arrivals::default(); graph.all_ports().len()],
        })
    }

    /// C2: no buffer keeps a record for a connection that the graph does not have any more. The model's `tidy`.
    pub(crate) fn tidy(&mut self, graph: &Graph) {
        for p in 0..graph.all_ports().len() {
            self.trimmed(graph, p);
        }
    }

    /// L4: the graph as it comes back from the store. A16: a component that
    /// had not finished its load begins it again. No component has failed or
    /// waits. The Graph Time is not turned back. The model's `awake`.
    pub(crate) fn awake(&mut self, graph: &Graph, now: u64) {
        let loading = |state: &ComponentState| state.phase == Phase::Loading;
        for c in 0..graph.len() {
            if self.components.get(c).is_some_and(loading) {
                self.unplaced(graph, c);
            }
        }
        self.now = now;
        self.settled(graph);
        for c in 0..graph.len() {
            let normal = self.normal(graph, c);
            if let Some(state) = self.components.get_mut(c) {
                // One that begins again for its other ports was normal in the store, and has ceased now.
                state.since = (!normal).then(|| state.since.unwrap_or(now));
            }
        }
    }

    // ---- S1, S2: normal operation, and what a component may still process

    fn any_input(&self, graph: &Graph, r: usize, test: impl Fn(&Reading) -> bool) -> bool {
        graph
            .inputs(r)
            .iter()
            .filter_map(|k| self.readings.get(*k))
            .any(test)
    }

    pub(crate) fn has_lost(&self, graph: &Graph, r: usize) -> bool {
        self.any_input(graph, r, |reading| reading.place == Place::Lost)
    }

    pub(crate) fn in_error(&self, graph: &Graph, r: usize) -> bool {
        self.any_input(graph, r, |reading| reading.in_error)
    }

    /// A component is normal when it processes. Any other component has ceased processing.
    pub(crate) fn normal(&self, graph: &Graph, c: usize) -> bool {
        self.components.get(c).is_some_and(|state| {
            !state.failed
                && state.switch != Switch::Off
                && state.phase == Phase::Ready
                && !state.held
        }) && !self.any_input(graph, c, |reading| {
            reading.place == Place::Lost || reading.in_error
        })
    }

    /// The Graph Time at which a component ceased processing. Between two
    /// actions it is there exactly when the component is not normal.
    fn since(&self, c: usize) -> Option<u64> {
        self.components.get(c).and_then(|state| state.since)
    }

    /// S1, G5: nothing more comes from the component until it begins its output again. It or a
    /// sender of it leaves the graph for good, and it is off or has to restart completely.
    fn is_over(&self, graph: &Graph, c: usize) -> bool {
        let state = self.components.get(c);
        state.is_some_and(|state| {
            state.leaves && (state.switch == Switch::Off || self.has_lost(graph, c))
        })
    }

    /// The senders that hold the component: each has ceased, and can go on. So can one that leaves
    /// and only waits. It can send a record with an earlier Source Time than what the component
    /// would take from another sender meanwhile, and a join must not overtake that. The model's
    /// `ceasedFor`, between two actions.
    fn ceased_senders<'a>(&'a self, graph: &'a Graph, r: usize) -> impl Iterator<Item = u64> + 'a {
        let senders = graph.senders(r);
        senders.filter_map(|s| self.since(s).filter(|_| !self.is_over(graph, s)))
    }

    pub(crate) fn sender_ceased(&self, graph: &Graph, r: usize) -> bool {
        self.ceased_senders(graph, r).next().is_some()
    }

    /// S1, A12: a component processes only a record that was logged before this
    /// Graph Time. None: it may process every record.
    fn limit(&self, graph: &Graph, r: usize) -> Option<u64> {
        let noticed = self.ceased_senders(graph, r).min();
        let drain = self
            .components
            .get(r)
            .filter(|state| state.switch == Switch::Draining)
            .map(|state| state.drain_at);
        match (noticed, drain) {
            (Some(noticed), Some(drain)) => Some(noticed.min(drain)),
            (noticed, drain) => noticed.or(drain),
        }
    }

    // ---- C2, S3, S8, S9: the buffer of an OUT port

    /// The number of the last record of the port that a connection reads.
    pub(crate) fn end_of(&self, graph: &Graph, k: usize) -> u64 {
        graph
            .link(k)
            .and_then(|link| self.buffers.get(link.port))
            .map_or(0, Buffer::end)
    }

    /// The record with a number, on the port that a connection reads.
    pub(crate) fn record(&self, graph: &Graph, k: usize, number: u64) -> Option<&Record<P>> {
        let buffer = self.buffers.get(graph.link(k)?.port)?;
        let at = number.checked_sub(buffer.base)?.checked_sub(1)?;
        buffer.records.get(usize::try_from(at).ok()?)
    }

    /// The readers of a port that have a position and have processed fewer records than `number`.
    pub(crate) fn behind(&self, graph: &Graph, p: usize, number: u64) -> Vec<usize> {
        graph
            .readers(p)
            .iter()
            .copied()
            .filter(|k| {
                self.readings
                    .get(*k)
                    .is_some_and(|reading| reading.place == Place::Placed && reading.done < number)
            })
            .collect()
    }

    /// S9: the readers that a push onto the port would move off the buffer now.
    pub(crate) fn would_lose(&self, graph: &Graph, p: usize) -> Vec<usize> {
        match self.buffers.get(p) {
            Some(buffer) if buffer.full() => self.behind(graph, p, buffer.base.saturating_add(1)),
            _ => Vec::new(),
        }
    }

    /// S3, S8, A11: the readers lose their place, and are in error. Each gives back what it had read.
    pub(crate) fn moved_off(&mut self, graph: &Graph, out: &[usize]) {
        for k in out {
            if let Some(reading) = self.readings.get_mut(*k) {
                reading.place = Place::Lost;
                reading.in_error = true;
            }
            if let Some(link) = graph.link(*k) {
                self.given_back(graph, link.reader);
            }
        }
    }

    /// C2, A2: a record leaves a buffer when every reader with a position has processed it.
    pub(crate) fn trimmed(&mut self, graph: &Graph, p: usize) {
        let keep = graph
            .readers(p)
            .iter()
            .filter_map(|k| self.readings.get(*k))
            .filter(|reading| reading.place == Place::Placed)
            .map(|reading| reading.done)
            .min();
        if let Some(buffer) = self.buffers.get_mut(p) {
            let keep = keep.unwrap_or_else(|| buffer.end());
            while buffer.base < keep && !buffer.records.is_empty() {
                buffer.drop_oldest();
            }
        }
    }

    fn trimmed_inputs(&mut self, graph: &Graph, r: usize) {
        for link in graph.inputs(r).iter().filter_map(|k| graph.link(*k)) {
            self.trimmed(graph, link.port);
        }
    }

    /// C2: a push. S9: a component that checks first makes the buffer one
    /// larger when the push would make a reader lose its place. S3: the
    /// component never waits. At a full buffer the oldest record goes, and each
    /// reader that had not processed it has lost its place and is in error.
    ///
    /// Says whether a reader lost its place.
    pub(crate) fn pushed(
        &mut self,
        graph: &Graph,
        c: usize,
        p: usize,
        (step, source_time): (u64, u64),
        payload: P,
    ) -> bool {
        let mut out = self.would_lose(graph, p);
        let grows = graph
            .definition(c)
            .is_some_and(|definition| definition.grows_before_push);
        if grows && !out.is_empty() {
            if let Some(buffer) = self.buffers.get_mut(p) {
                buffer.size = buffer.size.saturating_add(1);
            }
            out.clear();
        }
        self.moved_off(graph, &out);
        let epoch = self.components.get(c).map_or(0, |state| state.epoch);
        if let Some(buffer) = self.buffers.get_mut(p) {
            if buffer.full() {
                buffer.drop_oldest();
            }
            let number = buffer.end().saturating_add(1);
            if let Some(arrivals) = self.arrivals.get_mut(p) {
                arrivals.pushed(number, self.ticks, buffer.base);
            }
            buffer.records.push_back(Record {
                number,
                epoch,
                step,
                source_time,
                graph_time: self.now,
                payload,
            });
        }
        self.trimmed(graph, p);
        !out.is_empty()
    }

    // ---- C5: the join

    /// C5: the ticks since the record with this number was pushed onto the OUT port at
    /// this place in [`Graph::ports`]. The model's `age`, which it counts only up to the
    /// window: here each reader has a window of its own.
    pub fn age(&self, port: usize, number: u64) -> u64 {
        let pushed_at = self.arrivals.get(port).map_or(0, |of| of.of(number));
        self.ticks.saturating_sub(pushed_at)
    }

    /// The next record of a connection, if the reader may still process it (S1).
    fn candidate(&self, graph: &Graph, k: usize, limit: Option<u64>) -> Option<&Record<P>> {
        let reading = self.readings.get(k)?;
        if reading.place != Place::Placed {
            return None;
        }
        self.record(graph, k, reading.read.saturating_add(1))
            .filter(|record| limit.is_none_or(|limit| record.graph_time < limit))
    }

    /// C5: the join keeps the order of each sender: over two ports of one
    /// sender, the record of the earlier step goes first. Of the next records
    /// of its senders it takes the one with the earliest Source Time.
    pub(crate) fn join(&self, graph: &Graph, r: usize) -> Join {
        let limit = self.limit(graph, r);
        let sender = |k: &usize| graph.link(*k).map(|link| link.sender);
        let mut first: Option<(u64, usize)> = None;
        let mut lagging = false;
        let mut oldest = 0;
        // The inputs are in the order of their senders and ports, so the first of equals is the right one.
        for group in graph.inputs(r).chunk_by(|a, b| sender(a) == sender(b)) {
            let next = group
                .iter()
                .filter_map(|k| Some((self.candidate(graph, *k, limit)?, *k)))
                .min_by_key(|(record, _)| record.step);
            match next {
                Some((record, k)) => {
                    let port = graph.link(k).map(|link| link.port);
                    let age = port.map_or(0, |port| self.age(port, record.number));
                    oldest = oldest.max(age);
                    if first.is_none_or(|(time, _)| record.source_time < time) {
                        first = Some((record.source_time, k));
                    }
                }
                None => {
                    lagging |= group
                        .first()
                        .and_then(sender)
                        .is_some_and(|s| self.since(s).is_none());
                }
            }
        }
        Join {
            first: first.map(|(_, k)| k),
            lagging,
            oldest,
        }
    }

    /// C5: the ticks after which the join takes its record although a sender lags: when
    /// one of the records that it can take has been there for its window, in which the
    /// join worked. Zero: it does not wait. The model's `joinWaits` says whether it does.
    pub(crate) fn rest_of_window(&self, graph: &Graph, r: usize, join: &Join) -> u64 {
        let window = graph
            .definition(r)
            .map_or(0, |definition| definition.window);
        let worked = self.components.get(r).map_or(0, |state| state.worked);
        if join.first.is_none() || !join.lagging {
            return 0;
        }
        window.saturating_sub(join.oldest.min(worked))
    }

    /// The ticks that the join still waits for a sender that lags, when it has room and
    /// has a record. None: it does not wait. The model's `waitsWindow` says whether it does.
    pub(crate) fn waits_window(&self, graph: &Graph, r: usize) -> Option<u64> {
        let (state, definition) = (self.components.get(r)?, graph.definition(r)?);
        if definition.window == 0
            || state.since.is_some()
            || state.inside.len() >= definition.read_ahead.get()
        {
            return None;
        }
        let rest = self.rest_of_window(graph, r, &self.join(graph, r));
        (rest > 0).then_some(rest)
    }

    /// C5: how many ticks change something: until every record in a buffer is as old as the
    /// largest window of its readers, and every component that is normal has worked for its
    /// window. A join that waits its window is one of the two. Zero: the model's `canTick` is false.
    pub(crate) fn ticks_to_come(&self, graph: &Graph) -> u64 {
        let window = |c: usize| {
            graph
                .definition(c)
                .map_or(0, |definition| definition.window)
        };
        let components = self.components.iter().enumerate();
        let of_the_joins = components
            .filter(|(_, state)| state.since.is_none())
            .map(|(c, state)| window(c).saturating_sub(state.worked));
        let buffers = self.buffers.iter().enumerate();
        // The last record of a buffer is the youngest.
        let of_the_records = buffers
            .filter(|(_, buffer)| !buffer.records.is_empty())
            .map(|(p, buffer)| {
                let readers = graph.readers(p).iter().filter_map(|k| graph.link(*k));
                let largest = readers.map(|link| window(link.reader)).max();
                let age = self.age(p, buffer.end());
                largest.unwrap_or_default().saturating_sub(age)
            });
        of_the_joins.chain(of_the_records).max().unwrap_or_default()
    }

    /// C5: this many ticks pass for the whole world. Every record in a buffer is older
    /// then. The model's `ticked`, so many times.
    pub(crate) fn ticked(&mut self, graph: &Graph, ticks: u64) {
        // No join begins to wait with a tick, so the joins that wait now are all of them.
        let waiting: Vec<(usize, u64)> = (0..graph.len())
            .filter_map(|r| Some((r, self.waits_window(graph, r)?)))
            .collect();
        self.ticks = self.ticks.saturating_add(ticks);
        for (r, state) in self.components.iter_mut().enumerate() {
            let window = graph
                .definition(r)
                .map_or(0, |definition| definition.window);
            if state.since.is_none() {
                state.worked = state.worked.saturating_add(ticks).min(window);
            }
        }
        for (r, rest) in waiting {
            if let Some(state) = self.components.get_mut(r) {
                state.waited = state.waited.saturating_add(ticks.min(rest));
            }
        }
    }

    // ---- C6: one step of a component

    /// The place in the inside buffer of the first record that the component may still process (S1).
    pub(crate) fn next_in(&self, graph: &Graph, r: usize) -> Option<(usize, Entry)> {
        let limit = self.limit(graph, r);
        self.components
            .get(r)?
            .inside
            .iter()
            .copied()
            .enumerate()
            .find(|(_, entry)| {
                self.record(graph, entry.reading, entry.number)
                    .is_some_and(|record| limit.is_none_or(|limit| record.graph_time < limit))
            })
    }

    // ---- S1: the single rule

    /// The component gives back what it has read and not processed: each
    /// position goes back to the record it must process next, and the inside
    /// buffer is dropped.
    pub(crate) fn given_back(&mut self, graph: &Graph, r: usize) {
        for k in graph.inputs(r) {
            if let Some(reading) = self.readings.get_mut(*k) {
                reading.read = reading.done;
            }
        }
        if let Some(state) = self.components.get_mut(r) {
            state.inside.clear();
            state.waited = 0;
            state.worked = 0;
        }
    }

    pub(crate) fn nothing_left(&self, graph: &Graph, r: usize) -> bool {
        self.next_in(graph, r).is_none() && self.join(graph, r).first.is_none()
    }

    // ---- B: how a component starts

    /// A7: a sender can give its state when it has its own starting data, has
    /// not failed, has not lost its place and is switched on.
    pub(crate) fn serves(&self, graph: &Graph, s: usize) -> bool {
        self.components.get(s).is_some_and(|state| {
            state.phase == Phase::Ready && !state.failed && state.switch != Switch::Off
        }) && !self.has_lost(graph, s)
    }

    /// B4, A9: the reader takes its position at the end of each sender's buffer, as it is now.
    pub(crate) fn placed_at_end(&mut self, graph: &Graph, r: usize) {
        for k in graph.inputs(r) {
            let end = self.end_of(graph, *k);
            if let Some(reading) = self.readings.get_mut(*k) {
                reading.place = Place::Placed;
                reading.done = end;
                reading.read = end;
            }
        }
    }

    /// The component has no starting data and no position any more.
    pub(crate) fn unplaced(&mut self, graph: &Graph, r: usize) {
        self.given_back(graph, r);
        for k in graph.inputs(r) {
            if let Some(reading) = self.readings.get_mut(*k) {
                reading.place = Place::None;
            }
        }
        if let Some(state) = self.components.get_mut(r) {
            state.phase = Phase::New;
        }
        self.trimmed_inputs(graph, r);
    }

    /// B6: the component throws away all its state. B7, A6: the buffers of its
    /// OUT ports begin again, and each of its readers has lost its place.
    pub(crate) fn restarted(&mut self, graph: &Graph, r: usize) {
        self.unplaced(graph, r);
        self.readers_lose_their_places(graph, r);
        for p in graph.outputs(r) {
            if let Some(buffer) = self.buffers.get_mut(*p) {
                buffer.records.clear();
                buffer.base = 0;
            }
            if let Some(arrivals) = self.arrivals.get_mut(*p) {
                *arrivals = Arrivals::default();
            }
        }
        if let Some(state) = self.components.get_mut(r) {
            state.epoch = state.epoch.saturating_add(1);
            state.steps = 0;
            state.passed = 0;
            state.held = false;
        }
    }

    /// B7: what the component sent is not for its readers any more. Each gives back what it had read.
    pub(crate) fn readers_lose_their_places(&mut self, graph: &Graph, c: usize) {
        for k in graph.outputs(c).iter().flat_map(|p| graph.readers(*p)) {
            let reading = self.readings.get_mut(*k);
            if let Some(reading) = reading.filter(|reading| reading.place == Place::Placed) {
                reading.place = Place::Lost;
                if let Some(link) = graph.link(*k) {
                    self.given_back(graph, link.reader);
                }
            }
        }
    }

    // ---- F: the switch. S5, A11: a failure.

    /// The component stops processing: it gives back what it read, and gives up
    /// a load that it had not finished.
    pub(crate) fn halted(&mut self, graph: &Graph, c: usize) {
        if self.components.get(c).map(|state| state.phase) == Some(Phase::Loading) {
            self.unplaced(graph, c);
        } else {
            self.given_back(graph, c);
        }
        if let Some(state) = self.components.get_mut(c) {
            state.held = false;
        }
    }

    /// F2: a command sets the switch. A12: a drain is a stop at once for a
    /// component that has nothing to finish. The model's `commanded`.
    pub(crate) fn commanded(&mut self, graph: &Graph, c: usize, command: Command) {
        let started = self.components.get(c).map(|state| state.phase) == Some(Phase::Ready);
        let drains = command == Command::Drain && started && !graph.is_source(c);
        if command != Command::Start && !drains {
            self.halted(graph, c);
        }
        if drains {
            self.now = self.now.saturating_add(1);
        }
        let now = self.now;
        if let Some(state) = self.components.get_mut(c) {
            if drains {
                state.switch = Switch::Draining;
                state.drain_at = now;
            } else if command == Command::Start {
                state.switch = Switch::On;
            } else {
                state.switch = Switch::Off;
            }
        }
    }

    // ---- G5, G6: the object of a component is gone, or is a new one

    /// G5: the component has no position any more, and nothing that it read.
    /// G9: it is not in error any more. C2: no buffer keeps a record for it.
    /// The model's `released`, with the `tidy` that follows it there.
    pub(crate) fn released(&mut self, graph: &Graph, c: usize) {
        self.given_back(graph, c);
        for k in graph.inputs(c) {
            if let Some(reading) = self.readings.get_mut(*k) {
                reading.place = Place::None;
                reading.in_error = false;
            }
        }
        self.trimmed_inputs(graph, c);
    }

    /// G6: the component begins again, as in a complete restart (B6, B7, A6). The model's `begunAgain`.
    pub(crate) fn begun_again(&mut self, graph: &Graph, c: usize) {
        self.restarted(graph, c);
        if let Some(state) = self.components.get_mut(c) {
            state.phase = first_phase(graph.is_source(c));
        }
    }

    // ---- What follows from a step at once

    /// What a change of one component does to the others, down the graph. One
    /// round goes one connection further, so as many rounds as there are
    /// components are enough, and a round that changes nothing is the last.
    fn settled(&mut self, graph: &Graph) {
        for _ in 0..graph.len() {
            if !self.settled_once(graph) {
                break;
            }
        }
    }

    fn settled_once(&mut self, graph: &Graph) -> bool {
        // A8: a component that loads from its inputs gives up the load when a sender can no longer give its state.
        // S3: it gives up the load too when a push or a reduce took its place.
        let gave_up: Vec<usize> = (0..graph.len())
            .filter(|r| {
                self.components.get(*r).map(|state| state.phase) == Some(Phase::Loading)
                    && graph.start(*r) == Some(Start::FromInputs)
                    && (self.has_lost(graph, *r)
                        || !graph.senders(*r).all(|s| self.serves(graph, s)))
            })
            .collect();
        for r in &gave_up {
            self.unplaced(graph, *r);
        }
        // F2, A12: a drain is over at once in a component that has nothing to finish: one without its starting data or
        // its place, and one that waits for a sender.
        let mut drained = false;
        for c in 0..graph.len() {
            let lost = self.has_lost(graph, c);
            if let Some(state) = self.components.get_mut(c) {
                if state.switch == Switch::Draining
                    && (state.phase != Phase::Ready || lost || state.held)
                {
                    state.switch = Switch::Off;
                    drained = true;
                }
            }
        }
        // S2: a component that waits for a sender works again when all its senders are normal. It
        // does not wait for one from which nothing more comes.
        let goes_on = |s| self.normal(graph, s) || self.is_over(graph, s);
        let up: Vec<usize> = (0..graph.len())
            .filter(|c| {
                self.components.get(*c).is_some_and(|state| state.held)
                    && graph.senders(*c).all(goes_on)
            })
            .collect();
        for c in &up {
            if let Some(state) = self.components.get_mut(*c) {
                state.held = false;
            }
        }
        drained || !gave_up.is_empty() || !up.is_empty()
    }

    /// S1, C8: the graph notes the Graph Time at which a component ceased processing.
    fn stamped(&mut self, graph: &Graph, before: u64) {
        let ceased = before.saturating_add(1);
        for c in 0..graph.len() {
            let normal = self.normal(graph, c);
            if let Some(state) = self.components.get_mut(c) {
                if normal {
                    state.since = None;
                } else if state.since.is_none() {
                    state.since = Some(ceased);
                    self.now = ceased;
                }
            }
        }
    }

    /// What follows at once from an action that began at the Graph Time `before`. The model's `after`.
    pub(crate) fn after(&mut self, graph: &Graph, before: u64) {
        self.settled(graph);
        self.stamped(graph, before);
    }
}
