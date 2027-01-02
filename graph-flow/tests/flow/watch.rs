// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Looks at a flow after each of its steps, and says which properties of the
//! models do not hold.
//!
//! The models keep `broke` and `notes`: the rules that a step broke. The step of
//! the model decides that from the state before it. Here [`Watch`] has a copy of
//! that state, sees from the two states what the step of the flow did, and
//! decides it in the same way:
//!
//! | In the model | Set by | What is looked at here |
//! |---|---|---|
//! | `cover` | `process`, `placedAtEnd` | the record that left the inside buffer; the end of the port before a start |
//! | `order`, `later`, `drain`, `off`, `sender` | `process` | the record that left the inside buffer, in the state before |
//! | `off` | `create` | the switch, the failure and the waiting before |
//! | `pick`, `window` | `take` | the connection whose record went into the inside buffer, in the state before |
//! | `overdue` | `ticked` | each join that the tick counted as one that waits, in the state before |
//! | `unseen` | `pushed` | each reader that is newly in error after `create` and `process` |
//! | `early` | `held` | what was still to be processed before `hold` |
//! | `undrained` | `drained` | the same before `finishDrain`, for the drain |
//! | `cut` | `after` | a load that is complete in a component that has failed or is switched off |
//! | `early` of `notes` | `begin`, `openStreams`, `finishLoad` | `disk` before |
//! | `unstored` | `create`, `process`, `resize` | each reader that is newly in error, and `disk` before |
//! | `undone` | `crash` | the line of writes before |
//!
//! The watch also has what no `val` of the models says, but their `disk` and
//! `line` are: its own copy of the whole graph after each step on the line of
//! writes. The store must have the oldest of them, whole (L1, L4).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use drasi_graph_flow::{
    Action, Command, ComponentId, FlowError, Lifecycle, Phase, Place, Report, Stored, Switch,
    Ticket, World,
};

use crate::logged_run::{InMemory, Kind};
use crate::model_run::{Payload, NO_TICKET};
use crate::properties::{Around, Check, Ghost, JointCheck, JointSeen, Says, Seen, LOGGED, SHARED};
use crate::store::{Flow, GraphFlow, KeptLog};
use crate::view::{Disk, Outside, Shape, View};

/// What the flow did: an action with the place of its component, connection or
/// port, or a step that follows the state of a component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Of(Action, usize),
    Follow,
}

pub(crate) const COMMANDS: [Command; 3] = [Command::Start, Command::Stop, Command::Drain];

/// What a component sends in its next step.
pub(crate) fn sends<L: Kind>(
    flow: &Flow<Payload, L>,
    outside: &Outside,
    c: usize,
) -> Vec<drasi_graph_flow::Output<Payload>> {
    let state = &flow.world().components[c];
    let step = state.steps + 1;
    let ports = flow.graph().ports().filter(|p| p.component.0 == c);
    ports
        .filter(|p| !outside.skips(*p, step))
        .map(|p| drasi_graph_flow::Output {
            port: p.port,
            payload: (c, p.port, state.epoch, step),
        })
        .collect()
}

/// Calls the action of the flow. `with` is the place of a command in [`COMMANDS`], or a size.
pub(crate) fn act<L: Kind>(
    flow: &mut Flow<Payload, L>,
    shape: &Shape,
    outside: &Outside,
    (action, at, with): (Action, usize, usize),
) -> Result<Option<Ticket>, FlowError> {
    let c = ComponentId(at);
    match action {
        Action::Create => {
            let time = outside.time(at, flow.world().components[at].made + 1);
            let sent = sends(flow, outside, at);
            flow.create(c, time, sent)
        }
        Action::Take => return flow.take(shape.connections[at]).map(Some),
        Action::Process => {
            let ticket = flow.next_record(c).map(|next| next.ticket);
            let sent = sends(flow, outside, at);
            ticket.map_or(Err(NO_TICKET), |ticket| flow.process(ticket, sent))
        }
        Action::Hold => flow.hold(c),
        Action::Begin => flow.begin(c),
        Action::OpenStreams => flow.open_streams(c),
        Action::FinishLoad => flow.finish_load(c),
        Action::Restart => flow.restart(c),
        Action::FinishDrain => flow.finish_drain(c),
        Action::Recover => flow.recover(c),
        Action::Tick => flow.tick(),
        Action::Command => flow.command(c, COMMANDS[with]),
        Action::Failure => flow.failure(c),
        Action::StartAgain => flow.start_again(c),
        Action::Resize => {
            let size = std::num::NonZeroUsize::new(with).expect("a size that is not zero");
            flow.resize(shape.ports[at], size)
        }
        Action::RestartProcess | Action::Store | Action::Accept | Action::Crash => {
            L::own(flow, action, c)
        }
    }
    .map(|()| None)
}

/// The whole graph after a step, with what the models keep for the checks.
#[derive(Clone, Debug)]
struct Moment {
    world: World<Payload>,
    cover: Vec<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct Watch {
    pub(crate) shape: Shape,
    pub(crate) outside: Outside,
    pub(crate) ghost: Ghost,
    world: World<Payload>,
    disk: Option<Disk>,
    /// The graph after the step that the store had last, and after each step on the line.
    stored: Moment,
    line: VecDeque<Moment>,
}

impl Watch {
    pub(crate) fn new<L: Kind>(flow: &Flow<Payload, L>, outside: Outside) -> Self {
        let shape = Shape::of(flow.graph());
        let cover = vec![0; shape.links.len()];
        Self {
            ghost: Ghost {
                cover: cover.clone(),
                ..Ghost::default()
            },
            shape,
            outside,
            world: flow.world().clone(),
            disk: flow.log().as_logged().map(Disk::of),
            stored: Moment {
                world: flow.world().clone(),
                cover,
            },
            line: VecDeque::new(),
        }
    }

    pub(crate) fn disk(&self) -> Option<&Disk> {
        self.disk.as_ref()
    }

    /// The state that the watch saw last.
    pub(crate) fn view(&self) -> View<'_> {
        View::new(&self.shape, &self.outside, &self.world)
    }

    /// Gives the state of the flow as the properties see it. It is the one that the watch saw last.
    pub(crate) fn look<L: Kind, R>(
        &self,
        flow: &Flow<Payload, L>,
        look: impl FnOnce(&Seen) -> R,
    ) -> R {
        let asks = |action, at| {
            act(
                &mut flow.clone(),
                &self.shape,
                &self.outside,
                (action, at, 0),
            )
            .map(|_| ())
        };
        look(&Seen {
            v: self.view(),
            ghost: &self.ghost,
            log: self.disk.as_ref().zip(flow.log().as_logged()),
            asks: &asks,
        })
    }

    /// The names of the properties that do not hold.
    pub(crate) fn broken<L: Kind>(
        &self,
        flow: &Flow<Payload, L>,
        properties: &[&[Check]],
    ) -> Vec<String> {
        self.look(flow, |seen| {
            let all = properties.iter().flat_map(|list| list.iter());
            all.filter(|(_, holds)| !holds(seen))
                .map(|(name, _)| (*name).to_string())
                .collect()
        })
    }

    /// The component has changed in place, which is no step of the flow. The models have
    /// nothing of it, so this only gives each connection what it had, by its new place.
    pub(crate) fn changed_in_place<L: Kind>(
        &mut self,
        flow: &Flow<Payload, L>,
        component: usize,
        stay: &BTreeMap<usize, usize>,
    ) {
        let shape = Shape::of(flow.graph());
        let mut cover = vec![0; shape.links.len()];
        for (k, had) in self.shape.connections.iter().zip(&self.ghost.cover) {
            let mut k = *k;
            if k.from.component.0 == component {
                let Some(port) = stay.get(&k.from.port) else {
                    continue;
                };
                k.from.port = *port;
            }
            if k.reader.0 != component {
                let at = shape.connections.iter().position(|other| *other == k);
                cover[at.expect("a reader of a port that stays is connected")] = *had;
            }
        }
        self.ghost.cover = cover;
        self.shape = shape;
        self.world = flow.world().clone();
    }

    /// Goes on by one step of the flow. Returns what is wrong with the step
    /// itself and has no property of its own in the models.
    pub(crate) fn after<L: Kind>(&mut self, flow: &Flow<Payload, L>, step: Step) -> Vec<String> {
        let now = flow.world().clone();
        let disk = flow.log().as_logged().map(Disk::of);
        let before = std::mem::replace(&mut self.world, now);
        let disk_before = std::mem::replace(&mut self.disk, disk);
        let mut found = Vec::new();
        {
            let x = View::new(&self.shape, &self.outside, &before);
            let y = View::new(&self.shape, &self.outside, &self.world);
            let mut ghost = std::mem::take(&mut self.ghost);
            judge(&mut ghost, &x, &y, step);
            let counts = |r: usize| y.c(r).waited == x.c(r).waited + u64::from(x.waits_window(r));
            if matches!(step, Step::Of(Action::Tick, _)) && !x.all().all(counts) {
                found.push("c5_a_tick_counts_for_each_join_that_waits".to_string());
            }
            if let Some(disk) = &disk_before {
                judge_logged(&mut ghost, &x, &y, disk, step);
            }
            self.ghost = ghost;
        }
        for (p, buffer) in self.shape.ports.iter().zip(&self.world.buffers) {
            let sent = |epoch, step| (p.component.0, p.port, epoch, step);
            if buffer
                .records
                .iter()
                .any(|r| r.payload != sent(r.epoch, r.step))
            {
                found.push("c2_a_record_is_what_the_component_sent".to_string());
            }
        }
        if let (Some(log), Some(old), Some(new)) =
            (flow.log().as_logged(), disk_before, self.disk.clone())
        {
            found.extend(self.after_logged(log, &before, &old, &new, step));
        }
        found
    }

    /// L1, L4: the store and the line of writes have the whole graph as it was after each step.
    fn after_logged(
        &mut self,
        log: KeptLog<Payload, InMemory<Payload>>,
        before: &World<Payload>,
        old: &Disk,
        new: &Disk,
        step: Step,
    ) -> Vec<String> {
        let mut found = Vec::new();
        let now = |cover: &[u64]| Moment {
            world: self.world.clone(),
            cover: cover.to_vec(),
        };
        match step {
            Step::Of(Action::Store, _) => {
                if let Some(next) = self.line.pop_front() {
                    self.stored = next;
                }
            }
            Step::Of(Action::Crash, _) => {
                let restored = is_restored(&self.stored.world, &self.world, before.now);
                if !restored {
                    found.push("l4_a_crash_gives_the_graph_as_disk_has_it".to_string());
                }
                self.ghost.cover = self.stored.cover.clone();
                self.line.clear();
                self.stored = now(&self.ghost.cover);
            }
            _ if new.line > old.line => self.line.push_back(now(&self.ghost.cover)),
            _ if new.writes > old.writes => self.stored = now(&self.ghost.cover),
            _ => {}
        }
        let mut disk = log.store().stored().clone();
        let mut same = self.line.len() == new.line && is_stored(&self.stored.world, &disk);
        for (write, moment) in log.line().zip(&self.line) {
            disk.apply(write);
            same &= is_stored(&moment.world, &disk);
        }
        if !same {
            found.push("l1_disk_and_the_line_have_the_graph_after_each_step".to_string());
        }
        found
    }
}

/// A14: `disk` has all of the graph but what is in memory only.
fn is_stored(world: &World<Payload>, disk: &Stored<Payload>) -> bool {
    let components = world.components.iter().zip(disk.components.values());
    let readings = world.readings.iter().zip(disk.readings.values());
    disk.graph_time == world.now
        && disk.components.len() == world.components.len()
        && disk.readings.len() == world.readings.len()
        && disk.buffers.values().eq(&world.buffers)
        && components.into_iter().all(|(state, row)| {
            (row.switch, row.drain_at, row.phase, row.since, row.epoch)
                == (
                    state.switch,
                    state.drain_at,
                    state.phase,
                    state.since,
                    state.epoch,
                )
                && (row.steps, row.made, row.passed, row.lates)
                    == (state.steps, state.made, state.passed, state.lates)
        })
        && readings.into_iter().all(|(reading, row)| {
            (row.place, row.in_error, row.done) == (reading.place, reading.in_error, reading.done)
        })
}

/// L4, A16: the graph after a crash is as `disk` had it. A component that was loading begins its load again.
fn is_restored(disk: &World<Payload>, world: &World<Payload>, now: u64) -> bool {
    let ready = |phase| phase == Phase::Ready;
    let components = disk.components.iter().zip(&world.components);
    let buffers = disk.buffers.iter().zip(&world.buffers);
    let mut readings = disk.readings.iter().zip(&world.readings);
    world.now == now
        && components.into_iter().all(|(old, new)| {
            let drain_ended = old.switch == Switch::Draining && new.switch == Switch::Off;
            (old.epoch, old.steps, old.made, old.passed, old.lates)
                == (new.epoch, new.steps, new.made, new.passed, new.lates)
                && (old.switch == new.switch || drain_ended)
                && ready(old.phase) == ready(new.phase)
                && new.phase != Phase::Loading
                && !new.failed
                && !new.held
                && new.inside.is_empty()
        })
        && buffers.into_iter().all(|(old, new)| {
            let end = |b: &drasi_graph_flow::Buffer<Payload>| b.base + b.records.len() as u64;
            let kept = new
                .records
                .iter()
                .all(|record| old.records.contains(record));
            old.size == new.size && end(old) == end(new) && kept
        })
        && readings.all(|(old, new)| {
            old.in_error == new.in_error
                && new.read == new.done
                && ((old.place, old.done) == (new.place, new.done) || new.place == Place::None)
        })
}

/// The connections whose reader the step put in error.
fn newly_in_error(x: &View, y: &View) -> Vec<usize> {
    let new = |k: &usize| y.r(*k).in_error && !x.r(*k).in_error;
    x.connections().filter(new).collect()
}

fn judge(ghost: &mut Ghost, x: &View, y: &View, step: Step) {
    let mut broken = Vec::new();
    let mut mark = |rule: &'static str, is_broken: bool| {
        if is_broken {
            broken.push(rule);
        }
    };
    // `loadChecked`
    let cut = |c: usize| {
        let (old, new) = (x.c(c), y.c(c));
        (old.phase, new.phase) == (Phase::Loading, Phase::Ready)
            && (old.failed || new.failed || old.switch == Switch::Off || new.switch == Switch::Off)
    };
    // A crash completes no load: it gives back the state before the load began.
    let crashes = matches!(step, Step::Of(Action::Crash, _));
    mark("cut", !crashes && x.all().any(cut));
    if let Step::Of(action, at) = step {
        match action {
            Action::Create => {
                let state = x.c(at);
                mark(
                    "off",
                    state.switch != Switch::On || state.failed || state.held,
                );
            }
            Action::Take => {
                let taken: Vec<usize> = x
                    .connections()
                    .filter(|k| y.r(*k).read != x.r(*k).read)
                    .collect();
                let r = x.s.links[at].reader;
                let time = |k| x.up_next(k).map(|record| record.source_time);
                let earlier = |k: usize| x.firsts(r).iter().any(|(j, _)| time(*j) < time(k));
                mark("pick", taken != [at] || earlier(at));
                mark("window", x.is_lagging(r) && !x.window_is_over(r));
            }
            Action::Tick => {
                let waits = |r: &usize| y.c(*r).waited > x.c(*r).waited;
                mark(
                    "overdue",
                    x.all().filter(waits).any(|r| x.window_is_over(r)),
                );
            }
            Action::Process => {
                let left = |e: &&drasi_graph_flow::Entry| !y.c(at).inside.contains(e);
                let gone: Vec<_> = x.c(at).inside.iter().filter(left).collect();
                match gone[..] {
                    [entry] => judge_processed(ghost, x, at, *entry, &mut mark),
                    _ => mark("order", true),
                }
            }
            Action::Hold => mark("early", x.left_earlier(at)),
            Action::FinishDrain => {
                let left = |k: &usize| {
                    let next = x.record_of(*k, x.r(*k).done + 1);
                    x.placed(*k)
                        && next.is_some_and(|record| {
                            record.graph_time < x.c(at).drain_at && x.before_the_notice(at, record)
                        })
                };
                mark("undrained", x.s.inputs[at].iter().any(left));
            }
            Action::Begin | Action::OpenStreams | Action::FinishLoad => {
                let takes_its_place = match action {
                    Action::Begin => true,
                    Action::OpenStreams => x.s.loads_from_inputs(at),
                    _ => x.s.loads_from_provider(at),
                };
                for k in x.s.inputs[at].iter().filter(|_| takes_its_place) {
                    ghost.cover[*k] = x.end_of(*k);
                }
            }
            Action::StartAgain => ghost.used.starts += 1,
            Action::Resize => ghost.used.resizes += 1,
            Action::Crash => ghost.used.restarts += 1,
            Action::RestartProcess => {
                ghost.used.restarts += 1;
                ghost.cover.fill(0);
            }
            _ => {}
        }
        if matches!(action, Action::Create | Action::Process) {
            let unseen = |k: &usize| x.normal(x.s.links[*k].reader) && !x.slow(*k);
            mark("unseen", newly_in_error(x, y).iter().any(unseen));
        }
    }
    ghost.broke.extend(broken);
}

/// The faults of the model's `processed`.
fn judge_processed(
    ghost: &mut Ghost,
    x: &View,
    r: usize,
    entry: drasi_graph_flow::Entry,
    mark: &mut impl FnMut(&'static str, bool),
) {
    let k = entry.reading;
    let Some(record) = x.record_of(k, entry.number) else {
        mark("order", true);
        return;
    };
    let state = x.c(r);
    mark("order", entry.number != ghost.cover[k] + 1);
    mark("later", !x.before_the_notice(r, record));
    let drains = state.switch == Switch::Draining;
    mark("drain", drains && record.graph_time >= state.drain_at);
    let works = state.switch != Switch::Off
        && !state.failed
        && state.phase == Phase::Ready
        && !state.held
        && !x.has_lost(r)
        && !x.in_error(r);
    mark("off", !works);
    let sender = |k: usize| x.s.links[k].sender;
    let earlier = |j: &usize| {
        let next = x.record_of(*j, x.r(*j).done + 1);
        *j != k
            && sender(*j) == sender(k)
            && x.placed(*j)
            && next.is_some_and(|next| next.step < record.step)
    };
    mark("sender", x.s.inputs[r].iter().any(earlier));
    ghost.cover[k] = entry.number;
}

fn judge_logged(ghost: &mut Ghost, x: &View, y: &View, disk: &Disk, step: Step) {
    let Step::Of(action, at) = step else {
        return;
    };
    match action {
        Action::Begin if x.ahead_of_disk(disk, at) => {
            ghost.notes.insert("early");
        }
        Action::OpenStreams | Action::FinishLoad => {
            let takes_its_place = if action == Action::OpenStreams {
                x.s.loads_from_inputs(at)
            } else {
                x.s.loads_from_provider(at)
            };
            if takes_its_place && x.ahead_of_disk(disk, at) {
                ghost.notes.insert("early");
            }
        }
        Action::Create | Action::Process | Action::Resize => {
            let lost = |k: &usize| !disk.has(x, x.s.links[*k].port, x.r(*k).done + 1);
            if newly_in_error(x, y).iter().any(lost) {
                ghost.notes.insert("unstored");
            }
        }
        Action::Crash if disk.line > 0 => {
            ghost.notes.insert("undone");
        }
        _ => {}
    }
}

/// How often something came in the scripts, by its name.
#[derive(Clone, Debug, Default)]
pub(crate) struct Counts(pub(crate) BTreeMap<String, u64>);

impl Counts {
    pub(crate) fn add(&mut self, name: impl Into<String>, n: u64) {
        *self.0.entry(name.into()).or_default() += n;
    }

    pub(crate) fn join(&mut self, other: Self) {
        for (name, n) in other.0 {
            self.add(name, n);
        }
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

/// Looks at a flow with the states of its components.
#[derive(Clone, Debug)]
pub(crate) struct JointWatch {
    pub(crate) watch: Watch,
    pub(crate) around: Around,
}

const NOTHING: Report = Report {
    lifecycle: Lifecycle::NotInGraph,
    object: None,
};

impl JointWatch {
    pub(crate) fn new<L: Kind>(code: &GraphFlow<Payload, L>, outside: Outside) -> Self {
        let definitions = code.flow().graph().components();
        let on: Vec<bool> = definitions.map(|(_, d)| d.switched_on).collect();
        let n = on.len();
        let connections = code.flow().graph().connections().count();
        Self {
            watch: Watch::new(code.flow(), outside),
            around: Around {
                reports: vec![NOTHING; n],
                before: vec![Lifecycle::NotInGraph; n],
                had_object: vec![false; n],
                switch_then: vec![Switch::Off; n],
                first_on: on.clone(),
                on,
                stopped: vec![false; n],
                in_step: true,
                settled: None,
                requests: None,
                faults: 0,
                retries: vec![0; n],
                by_request: vec![false; n],
                failed: vec![false; n],
                early: BTreeSet::new(),
                built: vec![false; n],
                commands: 0,
                crashes: 0,
                erasures: 0,
                went_on: BTreeSet::new(),
                says: vec![Says::default(); n],
                at_pause: BTreeSet::new(),
                cut: vec![None; connections],
                owed: BTreeSet::new(),
                owed_all: BTreeSet::new(),
            },
        }
    }

    pub(crate) fn look<L: Kind, R>(
        &self,
        code: &GraphFlow<Payload, L>,
        look: impl FnOnce(&JointSeen) -> R,
    ) -> R {
        let all = || (0..self.watch.shape.n).map(ComponentId);
        let joint = |c| *code.joint(c).expect("a component of the graph");
        let joints: Vec<_> = all().map(joint).collect();
        let born: Vec<u64> = all().map(|c| L::born(code, c)).collect();
        self.watch.look(code.flow(), |seen| {
            look(&JointSeen {
                seen,
                joints: &joints,
                born: &born,
                around: &self.around,
            })
        })
    }

    /// The components that the flow has not followed yet: the model's `behind`.
    pub(crate) fn behind<L: Kind>(&self, code: &GraphFlow<Payload, L>) -> Vec<usize> {
        self.look(code, |j| {
            let all = 0..self.watch.shape.n;
            all.filter(|c| j.is_behind(*c)).collect()
        })
    }

    /// The names of the properties that do not hold.
    pub(crate) fn broken<L: Kind>(
        &self,
        code: &GraphFlow<Payload, L>,
        properties: &[JointCheck],
    ) -> Vec<String> {
        let shared: &[&[Check]] = if L::LOGGED {
            &[SHARED, LOGGED]
        } else {
            &[SHARED]
        };
        // These two say again what the lists above say, without the name.
        let again = ["the_rules_of_the_flow_hold", "the_rules_of_the_log_hold"];
        let mut found = self.watch.broken(code.flow(), shared);
        found.extend(self.look(code, |j| {
            let own = properties.iter().filter(|(name, _)| !again.contains(name));
            let broken = own.filter(|(_, holds)| !holds(j));
            broken
                .map(|(name, _)| (*name).to_string())
                .collect::<Vec<_>>()
        }));
        // G7, G10: the flow names the senders that a component waits for, each once.
        let awaited = self.look(code, |j| {
            j.v().all().map(|c| j.awaited(c)).collect::<Vec<_>>()
        });
        for (c, wanted) in awaited.into_iter().enumerate() {
            let named = code.senders_without_an_object(ComponentId(c));
            if named != Ok(wanted.iter().copied().map(ComponentId).collect()) {
                found.push(format!("{c} waits for the object of {wanted:?}: {named:?}"));
            }
        }
        // S1, G5: the flow knows who leaves for good.
        let (around, all) = (&self.around, 0..self.watch.shape.n);
        for c in all.filter(|_| around.in_step) {
            let leaves = self.look(code, |j| (j.v().c(c).leaves, j.leaves_for_good(c)));
            if leaves.0 != leaves.1 {
                let (flow, model) = leaves;
                found.push(format!(
                    "{c} leaves for good: {model}, and the flow: {flow}"
                ));
            }
        }
        found
    }

    /// The witnesses that this state is one of, as `witness <name>`.
    pub(crate) fn reached<L: Kind>(
        &self,
        code: &GraphFlow<Payload, L>,
        witnesses: &[JointCheck],
    ) -> Vec<String> {
        self.look(code, |j| {
            let broken = witnesses.iter().filter(|(_, never)| !never(j));
            broken.map(|(name, _)| format!("witness {name}")).collect()
        })
    }

    /// What the models note of a removal before each step (P5).
    pub(crate) fn notes<L: Kind>(&mut self, code: &GraphFlow<Payload, L>) {
        let owed = self.look(code, |j| (j.owed_now(), j.owed_all_now()));
        (self.around.owed, self.around.owed_all) = owed;
    }

    /// What the models note of a component that a change stops at once, before the flow follows
    /// it. `flow` and `begins_again` are what the flow has to do.
    pub(crate) fn cuts<L: Kind>(
        &mut self,
        code: &GraphFlow<Payload, L>,
        c: usize,
        flow: Option<Command>,
        begins_again: bool,
    ) {
        self.around.cut = self.look(code, |j| j.cut_after(c, flow, begins_again));
    }

    /// What the states say now. The flow has followed the components that are not `behind`.
    pub(crate) fn says(&mut self, says: Vec<Says>, behind: &[usize]) {
        for (c, says) in says.iter().enumerate().filter(|(c, _)| !behind.contains(c)) {
            if says.paused {
                self.around.at_pause.insert(c);
            } else {
                self.around.at_pause.remove(&c);
            }
        }
        self.around.says = says;
    }

    /// What the models note when a component takes its place (G10). The caller then calls [`Watch::after`].
    pub(crate) fn takes_a_step(&mut self, step: Step) {
        let Step::Of(Action::Begin | Action::FinishLoad, c) = step else {
            return;
        };
        let mut senders = self.watch.shape.senders[c].iter();
        if senders.any(|d| self.around.reports[*d].object.is_none()) {
            self.around.early.insert(c);
        }
    }

    /// A step of the states: what the graph says now of each component.
    pub(crate) fn states<L: Kind>(&mut self, code: &GraphFlow<Payload, L>, reports: Vec<Report>) {
        let before = std::mem::replace(&mut self.around.reports, reports);
        self.around.before = before.iter().map(|report| report.lifecycle).collect();
        self.around.had_object = before.iter().map(|r| r.object.is_some()).collect();
        let components = &code.flow().world().components;
        self.around.switch_then = components.iter().map(|c| c.switch).collect();
    }

    /// What the models' `follow` is about to do for a component. The caller then calls [`Watch::after`].
    pub(crate) fn follows<L: Kind>(&mut self, code: &GraphFlow<Payload, L>, c: usize) {
        let (object, error, keeps) =
            self.look(code, |j| (j.object_event(c), j.error_event(c), j.keeps(c)));
        match object {
            Some("erased") => self.around.erasures += 1,
            Some("new") if L::LOGGED && keeps => {
                self.around.went_on.insert(c);
            }
            _ => {}
        }
        self.watch.ghost.used.starts += u64::from(error == Some("end"));
    }

    /// LG4: no component has an object any more. LG5: each stays in the graph.
    pub(crate) fn crashed(&mut self) {
        for report in &mut self.around.reports {
            report.object = None;
            if report.lifecycle != Lifecycle::NotInGraph {
                report.lifecycle = Lifecycle::AtRest;
            }
        }
        self.around.before = self.around.reports.iter().map(|r| r.lifecycle).collect();
        self.around.had_object.fill(false);
        self.around.crashes += 1;
        self.around.at_pause.clear();
        self.around.cut.fill(None);
        self.around.owed.clear();
        self.around.owed_all.clear();
    }

    pub(crate) fn commanded(&mut self, c: usize, command: Command) {
        if command == Command::Start && self.around.reports[c].lifecycle == Lifecycle::Running {
            // It works again.
            for k in &self.watch.shape.inputs[c] {
                self.around.cut[*k] = None;
            }
        }
        self.around.on[c] = command == Command::Start;
        self.around.stopped[c] = command == Command::Stop;
        self.around.commands += 1;
    }
}
