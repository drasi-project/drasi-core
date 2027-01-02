// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The definitions of the models that their properties and their guards use,
//! written once more over the public state of the flow. Nothing here calls a
//! rule of the flow: what the flow answers is compared with this.
//!
//! The part above "the logged graph" has the definitions that `mcg.qnt` and
//! `lcg.qnt` share, with their names, and the other part those of `lcg.qnt`.

use std::collections::BTreeSet;

use drasi_graph_flow::{
    ComponentDefinition, ComponentState, Connection, Graph, Phase, Place, PortId, Reading, Record,
    Start, Stored, Switch, World,
};

use crate::logged_run::InMemory;
use crate::model_run::Payload;
use crate::store::KeptLog;

/// One connection, with the places of its ends in the lists of the [`World`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    pub(crate) sender: usize,
    pub(crate) port: usize,
    pub(crate) reader: usize,
}

/// What the graph is made of. It does not change in a run of the models.
#[derive(Clone, Debug)]
pub(crate) struct Shape {
    pub(crate) n: usize,
    pub(crate) connections: Vec<Connection>,
    pub(crate) links: Vec<Link>,
    pub(crate) ports: Vec<PortId>,
    pub(crate) first_size: Vec<usize>,
    pub(crate) inputs: Vec<Vec<usize>>,
    pub(crate) senders: Vec<Vec<usize>>,
    pub(crate) outputs: Vec<Vec<usize>>,
    pub(crate) readers: Vec<Vec<usize>>,
    /// A component and every component upstream of it.
    pub(crate) above: Vec<BTreeSet<usize>>,
    start: Vec<Start>,
    pub(crate) window: Vec<u64>,
    read_ahead: Vec<usize>,
    grows: Vec<bool>,
}

impl Shape {
    pub(crate) fn of(graph: &Graph) -> Self {
        // A place whose component was removed is as a source that sends nothing.
        let mut definitions: Vec<ComponentDefinition> = Vec::new();
        for (id, definition) in graph.components() {
            definitions.resize(id.0, crate::states::definition(&[]));
            definitions.push(definition.clone());
        }
        let n = definitions.len();
        let ports: Vec<PortId> = graph.ports().collect();
        let connections: Vec<Connection> = graph.connections().collect();
        let links: Vec<Link> = connections
            .iter()
            .map(|k| Link {
                sender: k.from.component.0,
                port: ports.iter().position(|p| *p == k.from).expect("a port"),
                reader: k.reader.0,
            })
            .collect();
        let which = |test: &dyn Fn(&Link) -> bool| -> Vec<usize> {
            (0..links.len()).filter(|k| test(&links[*k])).collect()
        };
        let inputs: Vec<Vec<usize>> = (0..n).map(|c| which(&|l| l.reader == c)).collect();
        let senders: Vec<Vec<usize>> = inputs
            .iter()
            .map(|ks| {
                let all: BTreeSet<usize> = ks.iter().map(|k| links[*k].sender).collect();
                all.into_iter().collect()
            })
            .collect();
        let above = (0..n)
            .map(|c| {
                let mut all = BTreeSet::from([c]);
                let mut next = vec![c];
                while let Some(d) = next.pop() {
                    next.extend(senders[d].iter().copied().filter(|s| all.insert(*s)));
                }
                all
            })
            .collect();
        Self {
            n,
            first_size: ports
                .iter()
                .map(|p| definitions[p.component.0].ports[p.port].get())
                .collect(),
            outputs: (0..n)
                .map(|c| {
                    let mine = |p: &usize| ports[*p].component.0 == c;
                    (0..ports.len()).filter(mine).collect()
                })
                .collect(),
            readers: (0..ports.len()).map(|p| which(&|l| l.port == p)).collect(),
            inputs,
            senders,
            above,
            start: definitions.iter().map(|d| d.start).collect(),
            window: definitions.iter().map(|d| d.window).collect(),
            read_ahead: definitions.iter().map(|d| d.read_ahead.get()).collect(),
            grows: definitions.iter().map(|d| d.grows_before_push).collect(),
            connections,
            links,
            ports,
        }
    }

    pub(crate) fn is_source(&self, c: usize) -> bool {
        self.inputs[c].is_empty()
    }

    pub(crate) fn loads_from_inputs(&self, c: usize) -> bool {
        !self.is_source(c) && self.start[c] == Start::FromInputs
    }

    pub(crate) fn loads_from_provider(&self, c: usize) -> bool {
        !self.is_source(c) && self.start[c] == Start::FromProvider
    }
}

/// What the outside gives and what the logic of the components decides: the
/// models' `CHANGES`, `TIME` and `SKIPS`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outside {
    /// How many changes the outside gives each component. Only a source takes them.
    pub(crate) changes: Vec<u64>,
    /// The Source Times that an example graph names: (source, number, time).
    pub(crate) times: Vec<(usize, u64, u64)>,
    /// The steps in which a component sends nothing: (component, port, step).
    pub(crate) skips: BTreeSet<(usize, usize, u64)>,
    /// For a graph that names neither: what they are drawn from.
    pub(crate) drawn: Option<u64>,
}

/// A number from others, always the same one. It is SplitMix64, so a script needs no crate for it.
pub(crate) fn mixed(parts: &[u64]) -> u64 {
    parts.iter().fold(0x9E37_79B9_7F4A_7C15, |done, part| {
        let mut x = (done ^ part).wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    })
}

impl Outside {
    pub(crate) fn skips(&self, port: PortId, step: u64) -> bool {
        let (c, p) = (port.component.0, port.port);
        match self.drawn {
            Some(seed) => mixed(&[seed, 1, c as u64, p as u64, step]).is_multiple_of(5),
            None => self.skips.contains(&(c, p, step)),
        }
    }

    /// The Source Time of a change. A drawn one goes up, and now and then goes back.
    pub(crate) fn time(&self, source: usize, number: u64) -> u64 {
        match self.drawn {
            Some(seed) => number * 3 + mixed(&[seed, 2, source as u64, number]) % 7,
            None => self
                .times
                .iter()
                .find(|(c, n, _)| (*c, *n) == (source, number))
                .map_or(0, |(_, _, time)| *time),
        }
    }
}

/// One state of the flow. The names are those of the models.
pub(crate) struct View<'a> {
    pub(crate) s: &'a Shape,
    pub(crate) outside: &'a Outside,
    pub(crate) w: &'a World<Payload>,
    lost: Vec<bool>,
    in_error: Vec<bool>,
    normal: Vec<bool>,
    /// The model's `isOver`.
    over: Vec<bool>,
    limit: Vec<u64>,
}

impl<'a> View<'a> {
    pub(crate) fn new(s: &'a Shape, outside: &'a Outside, w: &'a World<Payload>) -> Self {
        let any = |c: usize, test: &dyn Fn(&Reading) -> bool| {
            s.inputs[c].iter().any(|k| test(&w.readings[*k]))
        };
        let lost: Vec<bool> = (0..s.n)
            .map(|c| any(c, &|r| r.place == Place::Lost))
            .collect();
        let in_error: Vec<bool> = (0..s.n).map(|c| any(c, &|r| r.in_error)).collect();
        let normal: Vec<bool> = (0..s.n)
            .map(|c| {
                let state = &w.components[c];
                !state.failed
                    && state.switch != Switch::Off
                    && state.phase == Phase::Ready
                    && !state.held
                    && !lost[c]
                    && !in_error[c]
            })
            .collect();
        let over: Vec<bool> = (0..s.n)
            .map(|c| {
                let state = &w.components[c];
                state.leaves && (state.switch == Switch::Off || lost[c])
            })
            .collect();
        let limit = (0..s.n)
            .map(|r| {
                // The model writes `since` as -1 where the code has none. It is asked only of a sender that has ceased.
                let ceased = s.senders[r].iter().filter(|d| !normal[**d] && !over[**d]);
                let noticed = ceased
                    .filter_map(|d| w.components[*d].since)
                    .fold(w.now + 1, u64::min);
                let state = &w.components[r];
                match state.switch {
                    Switch::Draining => noticed.min(state.drain_at),
                    _ => noticed,
                }
            })
            .collect();
        Self {
            s,
            outside,
            w,
            lost,
            in_error,
            normal,
            over,
            limit,
        }
    }

    pub(crate) fn all(&self) -> std::ops::Range<usize> {
        0..self.s.n
    }

    pub(crate) fn c(&self, c: usize) -> &'a ComponentState {
        &self.w.components[c]
    }

    pub(crate) fn r(&self, k: usize) -> &'a Reading {
        &self.w.readings[k]
    }

    pub(crate) fn placed(&self, k: usize) -> bool {
        self.r(k).place == Place::Placed
    }

    pub(crate) fn len(&self, p: usize) -> usize {
        self.w.buffers[p].records.len()
    }

    pub(crate) fn end(&self, p: usize) -> u64 {
        self.w.buffers[p].base + self.len(p) as u64
    }

    pub(crate) fn end_of(&self, k: usize) -> u64 {
        self.end(self.s.links[k].port)
    }

    /// The record with a number on the port of a connection. The model has no answer when it is not there.
    pub(crate) fn record_of(&self, k: usize, n: u64) -> Option<&'a Record<Payload>> {
        let buffer = &self.w.buffers[self.s.links[k].port];
        let at = n.checked_sub(buffer.base)?.checked_sub(1)?;
        buffer.records.get(usize::try_from(at).ok()?)
    }

    pub(crate) fn has_lost(&self, c: usize) -> bool {
        self.lost[c]
    }

    pub(crate) fn in_error(&self, c: usize) -> bool {
        self.in_error[c]
    }

    pub(crate) fn normal(&self, c: usize) -> bool {
        self.normal[c]
    }

    /// The model's `isOver`: nothing more comes from the component until it begins again.
    pub(crate) fn is_over(&self, c: usize) -> bool {
        self.over[c]
    }

    /// The model's `ceasedFor`: the sender has ceased, and its readers wait for it.
    pub(crate) fn has_ceased(&self, s: usize) -> bool {
        !self.normal(s) && !self.is_over(s)
    }

    pub(crate) fn sender_ceased(&self, r: usize) -> bool {
        self.s.senders[r].iter().any(|s| self.has_ceased(*s))
    }

    /// The Graph Time at which the first of the senders ceased that it waits for.
    pub(crate) fn noticed(&self, r: usize) -> u64 {
        let ceased = self.s.senders[r].iter().filter(|s| self.has_ceased(**s));
        let since = ceased.filter_map(|s| self.c(*s).since);
        since.fold(self.w.now + 1, u64::min)
    }

    /// Whether a record was logged before each sender that has ceased did so.
    pub(crate) fn before_the_notice(&self, r: usize, record: &Record<Payload>) -> bool {
        let ceased = self.s.senders[r].iter().filter(|s| self.has_ceased(**s));
        let mut since = ceased.map(|s| self.c(*s).since);
        since.all(|since| since.is_some_and(|since| record.graph_time < since))
    }

    // ---- The buffer of an OUT port

    pub(crate) fn full(&self, p: usize) -> bool {
        self.len(p) >= self.w.buffers[p].size
    }

    /// The model's `holders`: the reader has not processed the oldest record.
    pub(crate) fn holds(&self, k: usize) -> bool {
        self.placed(k) && self.r(k).done == self.w.buffers[self.s.links[k].port].base
    }

    pub(crate) fn would_lose(&self, p: usize) -> Vec<usize> {
        if !self.full(p) {
            return Vec::new();
        }
        let readers = self.s.readers[p].iter().copied();
        readers.filter(|k| self.holds(*k)).collect()
    }

    // ---- The join

    pub(crate) fn unread(&self, k: usize) -> bool {
        self.placed(k) && self.r(k).read < self.end_of(k)
    }

    pub(crate) fn up_next(&self, k: usize) -> Option<&'a Record<Payload>> {
        self.record_of(k, self.r(k).read + 1)
    }

    fn candidates(&self, r: usize) -> Vec<(usize, &'a Record<Payload>)> {
        let inputs = self.s.inputs[r].iter().copied();
        inputs
            .filter(|k| self.unread(*k))
            .filter_map(|k| Some((k, self.up_next(k)?)))
            .filter(|(_, record)| record.graph_time < self.limit[r])
            .collect()
    }

    pub(crate) fn firsts(&self, r: usize) -> Vec<(usize, &'a Record<Payload>)> {
        let all = self.candidates(r);
        let sender = |k: usize| self.s.links[k].sender;
        let goes_first = |(k, record): &(usize, &Record<Payload>)| {
            all.iter().all(|(j, other)| {
                sender(*j) != sender(*k)
                    || record.step < other.step
                    || (record.step == other.step && self.s.links[*k].port <= self.s.links[*j].port)
            })
        };
        all.iter().copied().filter(goes_first).collect()
    }

    pub(crate) fn is_lagging(&self, r: usize) -> bool {
        let candidates = self.candidates(r);
        self.s.senders[r].iter().any(|s| {
            self.normal(*s)
                && !candidates
                    .iter()
                    .any(|(k, _)| self.s.links[*k].sender == *s)
        })
    }

    /// C5: one of the records that the join can take has been there for its window, in which the join worked.
    pub(crate) fn window_is_over(&self, r: usize) -> bool {
        let window = self.s.window[r];
        let age = |k: usize, record: &Record<Payload>| {
            let port = self.s.links[k].port;
            self.w.age(port, record.number)
        };
        self.c(r).worked >= window && self.firsts(r).iter().any(|(k, rec)| age(*k, rec) >= window)
    }

    /// C5: a record in a buffer is younger than the window of a reader. The models have one window for
    /// all, and call it `young`.
    pub(crate) fn a_record_is_young(&self) -> bool {
        self.ports().any(|p| {
            let readers = self.s.readers[p].iter();
            let windows = readers.map(|k| self.s.window[self.s.links[*k].reader]);
            let window = windows.max().unwrap_or(0);
            let mut records = self.w.buffers[p].records.iter();
            records.any(|record| self.w.age(p, record.number) < window)
        })
    }

    fn join_waits(&self, r: usize) -> bool {
        !self.firsts(r).is_empty() && self.is_lagging(r) && !self.window_is_over(r)
    }

    fn reads_ahead(&self, r: usize) -> bool {
        self.normal(r) && self.c(r).inside.len() < self.s.read_ahead[r]
    }

    pub(crate) fn can_take(&self, k: usize) -> bool {
        let r = self.s.links[k].reader;
        if !self.reads_ahead(r) || self.join_waits(r) {
            return false;
        }
        let firsts = self.firsts(r);
        let sender = |k: usize| self.s.links[k].sender;
        let Some((_, mine)) = firsts.iter().find(|(j, _)| *j == k) else {
            return false;
        };
        firsts.iter().all(|(j, other)| {
            mine.source_time < other.source_time
                || (mine.source_time == other.source_time && sender(k) <= sender(*j))
        })
    }

    pub(crate) fn waits_window(&self, r: usize) -> bool {
        self.reads_ahead(r) && self.join_waits(r)
    }

    pub(crate) fn can_tick(&self) -> bool {
        let works_anew = |c| self.normal(c) && self.c(c).worked < self.s.window[c];
        self.a_record_is_young() || self.all().any(works_anew)
    }

    // ---- One step of a component

    pub(crate) fn has_step(&self, c: usize) -> bool {
        if self.s.is_source(c) {
            return self.c(c).switch == Switch::On && self.c(c).made < self.outside.changes[c];
        }
        self.has_next_in(c)
    }

    fn has_next_in(&self, r: usize) -> bool {
        self.c(r).inside.iter().any(|entry| {
            self.record_of(entry.reading, entry.number)
                .is_some_and(|record| record.graph_time < self.limit[r])
        })
    }

    pub(crate) fn can_create(&self, c: usize) -> bool {
        self.s.is_source(c) && self.normal(c) && self.has_step(c)
    }

    pub(crate) fn can_process(&self, c: usize) -> bool {
        !self.s.is_source(c) && self.normal(c) && self.has_step(c)
    }

    fn nothing_left(&self, r: usize) -> bool {
        !self.has_next_in(r) && self.candidates(r).is_empty()
    }

    fn drain_is_over(&self, c: usize) -> bool {
        self.c(c).switch == Switch::Draining && self.nothing_left(c)
    }

    pub(crate) fn can_hold(&self, r: usize) -> bool {
        self.normal(r) && self.sender_ceased(r) && !self.drain_is_over(r) && self.nothing_left(r)
    }

    /// The model's `leftEarlier`.
    pub(crate) fn left_earlier(&self, r: usize) -> bool {
        self.s.inputs[r].iter().any(|k| {
            let left = self.r(*k).done + 1..=self.end_of(*k);
            let mut records = left.filter_map(|n| self.record_of(*k, n));
            self.placed(*k) && records.any(|record| self.before_the_notice(r, record))
        })
    }

    // ---- How a component starts, and how it comes back

    pub(crate) fn serves(&self, s: usize) -> bool {
        let state = self.c(s);
        state.phase == Phase::Ready
            && !state.failed
            && state.switch != Switch::Off
            && !self.has_lost(s)
    }

    fn can_start(&self, r: usize) -> bool {
        let state = self.c(r);
        !self.s.is_source(r)
            && state.phase == Phase::New
            && !state.failed
            && state.switch == Switch::On
            && !self.in_error(r)
    }

    pub(crate) fn can_begin(&self, r: usize) -> bool {
        self.can_start(r) && self.s.start[r] == Start::Empty
    }

    pub(crate) fn can_open(&self, r: usize) -> bool {
        self.can_start(r)
            && (self.s.loads_from_provider(r)
                || (self.s.loads_from_inputs(r)
                    && self.s.senders[r].iter().all(|s| self.serves(*s))))
    }

    pub(crate) fn can_finish_load(&self, r: usize) -> bool {
        let state = self.c(r);
        state.phase == Phase::Loading && !state.failed && state.switch != Switch::Off
    }

    pub(crate) fn can_restart(&self, r: usize) -> bool {
        let state = self.c(r);
        state.phase == Phase::Ready
            && self.has_lost(r)
            && !self.in_error(r)
            && !state.failed
            && state.switch != Switch::Off
    }

    pub(crate) fn can_finish_drain(&self, c: usize) -> bool {
        self.normal(c) && self.drain_is_over(c)
    }

    pub(crate) fn processes(&self, r: usize) -> bool {
        let state = self.c(r);
        !(state.failed || self.in_error(r))
            && state.switch != Switch::Off
            && state.phase == Phase::Ready
            && !self.has_lost(r)
            && !state.held
    }

    /// The model's `doing` is "waits".
    pub(crate) fn waits(&self, r: usize) -> bool {
        let state = self.c(r);
        !(state.failed || self.in_error(r))
            && state.switch != Switch::Off
            && state.phase == Phase::Ready
            && !self.has_lost(r)
            && state.held
    }

    /// The connection is one of the model's `slow`.
    pub(crate) fn slow(&self, k: usize) -> bool {
        self.full(self.s.links[k].port) && self.holds(k) && self.processes(self.s.links[k].reader)
    }

    pub(crate) fn connections(&self) -> std::ops::Range<usize> {
        0..self.s.links.len()
    }

    pub(crate) fn ports(&self) -> std::ops::Range<usize> {
        0..self.s.ports.len()
    }

    // ---- Progress

    pub(crate) fn up_to_date(&self, c: usize) -> bool {
        let state = self.c(c);
        if self.s.is_source(c) {
            return state.made == self.outside.changes[c];
        }
        state.phase == Phase::Ready
            && !state.held
            && state.inside.is_empty()
            && self.s.inputs[c]
                .iter()
                .all(|k| self.placed(*k) && self.r(*k).done == self.end_of(*k))
    }

    pub(crate) fn work_is_done(&self) -> bool {
        let stands = |d: usize| self.c(d).switch != Switch::On || self.in_error(d);
        self.all().all(|c| {
            self.c(c).switch != Switch::Draining
                && (self.s.above[c].iter().any(|d| stands(*d)) || self.up_to_date(c))
        })
    }

    pub(crate) fn busy(&self) -> bool {
        self.busy_but(|_| false, |_| false)
    }

    /// `busy`, asked about the flow without the two steps with which a component takes its
    /// place, where one waits, and without a complete restart that waits.
    pub(crate) fn busy_but(
        &self,
        waits: impl Fn(usize) -> bool,
        restart_waits: impl Fn(usize) -> bool,
    ) -> bool {
        self.all().any(|c| {
            self.can_create(c)
                || self.can_process(c)
                || self.can_hold(c)
                || (self.can_begin(c) && !waits(c))
                || self.can_open(c)
                || (self.can_finish_load(c) && !waits(c))
                || (self.can_restart(c) && !restart_waits(c))
                || self.can_finish_drain(c)
                || self.c(c).failed
        }) || self.connections().any(|k| self.can_take(k))
            || self.can_tick()
    }

    // ---- The logged graph

    /// The model's `aPushWouldDropWhatDiskLacks`.
    fn push_would_drop(&self, d: &Disk, p: usize) -> bool {
        let id = self.s.ports[p];
        let step = self.c(id.component.0).steps + 1;
        let grows = self.s.grows[id.component.0] && !self.would_lose(p).is_empty();
        !self.outside.skips(id, step)
            && self.full(p)
            && !grows
            && !d.has(self, p, self.w.buffers[p].base + 1)
    }

    pub(crate) fn waits_for_disk_to_push(&self, d: &Disk, c: usize) -> bool {
        self.s.outputs[c]
            .iter()
            .any(|p| self.push_would_drop(d, *p))
    }

    pub(crate) fn reduce_would_drop(&self, d: &Disk, p: usize, n: usize) -> bool {
        let len = self.len(p);
        len > n && !d.has(self, p, self.w.buffers[p].base + (len - n) as u64)
    }

    pub(crate) fn may_take(&self, d: &Disk, k: usize) -> bool {
        let link = self.s.links[k];
        !d.reactions.contains(&link.reader) || d.has(self, link.port, self.r(k).read + 1)
    }

    pub(crate) fn may_take_its_place(&self, d: &Disk, r: usize) -> bool {
        let stored = |s: &usize| {
            !self.differs_from_disk(d, *s)
                && self.s.outputs[*s].iter().all(|p| d.end[*p] == self.end(*p))
        };
        !d.reactions.contains(&r) || self.s.senders[r].iter().all(stored)
    }

    fn differs_from_disk(&self, d: &Disk, s: usize) -> bool {
        let state = self.c(s);
        (d.epoch[s], d.steps[s], d.phase[s]) != (state.epoch, state.steps, state.phase)
    }

    /// The model's `aheadOfDisk`.
    pub(crate) fn ahead_of_disk(&self, d: &Disk, r: usize) -> bool {
        d.reactions.contains(&r)
            && self.s.senders[r]
                .iter()
                .any(|s| self.differs_from_disk(d, *s))
    }
}

/// What the models' definitions ask of `disk`, the line of writes and what was accepted.
#[derive(Clone, Debug)]
pub(crate) struct Disk {
    pub(crate) reactions: BTreeSet<usize>,
    pub(crate) ahead: usize,
    /// How many steps are on the line of writes.
    pub(crate) line: usize,
    /// How many writes the store has, the first one with them.
    pub(crate) writes: u64,
    pub(crate) made: Vec<u64>,
    pub(crate) epoch: Vec<u64>,
    pub(crate) steps: Vec<u64>,
    pub(crate) phase: Vec<Phase>,
    pub(crate) end: Vec<u64>,
    pub(crate) accepted: Vec<u64>,
}

impl Disk {
    pub(crate) fn of(log: KeptLog<Payload, InMemory<Payload>>) -> Self {
        let stored: &Stored<Payload> = log.store().stored();
        let rows = || stored.components.values();
        let component = |c| log.accepted(c).expect("a component of the graph");
        Self {
            reactions: log.logging().reactions.iter().map(|c| c.0).collect(),
            ahead: log.logging().ahead,
            line: log.line().len(),
            writes: log.store().writes(),
            made: rows().map(|row| row.made).collect(),
            epoch: rows().map(|row| row.epoch).collect(),
            steps: rows().map(|row| row.steps).collect(),
            phase: rows().map(|row| row.phase).collect(),
            end: stored
                .buffers
                .values()
                .map(|buffer| buffer.base + buffer.records.len() as u64)
                .collect(),
            accepted: stored.components.keys().map(|c| component(*c)).collect(),
        }
    }

    /// The model's `has`: `disk` has the record with this number, of the present epoch.
    pub(crate) fn has(&self, x: &View, p: usize, n: u64) -> bool {
        let sender = x.s.ports[p].component.0;
        self.epoch[sender] == x.c(sender).epoch && n <= self.end[p]
    }

    pub(crate) fn all_accepted(&self, s: &Shape, made: impl Fn(usize) -> u64) -> bool {
        (0..s.n).all(|c| !s.is_source(c) || self.accepted[c] == made(c))
    }

    pub(crate) fn has_room(&self) -> bool {
        self.ahead == 0 || self.line < self.ahead
    }
}
