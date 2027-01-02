// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The properties of `mcg.qnt`, `lcg.qnt`, `graph_flow.qnt` and
//! `graph_flow_logged.qnt` that say something of one state, each as a function
//! with the model's name. The comment of the property in the model says what it
//! protects and which rules it tests. The tests at the end compare the lists here
//! with the models: every `val` and every `temporal` of them is in one.
//!
//! Some of them read what a step broke (`broke`, `notes`) or what the state of a
//! reader holds (`cover`), which the models keep for their checks only.
//! `watch.rs` keeps the same for the flow. A witness says that something never
//! happens, and is expected to be broken: it is no property, but a state that the
//! scripts must reach.

use std::collections::BTreeSet;

use drasi_graph_flow::{
    Action, Command, FlowError, Joint, Lifecycle, Phase, Place, Report, Switch,
};

use crate::logged_run::InMemory;
use crate::model_run::Payload;
use crate::store::KeptLog;
use crate::view::{Disk, View};

mod removals;
use removals::*;
pub(crate) use removals::{Cut, Says};

/// What the models' `used` counts.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Used {
    pub(crate) restarts: u64,
    pub(crate) starts: u64,
    pub(crate) resizes: u64,
}

/// What the models keep for their checks only.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ghost {
    /// The rules that a step broke.
    pub(crate) broke: BTreeSet<&'static str>,
    pub(crate) notes: BTreeSet<&'static str>,
    /// The last record of each port that the state of the reader holds.
    pub(crate) cover: Vec<u64>,
    pub(crate) used: Used,
}

/// Asks the flow for an action, on a copy of it.
pub(crate) type Asks<'a> = &'a dyn Fn(Action, usize) -> Result<(), FlowError>;

/// One state of a flow, with all that a property can ask about it.
pub(crate) struct Seen<'a> {
    pub(crate) v: View<'a>,
    pub(crate) ghost: &'a Ghost,
    pub(crate) log: Option<(&'a Disk, KeptLog<'a, Payload, InMemory<Payload>>)>,
    pub(crate) asks: Asks<'a>,
}

impl Seen<'_> {
    fn broke(&self, rule: &str) -> bool {
        self.ghost.broke.contains(rule)
    }

    fn logged(&self) -> (&Disk, KeptLog<'_, Payload, InMemory<Payload>>) {
        self.log.expect("a logged graph")
    }

    /// Nothing more can happen in the flow by itself, and the store has all.
    pub(crate) fn is_busy(&self) -> bool {
        self.v.busy() || self.disk_is_behind()
    }

    fn disk_is_behind(&self) -> bool {
        let behind = |disk: &Disk| disk.line > 0 || !disk.all_accepted(self.v.s, |c| disk.made[c]);
        self.log.is_some_and(|(disk, _)| behind(disk))
    }

    fn all_accepted(&self) -> bool {
        let accepted = |(disk, _): (&Disk, _)| disk.all_accepted(self.v.s, |c| self.v.c(c).made);
        self.log.is_none_or(accepted)
    }
}

/// What the harness knows of the graph around a flow with states: the last
/// report of each component and what the user and the environment did.
#[derive(Clone, Debug)]
pub(crate) struct Around {
    pub(crate) reports: Vec<Report>,
    /// The state of each component before the last step of a state.
    pub(crate) before: Vec<Lifecycle>,
    /// Whether each component had an object before that step.
    pub(crate) had_object: Vec<bool>,
    /// The switch of the flow in the moment of that step.
    pub(crate) switch_then: Vec<Switch>,
    /// G3: each switch as the user set it.
    pub(crate) on: Vec<bool>,
    pub(crate) first_on: Vec<bool>,
    /// F2: the last command of the user for the component was a stop. The model's `stopped`.
    pub(crate) stopped: Vec<bool>,
    /// The model's `inStep`: the flow has followed every component.
    pub(crate) in_step: bool,
    /// The graph has no step of its own to take. A recorded run does not say it.
    pub(crate) settled: Option<bool>,
    /// None: a recorded run does not say it.
    pub(crate) requests: Option<u64>,
    pub(crate) faults: u64,
    pub(crate) retries: Vec<u64>,
    /// The component is stopped by request.
    pub(crate) by_request: Vec<bool>,
    /// The component has failed, and no `stop` is under way.
    pub(crate) failed: Vec<bool>,
    /// The components that took their place while a sender had no object (G10). The model's `early`.
    pub(crate) early: BTreeSet<usize>,
    /// The component was built since it was added.
    pub(crate) built: Vec<bool>,
    pub(crate) commands: u64,
    pub(crate) crashes: u64,
    pub(crate) erasures: u64,
    pub(crate) went_on: BTreeSet<usize>,
    /// What the states say of each component beside its report.
    pub(crate) says: Vec<Says>,
    /// The components that are paused, as far as the flow has followed them. The model's `atPause`.
    pub(crate) at_pause: BTreeSet<usize>,
    /// For each connection.
    pub(crate) cut: Vec<Cut>,
    /// P5: the connections on which a component has still to process something because of a
    /// removal, and those on which that is everything that the sender sends.
    pub(crate) owed: BTreeSet<usize>,
    pub(crate) owed_all: BTreeSet<usize>,
}

/// One state of a flow with the states of the components.
pub(crate) struct JointSeen<'a> {
    pub(crate) seen: &'a Seen<'a>,
    pub(crate) joints: &'a [Joint],
    pub(crate) born: &'a [u64],
    pub(crate) around: &'a Around,
}

impl JointSeen<'_> {
    pub(crate) fn v(&self) -> &View<'_> {
        &self.seen.v
    }

    fn lifecycle(&self, c: usize) -> Lifecycle {
        self.around.reports[c].lifecycle
    }

    fn runs(&self, c: usize) -> bool {
        self.lifecycle(c) == Lifecycle::Running
    }

    fn stops(&self, c: usize) -> bool {
        matches!(self.lifecycle(c), Lifecycle::Stopping { .. })
    }

    fn switch(&self, c: usize) -> Switch {
        self.v().c(c).switch
    }

    fn has_object(&self, c: usize) -> bool {
        self.around.reports[c].object.is_some()
    }

    fn all(&self, test: impl Fn(usize) -> bool) -> bool {
        self.v().all().all(test)
    }

    fn any(&self, test: impl Fn(usize) -> bool) -> bool {
        self.v().all().any(test)
    }

    fn all_run(&self) -> bool {
        self.all(|c| self.runs(c))
    }

    fn all_done(&self) -> bool {
        self.all(|c| self.v().up_to_date(c))
    }

    fn at_rest(&self) -> bool {
        self.around.in_step && !self.is_busy() && self.around.settled != Some(false)
    }

    /// G10: the model's `withoutAnObject`.
    fn without_an_object(&self, c: usize) -> Vec<usize> {
        let senders = self.v().s.senders[c].iter().copied();
        let without = senders.filter(|d| self.joints[*d].object.is_none());
        without.collect()
    }

    /// G10: the model's `waitsForAnObject`.
    pub(crate) fn waits_for_an_object(&self, c: usize) -> bool {
        !self.v().s.loads_from_inputs(c) && !self.without_an_object(c).is_empty()
    }

    /// The senders that the flow must name for a component that has not its place yet.
    pub(crate) fn awaited(&self, c: usize) -> Vec<usize> {
        if self.v().c(c).phase == Phase::Ready || !self.waits_for_an_object(c) {
            return Vec::new();
        }
        self.without_an_object(c)
    }

    /// The component is Running with its switch on, and waits under G10. The model's `waitsToBegin`.
    fn waits_to_begin(&self, c: usize) -> bool {
        self.runs(c)
            && self.switch(c) == Switch::On
            && self.v().c(c).phase != Phase::Ready
            && !self.v().in_error(c)
            && self.waits_for_an_object(c)
    }

    /// A15, G10: a reaction takes its place only when the store has the starting data of its
    /// sender. So it waits too while that one waits for an object before it can finish its load.
    fn waits_for_a_load(&self, c: usize) -> bool {
        let waits =
            |d: &usize| self.v().c(*d).phase == Phase::Loading && self.waits_for_an_object(*d);
        let logged = self.seen.log.as_ref();
        logged.is_some_and(|(disk, _)| disk.reactions.contains(&c))
            && self.v().s.senders[c].iter().any(waits)
    }

    /// The model's `waitToBegin`, of a component whose next step is to take its place.
    fn waits_for_its_place(&self, c: usize) -> bool {
        self.waits_for_an_object(c) || self.waits_for_a_load(c)
    }

    /// The model's `busyFlow`: a component that waits for its place is not busy.
    fn busy_flow(&self) -> bool {
        self.v()
            .busy_but(|c| self.waits_for_its_place(c), |_| false)
    }

    /// The model's `busyFlow`, and `flowIsBusy` of the logged graph.
    pub(crate) fn is_busy(&self) -> bool {
        self.busy_flow() || self.seen.disk_is_behind()
    }

    /// The user has the switch of the component off, or it is in the graph and
    /// is not Running. For the second the model also asks for a cause in the list
    /// of `component_state`, which the flow does not have.
    fn has_a_named_cause(&self, d: usize) -> bool {
        if self.runs(d) {
            return !self.around.on[d];
        }
        self.lifecycle(d) != Lifecycle::NotInGraph
    }

    fn work_is_done(&self) -> bool {
        let stored = self.seen.log.is_none_or(|(disk, _)| disk.line == 0);
        self.around.in_step && self.all_run() && self.all_done() && stored
    }

    fn epoch(&self, c: usize) -> u64 {
        self.v().c(c).epoch
    }

    fn begun_a_second_time(&self) -> Vec<usize> {
        self.v().all().filter(|c| self.epoch(*c) >= 2).collect()
    }

    fn waits_for_a_sender(&self, c: usize) -> bool {
        self.runs(c) && self.switch(c) == Switch::On && self.v().c(c).held
    }

    /// A connection for which something is so, of its sender and its reader.
    fn any_connection(&self, test: impl Fn(usize, usize) -> bool) -> bool {
        let mut links = self.v().s.links.iter();
        links.any(|l| test(l.sender, l.reader))
    }

    fn holds_a_place(&self, c: usize) -> bool {
        self.v().s.inputs[c].iter().any(|k| {
            let reading = self.v().r(*k);
            reading.place != Place::None || reading.in_error
        })
    }

    // ---- What the models' `follow` has to do for a component

    pub(crate) fn flow_event(&self, c: usize) -> Option<Command> {
        flow_event(self.lifecycle(c), self.switch(c), self.around.on[c])
    }

    /// The model's `objectEvent`: "gone", "new" or "erased".
    pub(crate) fn object_event(&self, c: usize) -> Option<&'static str> {
        let kept = self.seen.log.is_some() && (self.born[c] != 0 || self.holds_a_place(c));
        match (self.joints[c].object.is_some(), self.has_object(c)) {
            (true, false) => Some("gone"),
            (false, true) => Some("new"),
            _ => (self.lifecycle(c) == Lifecycle::NotInGraph && kept).then_some("erased"),
        }
    }

    /// The model's `errorEvent`: "end" or "fail".
    pub(crate) fn error_event(&self, c: usize) -> Option<&'static str> {
        let first = self.flow_event(c).is_some() || self.object_event(c).is_some();
        if first || !self.runs(c) || !self.v().in_error(c) {
            return None;
        }
        Some(if self.joints[c].failed_for_its_error {
            "end"
        } else {
            "fail"
        })
    }

    pub(crate) fn is_behind(&self, c: usize) -> bool {
        self.flow_event(c).is_some()
            || self.object_event(c).is_some()
            || self.error_event(c).is_some()
    }

    /// The model's `keeps`: the graph has the beginning of the component.
    pub(crate) fn keeps(&self, c: usize) -> bool {
        self.born[c] != 0 && self.epoch(c) >= self.born[c]
    }
}

/// The models' `flowEvent`.
fn flow_event(state: Lifecycle, switch: Switch, on: bool) -> Option<Command> {
    let runs = state == Lifecycle::Running;
    let may_drain = runs || state == (Lifecycle::Stopping { abort: false });
    match switch {
        Switch::On if runs => None,
        Switch::On if may_drain => Some(Command::Drain),
        Switch::On => Some(Command::Stop),
        Switch::Draining if may_drain => None,
        Switch::Draining => Some(Command::Stop),
        Switch::Off => (runs && on).then_some(Command::Start),
    }
}

// ---- The properties that both graphs have

fn every_position_is_inside_its_buffer(s: &Seen) -> bool {
    s.v.connections().filter(|k| s.v.placed(*k)).all(|k| {
        let (reading, base) = (s.v.r(k), s.v.w.buffers[s.v.s.links[k].port].base);
        base <= reading.done && reading.done <= reading.read && reading.read <= s.v.end_of(k)
    })
}

fn no_buffer_is_over_its_size(s: &Seen) -> bool {
    s.v.ports().all(|p| s.v.len(p) <= s.v.w.buffers[p].size)
}

fn a_buffer_keeps_what_a_reader_has_not_processed(s: &Seen) -> bool {
    s.v.ports().all(|p| {
        let mut readers = s.v.s.readers[p]
            .iter()
            .filter(|k| s.v.placed(**k))
            .peekable();
        if readers.peek().is_none() {
            return s.v.len(p) == 0;
        }
        readers.any(|k| s.v.r(*k).done == s.v.w.buffers[p].base)
    })
}

fn a_reader_gets_each_record_once_and_in_order(s: &Seen) -> bool {
    let mut placed = s.v.connections().filter(|k| s.v.placed(*k));
    !s.broke("order") && placed.all(|k| s.ghost.cover[k] == s.v.r(k).done)
}

fn the_inside_buffer_keeps_the_order_of_each_port(s: &Seen) -> bool {
    s.v.all().all(|r| {
        let inside = &s.v.c(r).inside;
        // The code has a place of a connection where the model has the connection, so it must be one of the component.
        inside.iter().all(|e| s.v.s.inputs[r].contains(&e.reading))
            && s.v.s.inputs[r].iter().all(|k| {
                let mine = inside.iter().filter(|e| e.reading == *k).map(|e| e.number);
                mine.eq(s.v.r(*k).done + 1..=s.v.r(*k).read)
            })
    })
}

fn the_join_takes_the_earliest_source_time(s: &Seen) -> bool {
    !s.broke("pick")
}

/// The join takes a record while another sender lags only after one of the records that it can take has been
/// there for its window, in which the join worked.
fn the_join_waits_its_window_for_a_sender_that_lags(s: &Seen) -> bool {
    !s.broke("window")
}

/// No record that the join can take waits for a sender that lags longer than its window, in which the join worked.
fn no_record_waits_longer_than_its_window(s: &Seen) -> bool {
    !s.broke("overdue")
}

/// Time passes for a record from its arrival, also while its reader is in a step. This asks the flow itself. In
/// a logged graph every action can wait for the store (L2).
fn time_passes_while_a_record_is_young(s: &Seen) -> bool {
    !s.v.a_record_is_young()
        || match (s.asks)(Action::Tick, 0) {
            Ok(()) => s.v.can_tick(),
            Err(error) => s.log.is_some() && error.waits_for_the_store(),
        }
}

fn the_join_keeps_the_order_of_each_sender(s: &Seen) -> bool {
    let in_order = |r: usize| {
        let steps: Vec<(usize, Option<u64>)> =
            s.v.c(r)
                .inside
                .iter()
                .map(|e| {
                    let record = s.v.record_of(e.reading, e.number);
                    (s.v.s.links[e.reading].sender, record.map(|r| r.step))
                })
                .collect();
        steps.iter().enumerate().all(|(i, (sender, step))| {
            let mut after = steps[i + 1..].iter().filter(|(other, _)| other == sender);
            step.is_some() && after.all(|(_, later)| step <= later)
        })
    };
    !s.broke("sender") && s.v.all().all(in_order)
}

fn a_buffer_holds_only_records_of_the_present_epoch(s: &Seen) -> bool {
    s.v.ports().all(|p| {
        let buffer = &s.v.w.buffers[p];
        let epoch = s.v.c(s.v.s.ports[p].component.0).epoch;
        let numbers = buffer.records.iter().map(|r| r.number);
        buffer.records.iter().all(|r| r.epoch == epoch) && numbers.eq(buffer.base + 1..=s.v.end(p))
    })
}

fn a_component_that_does_not_process_holds_nothing_read(s: &Seen) -> bool {
    s.v.all().filter(|r| !s.v.normal(*r)).all(|r| {
        let mut inputs = s.v.s.inputs[r].iter().map(|k| s.v.r(*k));
        s.v.c(r).inside.is_empty() && inputs.all(|reading| reading.read == reading.done)
    })
}

fn after_a_notice_only_earlier_records_are_processed(s: &Seen) -> bool {
    !s.broke("later")
}

fn a_component_waits_only_after_it_processed_what_was_logged_before(s: &Seen) -> bool {
    !s.broke("early")
}

fn a_component_with_one_sender_that_waits_has_nothing_left(s: &Seen) -> bool {
    s.v.all().all(|c| {
        !s.v.c(c).held
            || s.v.s.senders[c].len() != 1
            || s.v.s.inputs[c]
                .iter()
                .all(|k| !s.v.placed(*k) || s.v.r(*k).done == s.v.end_of(*k))
    })
}

fn the_graph_knows_when_a_component_ceased(s: &Seen) -> bool {
    s.v.all().all(|c| {
        let state = s.v.c(c);
        let ceased = state.switch == Switch::Off
            || state.failed
            || state.phase != Phase::Ready
            || state.held
            || s.v.has_lost(c)
            || s.v.in_error(c);
        ceased == state.since.is_some() && state.since.is_none_or(|since| since <= s.v.w.now)
    })
}

fn a_component_waits_only_while_a_sender_is_not_normal(s: &Seen) -> bool {
    s.v.all().all(|r| !s.v.c(r).held || s.v.sender_ceased(r))
}

/// This asks the flow itself. In a logged graph the step can wait for the store (L2, L6).
fn a_sender_never_waits_for_a_reader(s: &Seen) -> bool {
    s.v.all()
        .filter(|c| s.v.normal(*c) && s.v.has_step(*c))
        .all(|c| {
            let step = if s.v.s.is_source(c) {
                Action::Create
            } else {
                Action::Process
            };
            match (s.asks)(step, c) {
                Ok(()) => true,
                Err(error) => s.log.is_some() && error.waits_for_the_store(),
            }
        })
}

fn a_reader_in_error_has_no_place_on_the_input_that_caused_it(s: &Seen) -> bool {
    let mut off = s.v.connections().filter(|k| s.v.r(*k).in_error);
    off.all(|k| {
        let (place, reader) = (s.v.r(k).place, s.v.s.links[k].reader);
        place == Place::Lost || (place == Place::None && s.v.c(reader).phase == Phase::New)
    })
}

/// This asks the flow itself.
fn the_graph_never_starts_a_component_that_is_in_error(s: &Seen) -> bool {
    const BY_ITSELF: [Action; 7] = [
        Action::Create,
        Action::Process,
        Action::Hold,
        Action::Begin,
        Action::OpenStreams,
        Action::FinishLoad,
        Action::Restart,
    ];
    s.v.all().filter(|c| s.v.in_error(*c)).all(|c| {
        let mut inputs = s.v.s.inputs[c].iter();
        BY_ITSELF.iter().all(|action| (s.asks)(*action, c).is_err())
            && inputs.all(|k| (s.asks)(Action::Take, *k).is_err())
    })
}

fn only_a_reader_that_processes_is_called_slow(s: &Seen) -> bool {
    s.v.connections().filter(|k| s.v.slow(*k)).all(|k| {
        let p = s.v.s.links[k].port;
        s.v.normal(s.v.s.links[k].reader)
            && s.v.placed(k)
            && s.v.end(p) - s.v.r(k).done == s.v.w.buffers[p].size as u64
    })
}

fn a_reader_that_processes_is_called_slow_before_a_push_takes_its_place(s: &Seen) -> bool {
    !s.broke("unseen")
}

fn a_reader_that_is_not_ready_has_no_position(s: &Seen) -> bool {
    s.v.all().all(|r| {
        let state = s.v.c(r);
        state.phase == Phase::Ready
            || (state.phase == Phase::Loading && s.v.s.loads_from_inputs(r))
            || (s.v.s.inputs[r].iter().all(|k| !s.v.placed(*k)) && state.inside.is_empty())
    })
}

fn loads_from_its_inputs(s: &Seen, r: usize) -> bool {
    s.v.c(r).phase == Phase::Loading && s.v.s.loads_from_inputs(r)
}

fn a_reader_that_loads_keeps_its_position(s: &Seen) -> bool {
    let mut loading = s.v.all().filter(|r| loads_from_its_inputs(s, *r));
    loading.all(|r| {
        let state = s.v.c(r);
        s.v.s.inputs[r].iter().all(|k| s.v.placed(*k))
            && state.steps == 0
            && state.inside.is_empty()
    })
}

fn a_component_loads_only_from_senders_that_can_give_their_state(s: &Seen) -> bool {
    let mut loading = s.v.all().filter(|r| loads_from_its_inputs(s, *r));
    loading.all(|r| s.v.s.senders[r].iter().all(|d| s.v.serves(*d)))
}

fn a_drain_runs_only_where_there_is_something_to_finish(s: &Seen) -> bool {
    s.v.all().all(|c| {
        let state = s.v.c(c);
        state.switch != Switch::Draining
            || (state.phase == Phase::Ready && !s.v.has_lost(c) && !state.held)
    })
}

fn a_component_that_starts_again_has_nothing_left(s: &Seen) -> bool {
    s.v.all().all(|r| {
        s.v.c(r).phase != Phase::New
            || (s.v.c(r).steps == 0
                && s.v.s.outputs[r].iter().all(|p| s.v.len(*p) == 0)
                && s.v.s.inputs[r].iter().all(|k| !s.v.placed(*k)))
    })
}

fn only_a_normal_component_handles_data(s: &Seen) -> bool {
    !s.broke("off")
}

fn a_drain_takes_only_what_waited_when_it_was_asked(s: &Seen) -> bool {
    !s.broke("drain")
}

fn a_drain_processes_all_that_was_logged_before_it_was_asked(s: &Seen) -> bool {
    !s.broke("undrained")
}

fn a_load_that_was_cut_is_not_complete(s: &Seen) -> bool {
    !s.broke("cut")
}

fn the_notice_goes_on_down_the_graph(s: &Seen) -> bool {
    let ceased = |c: usize| s.v.c(c).since.is_some();
    let goes_on = |d: usize| !ceased(d) || s.v.is_over(d);
    let mut readers = s.v.all().filter(|r| !ceased(*r));
    readers.all(|r| s.v.s.senders[r].iter().all(|d| goes_on(*d))) || s.v.busy()
}

/// The two models each have one with this name. In the logged graph the store must have all too.
fn when_nothing_more_can_happen_the_work_is_done(s: &Seen) -> bool {
    (s.v.work_is_done() && s.all_accepted()) || s.is_busy()
}

/// The property of the example graph `process_restart`. It holds on every memory graph.
fn the_restart_of_the_process_ends_every_error(s: &Seen) -> bool {
    s.ghost.used.restarts == 0
        || s.v.ports().any(|p| s.v.end(p) != 0)
        || s.v.w.readings.iter().all(|reading| !reading.in_error)
}

/// The property of the example graph `two_ports`, and only of that graph.
fn the_count_of_late_records_is_right(s: &Seen) -> bool {
    (s.v.c(1).steps < 5 || s.v.c(1).lates == 2) && (s.v.c(2).steps < 2 || s.v.c(2).lates == 1)
}

// ---- The properties of the logged graph

fn the_line_of_writes_holds_every_step_in_order(s: &Seen) -> bool {
    let (_, log) = s.logged();
    let mut last = log.store().stored().clone();
    let far = |stored: &drasi_graph_flow::Stored<Payload>| -> Vec<(u64, u64)> {
        let rows = stored.components.values();
        rows.map(|row| (row.made, row.epoch)).collect()
    };
    let mut before = far(&last);
    for write in log.line() {
        last.apply(write);
        let now = far(&last);
        let goes_back = |(old, new): (&(u64, u64), &(u64, u64))| old.0 > new.0 || old.1 > new.1;
        if before.iter().zip(&now).any(goes_back) {
            return false;
        }
        before = now;
    }
    let same = |c: usize, row: &drasi_graph_flow::StoredComponent| {
        let state = s.v.c(c);
        (row.made, row.steps, row.epoch, row.switch)
            == (state.made, state.steps, state.epoch, state.switch)
            && (row.phase == Phase::Ready) == (state.phase == Phase::Ready)
    };
    last.components.len() == s.v.s.n
        && last
            .components
            .values()
            .enumerate()
            .all(|(c, row)| same(c, row))
        && last.buffers.values().enumerate().all(|(p, buffer)| {
            buffer.base + buffer.records.len() as u64 == s.v.end(p)
                && buffer.size == s.v.w.buffers[p].size
        })
        && last.readings.values().enumerate().all(|(k, row)| {
            let reading = s.v.r(k);
            row.in_error == reading.in_error
                && (s.v.c(s.v.s.links[k].reader).phase != Phase::Ready
                    || (row.place, row.done) == (reading.place, reading.done))
        })
}

fn disk_is_never_more_than_ahead_steps_behind(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    disk.line <= disk.ahead
}

fn a_change_is_accepted_only_when_disk_has_it(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    s.v.all().all(|c| disk.accepted[c] <= disk.made[c])
}

fn a_reaction_is_given_only_what_disk_has(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    let has = |k: usize| disk.has(&s.v, s.v.s.links[k].port, s.v.r(k).read);
    !s.ghost.notes.contains("early")
        && disk.reactions.iter().all(|r| {
            let mut placed = s.v.s.inputs[*r].iter().filter(|k| s.v.placed(**k));
            placed.all(|k| has(*k))
        })
}

fn a_reader_loses_its_place_only_for_what_disk_has(s: &Seen) -> bool {
    !s.ghost.notes.contains("unstored")
}

fn no_accepted_change_is_taken_back(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    s.v.all().all(|c| disk.accepted[c] <= s.v.c(c).made)
}

// ---- The properties of the flow with the states of the components

fn data_flows_only_through_a_running_component(j: &JointSeen) -> bool {
    !j.around.in_step
        || j.all(|c| {
            (j.switch(c) == Switch::On) == (j.runs(c) && j.around.on[c])
                && (j.switch(c) != Switch::Draining || j.runs(c) || j.stops(c))
        })
}

/// The model says it of a run without a command. The harness knows every command, so this says it of every run.
fn the_switch_is_the_users(j: &JointSeen) -> bool {
    j.all(|c| j.joints[c].on == j.around.on[c])
        && (j.around.commands > 0 || j.around.on == j.around.first_on)
}

fn the_rules_of_the_flow_hold(j: &JointSeen) -> bool {
    SHARED.iter().all(|(_, holds)| holds(j.seen))
}

fn the_rules_of_the_log_hold(j: &JointSeen) -> bool {
    LOGGED.iter().all(|(_, holds)| holds(j.seen))
}

fn a_component_without_an_object_holds_no_place(j: &JointSeen) -> bool {
    !j.around.in_step
        || j.all(|c| {
            j.has_object(c)
                || (j.switch(c) == Switch::Off
                    && !j.holds_a_place(c)
                    && j.v().c(c).inside.is_empty()
                    && !j.joints[c].failed_for_its_error)
        })
}

fn a_component_without_an_object_has_read_nothing(j: &JointSeen) -> bool {
    !j.around.in_step
        || j.all(|c| {
            j.has_object(c) || (j.switch(c) == Switch::Off && j.v().c(c).inside.is_empty())
        })
}

fn a_component_that_left_the_graph_holds_no_place(j: &JointSeen) -> bool {
    !j.around.in_step
        || j.all(|c| {
            j.lifecycle(c) != Lifecycle::NotInGraph
                || (j.switch(c) == Switch::Off
                    && !j.holds_a_place(c)
                    && j.v().c(c).inside.is_empty()
                    && !j.joints[c].failed_for_its_error)
        })
}

fn a_new_object_goes_on(j: &JointSeen) -> bool {
    j.around.erasures > 0 || j.born.iter().all(|born| *born <= 1)
}

/// The first half of the model's. The second half is about the list of what needs fixing, which the flow does not have.
fn a_component_that_failed_for_its_error_is_named(j: &JointSeen) -> bool {
    j.all(|c| !j.joints[c].failed_for_its_error || j.v().in_error(c))
}

fn only_a_request_of_the_user_ends_an_error(j: &JointSeen) -> bool {
    let starts = j.seen.ghost.used.starts;
    j.around.requests.is_none_or(|requests| starts <= requests)
}

fn a_new_object_begins_again(j: &JointSeen) -> bool {
    j.all(|c| {
        !j.joints[c].fresh
            || (j.switch(c) != Switch::On
                && j.v().c(c).steps == 0
                && j.v().c(c).inside.is_empty()
                && j.v().s.outputs[c].iter().all(|p| j.v().end(*p) == 0)
                && j.v().s.inputs[c].iter().all(|k| !j.v().placed(*k)))
    })
}

fn the_flow_has_the_beginning_of_each_object(j: &JointSeen) -> bool {
    j.all(|c| j.joints[c].object.is_none() || j.keeps(c))
}

fn stop_returns_only_after_the_drain(j: &JointSeen) -> bool {
    j.all(|c| {
        !matches!(j.around.before[c], Lifecycle::Stopping { .. })
            || j.stops(c)
            || j.around.switch_then[c] != Switch::Draining
    })
}

fn a_component_that_the_user_stopped_is_off(j: &JointSeen) -> bool {
    j.all(|c| !(j.around.stopped[c] && j.runs(c)) || j.switch(c) == Switch::Off)
}

/// Both models have one with this name.
fn the_flow_never_stops_by_itself(j: &JointSeen) -> bool {
    !j.around.in_step || j.is_busy() || (j.v().work_is_done() && j.seen.all_accepted())
}

fn every_wait_has_a_cause_that_the_graph_names(j: &JointSeen) -> bool {
    !j.at_rest()
        || j.all(|c| {
            j.lifecycle(c) == Lifecycle::NotInGraph
                || j.v().up_to_date(c)
                || j.v().s.above[c].iter().any(|d| j.has_a_named_cause(*d))
        })
}

fn a_graph_without_a_cycle_gets_its_starting_data(j: &JointSeen) -> bool {
    let all_on = j.around.on.iter().all(|on| *on);
    !(j.at_rest() && j.all_run() && all_on) || j.all_done()
}

fn the_graph_gets_its_data(j: &JointSeen) -> bool {
    a_graph_without_a_cycle_gets_its_starting_data(j)
}

/// The first part is the model's `canStep`: a restart that waits for the end of a removal is still to come.
fn no_drain_is_stuck(j: &JointSeen) -> bool {
    let can_step = j.v().busy_but(
        |c| j.waits_for_its_place(c),
        |c| j.around.says[c].restart_waits,
    );
    let drains = |c| j.stops(c) && !j.around.says[c].stalled && j.switch(c) != Switch::Off;
    !j.around.in_step || can_step || j.seen.disk_is_behind() || !j.any(drains)
}

/// The harness has no resource, so the case that the model leaves out does not come.
fn one_change_disturbs_only_what_reads_it(j: &JointSeen) -> bool {
    let changes = |requests| requests + j.around.faults + j.around.commands;
    let one = j
        .around
        .requests
        .is_some_and(|requests| changes(requests) <= 1);
    let begun = j.begun_a_second_time();
    let above = |c: &usize, x: &usize| j.v().s.above[*c].contains(x);
    !one || begun.is_empty() || begun.iter().any(|x| begun.iter().all(|c| above(c, x)))
}

fn a_place_is_taken_only_when_each_sender_has_an_object(j: &JointSeen) -> bool {
    let loads = |c| j.v().s.loads_from_inputs(c) && j.v().c(c).phase == Phase::Loading;
    j.around.early.is_empty() && j.all(|c| !loads(c) || j.without_an_object(c).is_empty())
}

/// In the logged graph the same holds of the graph as the store has it.
fn the_first_object_of_a_sender_restarts_no_reader(j: &JointSeen) -> bool {
    let shape = j.v().s;
    j.v().connections().all(|k| {
        let sender = shape.links[k].sender;
        let stored = j.seen.log.is_none_or(|(disk, log)| {
            let row = log.store().stored().readings.get(&shape.connections[k]);
            disk.epoch[sender] >= 1 || row.is_none_or(|row| row.place == Place::None)
        });
        stored && (j.epoch(sender) >= 1 || j.v().r(k).place == Place::None)
    })
}

fn a_wait_for_an_object_has_that_sender_as_its_cause(j: &JointSeen) -> bool {
    let named = |c| {
        let senders = j.without_an_object(c);
        senders.into_iter().all(|d| j.has_a_named_cause(d))
    };
    !j.at_rest() || j.all(|c| !j.waits_to_begin(c) || named(c))
}

fn the_notice_goes_on_also_during_a_wait_for_an_object(j: &JointSeen) -> bool {
    let ceased = |c: usize| j.v().c(c).since.is_some();
    let goes_on = |s: usize| !ceased(s) || j.v().is_over(s);
    let senders = |r: usize| j.v().s.senders[r].iter();
    let goes_down = |r| ceased(r) || senders(r).all(|s| goes_on(*s));
    !j.around.in_step || j.busy_flow() || j.all(goes_down)
}

// ---- The witnesses. Each says that something never happens.

fn no_component_waits_for_a_sender(s: &Seen) -> bool {
    s.v.all().all(|c| !s.v.c(c).held)
}

fn no_notice_goes_on_down_the_graph(s: &Seen) -> bool {
    let held = |c: usize| s.v.c(c).held;
    s.v.all()
        .all(|c| !held(c) || !s.v.s.senders[c].iter().any(|d| held(*d)))
}

fn no_waiting_component_leaves_a_record_for_later(s: &Seen) -> bool {
    s.v.all().all(|c| {
        let mut inputs = s.v.s.inputs[c].iter();
        !s.v.c(c).held || inputs.all(|k| !s.v.placed(*k) || s.v.r(*k).done == s.v.end_of(*k))
    })
}

fn no_reader_loses_its_place(s: &Seen) -> bool {
    s.v.connections().all(|k| s.v.r(k).place != Place::Lost)
}

fn no_component_is_in_error(s: &Seen) -> bool {
    s.v.all().all(|c| !s.v.in_error(c))
}

/// A crash begins no epoch (A16), and a restart of the process begins every epoch again (M1).
fn epochs_begun_by_the_process(s: &Seen) -> u64 {
    if s.log.is_some() {
        0
    } else {
        s.ghost.used.restarts
    }
}

fn no_component_restarts_completely(s: &Seen) -> bool {
    let begun = epochs_begun_by_the_process(s);
    s.v.all().all(|c| s.v.c(c).epoch == begun)
}

fn no_reader_that_loads_loses_its_place(s: &Seen) -> bool {
    s.v.all()
        .all(|c| !(s.v.in_error(c) && s.v.c(c).phase == Phase::New))
}

fn no_failed_component_is_in_error(s: &Seen) -> bool {
    s.v.all().all(|c| !(s.v.in_error(c) && s.v.c(c).failed))
}

fn no_stopped_component_is_in_error(s: &Seen) -> bool {
    s.v.all()
        .all(|c| !(s.v.in_error(c) && s.v.c(c).switch == Switch::Off))
}

fn no_waiting_component_is_in_error(s: &Seen) -> bool {
    s.v.all().all(|c| !(s.v.in_error(c) && s.v.c(c).held))
}

fn no_reader_is_called_slow(s: &Seen) -> bool {
    s.v.connections().all(|k| !s.v.slow(k))
}

fn no_reader_that_waits_is_at_the_end_of_a_full_buffer(s: &Seen) -> bool {
    s.v.connections().all(|k| {
        let link = s.v.s.links[k];
        !(s.v.waits(link.reader) && s.v.full(link.port) && s.v.holds(k))
    })
}

fn no_buffer_changes_its_size(s: &Seen) -> bool {
    s.v.ports()
        .all(|p| s.v.w.buffers[p].size == s.v.s.first_size[p])
}

fn no_reader_of_a_component_in_error_waits(s: &Seen) -> bool {
    let mut links = s.v.s.links.iter();
    links.all(|l| !(s.v.in_error(l.sender) && s.v.c(l.reader).held))
}

fn no_restart_goes_on_down_the_graph(s: &Seen) -> bool {
    let begun = epochs_begun_by_the_process(s);
    let mut links = s.v.s.links.iter();
    links.all(|l| s.v.c(l.sender).epoch == begun || s.v.c(l.reader).epoch == begun)
}

fn no_reader_starts_after_its_sender_has_pushed(s: &Seen) -> bool {
    s.v.all().all(|r| {
        let started = s.v.c(r).phase == Phase::Ready && s.v.c(r).steps == 0;
        let mut inputs = s.v.s.inputs[r].iter();
        !started || inputs.all(|k| !s.v.placed(*k) || s.v.r(*k).done == 0)
    })
}

fn no_join_waits_its_window(s: &Seen) -> bool {
    s.v.all().all(|r| s.v.c(r).waited == 0)
}

fn no_record_is_late(s: &Seen) -> bool {
    s.v.all().all(|r| s.v.c(r).lates == 0)
}

fn no_component_sends_nothing_for_a_record(s: &Seen) -> bool {
    let mut ports = s.v.ports();
    ports.all(|p| s.v.end(p) == s.v.c(s.v.s.ports[p].component.0).steps)
}

fn no_drain_is_running(s: &Seen) -> bool {
    s.v.all().all(|c| s.v.c(c).switch != Switch::Draining)
}

fn no_drain_leaves_a_record_for_later(s: &Seen) -> bool {
    s.v.all().all(|c| {
        let state = s.v.c(c);
        let mut unread = s.v.s.inputs[c].iter().filter(|k| s.v.unread(**k));
        let waited = |record: &drasi_graph_flow::Record<_>| record.graph_time < state.drain_at;
        state.switch != Switch::Draining || unread.all(|k| s.v.up_next(*k).is_some_and(waited))
    })
}

fn big_orders_never_processes_all_five_records(s: &Seen) -> bool {
    s.v.s.n < 2 || s.v.c(1).steps < 5
}

/// The bound of the example graph is not a part of the flow: the process can always restart.
fn no_process_can_restart_while_a_component_is_in_error(s: &Seen) -> bool {
    no_component_is_in_error(s)
}

fn no_step_waits_for_disk(s: &Seen) -> bool {
    s.logged().0.has_room()
}

fn no_reaction_waits_for_disk(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    s.v.connections()
        .all(|k| !s.v.unread(k) || s.v.may_take(disk, k))
}

fn no_crash_takes_a_step_back(s: &Seen) -> bool {
    !s.ghost.notes.contains("undone")
}

fn no_push_waits_for_disk(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    s.v.all().all(|c| {
        !((s.v.can_create(c) || s.v.can_process(c)) && s.v.waits_for_disk_to_push(disk, c))
    })
}

fn no_reduce_waits_for_disk(s: &Seen) -> bool {
    let (disk, _) = s.logged();
    s.v.ports().all(|p| {
        let failed = s.v.c(s.v.s.ports[p].component.0).failed;
        failed || (1..s.v.len(p)).all(|n| !s.v.reduce_would_drop(disk, p, n))
    })
}

fn no_drain_runs_behind_a_sender_that_ceased(s: &Seen) -> bool {
    let drains = |c: usize| s.v.c(c).switch == Switch::Draining;
    s.v.all().all(|c| !(drains(c) && s.v.sender_ceased(c)))
}

fn no_crash_takes_a_change_of_size_back(s: &Seen) -> bool {
    let used = s.ghost.used;
    !(used.restarts == 1 && used.resizes == 1 && no_buffer_changes_its_size(s))
}

fn no_component_fails_for_its_error(j: &JointSeen) -> bool {
    j.all(|c| !j.joints[c].failed_for_its_error)
}

fn no_work_is_done_after_an_error(j: &JointSeen) -> bool {
    !(j.seen.ghost.used.starts >= 1 && j.work_is_done())
}

fn no_component_is_in_error_when_it_comes_back(j: &JointSeen) -> bool {
    j.all(|c| !(j.joints[c].failed_for_its_error && j.around.retries[c] >= 1))
}

fn no_reader_runs_before_its_sender(j: &JointSeen) -> bool {
    let in_graph = |c| j.lifecycle(c) != Lifecycle::NotInGraph;
    !j.any_connection(|s, r| j.runs(r) && in_graph(s) && !j.around.built[s])
}

fn no_reader_waits_for_a_stopped_sender(j: &JointSeen) -> bool {
    !j.any_connection(|s, r| j.waits_for_a_sender(r) && j.around.by_request[s])
}

fn no_reader_waits_for_a_failed_sender(j: &JointSeen) -> bool {
    !j.any_connection(|s, r| j.waits_for_a_sender(r) && j.around.failed[s])
}

fn no_work_is_done_after_a_stop_and_a_start(j: &JointSeen) -> bool {
    !(j.around.requests >= Some(2) && j.work_is_done())
}

fn no_work_is_done_after_a_failure(j: &JointSeen) -> bool {
    !(j.around.faults >= 1 && j.work_is_done())
}

fn no_work_is_done_after_a_failure_and_a_stop(j: &JointSeen) -> bool {
    !(j.around.faults >= 1 && j.around.requests >= Some(2) && j.work_is_done())
}

fn no_component_processes_while_it_stops(j: &JointSeen) -> bool {
    !j.any(|c| j.stops(c) && j.switch(c) == Switch::Draining && j.v().can_process(c))
}

/// The harness blocks a reader when a sender of it leaves the graph, as `component_state` does.
fn no_subscriber_finishes_the_output_of_a_removed_producer(j: &JointSeen) -> bool {
    let finished = |k: usize| {
        let l = j.v().s.links[k];
        j.lifecycle(l.sender) == Lifecycle::NotInGraph
            && j.lifecycle(l.reader) == Lifecycle::AtRest
            && j.v().c(l.reader).steps > 0
            && j.v().placed(k)
            && j.v().r(k).done == j.v().end_of(k)
    };
    !(j.around.in_step && j.v().connections().any(finished))
}

fn no_sender_goes_on_without_a_removed_reader(j: &JointSeen) -> bool {
    !j.any_connection(|s, r| {
        j.lifecycle(r) == Lifecycle::NotInGraph
            && j.v().c(r).steps > 0
            && j.runs(s)
            && j.v().s.is_source(s)
            && j.v().up_to_date(s)
    })
}

fn no_reader_restarts_for_a_new_object_of_its_sender(j: &JointSeen) -> bool {
    !(j.work_is_done() && j.any_connection(|s, r| j.epoch(s) >= 2 && j.epoch(r) >= 2))
}

fn no_reader_waits_for_a_sender_without_its_object(j: &JointSeen) -> bool {
    !j.any_connection(|s, r| {
        let pending = j.lifecycle(s) == Lifecycle::AtRest && !j.has_object(s);
        j.waits_for_a_sender(r) && pending && j.around.built[s]
    })
}

/// At rest a component is Running and waits for the object of a sender.
fn no_reader_waits_for_the_object_of_a_sender(j: &JointSeen) -> bool {
    !(j.at_rest() && j.any(|c| j.waits_to_begin(c)))
}

/// The last step of a state gave a sender its first object, and its reader, which waited for it, has its place.
fn no_wait_for_an_object_ends(j: &JointSeen) -> bool {
    let ended = |k: usize| {
        let l = j.v().s.links[k];
        !j.v().s.loads_from_inputs(l.reader)
            && j.runs(l.reader)
            && j.v().placed(k)
            && j.epoch(l.sender) == 1
            && !j.around.had_object[l.sender]
            && j.has_object(l.sender)
    };
    !(j.around.in_step && j.v().connections().any(ended))
}

fn no_reader_waits_while_another_sender_processes(j: &JointSeen) -> bool {
    let another = |c: usize| j.v().s.senders[c].iter().any(|d| j.v().normal(*d));
    !(j.around.in_step && j.any(|c| j.waits_to_begin(c) && another(c)))
}

fn no_work_is_done_with_a_second_object(j: &JointSeen) -> bool {
    !j.work_is_done() || j.begun_a_second_time().is_empty()
}

fn no_running_component_is_switched_off(j: &JointSeen) -> bool {
    !(j.around.in_step && j.any(|c| j.runs(c) && !j.around.on[c]))
}

fn no_command_has_its_effect_later(j: &JointSeen) -> bool {
    let started = |c: usize| !j.around.first_on[c] && j.runs(c) && j.switch(c) == Switch::On;
    !(j.around.in_step && j.around.commands > 0 && j.any(|c| started(c) && j.v().c(c).steps > 0))
}

fn no_stop_ends_a_drain(j: &JointSeen) -> bool {
    let left = |c: usize, k: usize| {
        let next = j.v().record_of(k, j.v().r(k).done + 1);
        j.v().placed(k) && next.is_some_and(|record| record.graph_time < j.v().c(c).drain_at)
    };
    !j.any(|c| {
        let mut inputs = j.v().s.inputs[c].iter();
        j.around.stopped[c] && j.runs(c) && inputs.any(|k| left(c, *k))
    })
}

fn no_wait_has_a_cause_before_it(j: &JointSeen) -> bool {
    !(j.at_rest()
        && j.any(|c| {
            let mut above = j.v().s.above[c].iter().filter(|d| **d != c);
            j.runs(c)
                && j.around.on[c]
                && !j.v().up_to_date(c)
                && above.any(|d| j.has_a_named_cause(*d))
        }))
}

fn no_work_is_done(j: &JointSeen) -> bool {
    !j.work_is_done()
}

fn no_notice_reaches_the_reader_of_both(j: &JointSeen) -> bool {
    !j.any(|c| {
        let senders = &j.v().s.senders[c];
        senders.len() >= 2
            && j.waits_for_a_sender(c)
            && senders.iter().all(|s| j.waits_for_a_sender(*s))
    })
}

fn no_restart_comes_from_one_of_two_senders(j: &JointSeen) -> bool {
    !(j.work_is_done()
        && j.any(|c| {
            let senders = &j.v().s.senders[c];
            j.epoch(c) >= 2
                && senders.iter().any(|s| j.epoch(*s) >= 2)
                && senders.iter().any(|s| j.epoch(*s) == 1)
        }))
}

fn no_work_is_done_after_a_crash(j: &JointSeen) -> bool {
    !(j.around.crashes >= 1 && j.work_is_done())
}

fn no_component_begins_again_after_a_crash(j: &JointSeen) -> bool {
    !(!no_crash_takes_a_step_back(j.seen)
        && j.around.went_on.is_empty()
        && j.around.crashes >= 1
        && j.work_is_done())
}

fn no_complete_restart_without_an_erasure(j: &JointSeen) -> bool {
    j.around.erasures > 0 || j.begun_a_second_time().is_empty()
}

fn no_component_fails_for_its_error_after_a_crash(j: &JointSeen) -> bool {
    no_component_fails_for_its_error(j) || j.around.crashes == 0
}

fn no_start_request_ends_an_error(j: &JointSeen) -> bool {
    j.seen.ghost.used.starts == 0
}

fn no_error_ends_with_the_switch_off(j: &JointSeen) -> bool {
    let waits = |c: usize| j.runs(c) && !j.around.on[c] && j.v().has_lost(c);
    !(j.around.in_step && j.seen.ghost.used.starts > 0 && j.any(waits))
}

fn no_reaction_waits_for_a_load(j: &JointSeen) -> bool {
    !(j.at_rest() && j.any(|c| j.waits_for_a_load(c)))
}

fn no_new_object_goes_on(j: &JointSeen) -> bool {
    j.around.went_on.is_empty() || !j.work_is_done()
}

fn no_replaced_object_goes_on(j: &JointSeen) -> bool {
    no_new_object_goes_on(j) || j.around.crashes > 0
}

fn no_component_begins_again_after_a_removal(j: &JointSeen) -> bool {
    no_work_is_done_with_a_second_object(j)
}

fn no_following_waits_for_disk(j: &JointSeen) -> bool {
    j.around.in_step || no_step_waits_for_disk(j.seen)
}

fn no_drain_while_disk_is_behind(j: &JointSeen) -> bool {
    no_drain_is_running(j.seen) || j.seen.logged().0.line == 0
}

fn no_reader_waits_for_a_sender(j: &JointSeen) -> bool {
    !(j.around.in_step && j.any(|c| j.waits_for_a_sender(c)))
}

// ---- The lists

pub(crate) type Check = (&'static str, fn(&Seen) -> bool);
pub(crate) type JointCheck = (&'static str, fn(&JointSeen) -> bool);

macro_rules! named {
    ($($check:ident,)*) => { &[$((stringify!($check), $check),)*] };
}

/// `theSharedRulesHold`, in its order.
pub(crate) const SHARED: &[Check] = named![
    every_position_is_inside_its_buffer,
    no_buffer_is_over_its_size,
    a_buffer_keeps_what_a_reader_has_not_processed,
    a_reader_gets_each_record_once_and_in_order,
    the_inside_buffer_keeps_the_order_of_each_port,
    the_join_takes_the_earliest_source_time,
    the_join_waits_its_window_for_a_sender_that_lags,
    no_record_waits_longer_than_its_window,
    time_passes_while_a_record_is_young,
    the_join_keeps_the_order_of_each_sender,
    a_buffer_holds_only_records_of_the_present_epoch,
    a_component_that_does_not_process_holds_nothing_read,
    after_a_notice_only_earlier_records_are_processed,
    a_component_waits_only_after_it_processed_what_was_logged_before,
    a_load_that_was_cut_is_not_complete,
    a_component_with_one_sender_that_waits_has_nothing_left,
    the_graph_knows_when_a_component_ceased,
    a_component_waits_only_while_a_sender_is_not_normal,
    a_sender_never_waits_for_a_reader,
    a_reader_in_error_has_no_place_on_the_input_that_caused_it,
    the_graph_never_starts_a_component_that_is_in_error,
    only_a_reader_that_processes_is_called_slow,
    a_reader_that_processes_is_called_slow_before_a_push_takes_its_place,
    a_reader_that_is_not_ready_has_no_position,
    a_reader_that_loads_keeps_its_position,
    a_component_loads_only_from_senders_that_can_give_their_state,
    a_drain_runs_only_where_there_is_something_to_finish,
    a_component_that_starts_again_has_nothing_left,
    only_a_normal_component_handles_data,
    a_drain_takes_only_what_waited_when_it_was_asked,
    a_drain_processes_all_that_was_logged_before_it_was_asked,
    the_notice_goes_on_down_the_graph,
];

/// What `allTheRulesHold` of both graphs has beside the shared rules. It is
/// not one for a flow with states: there `theFlowNeverStopsByItself` says it.
pub(crate) const AT_THE_END: &[Check] = named![when_nothing_more_can_happen_the_work_is_done,];

/// Of one example graph each. The second says something only of its own graph.
pub(crate) const OF_A_RESTART: &[Check] = named![the_restart_of_the_process_ends_every_error,];
pub(crate) const OF_TWO_PORTS: &[Check] = named![the_count_of_late_records_is_right,];

/// `theRulesOfTheLogHold`.
pub(crate) const LOGGED: &[Check] = named![
    the_line_of_writes_holds_every_step_in_order,
    disk_is_never_more_than_ahead_steps_behind,
    a_change_is_accepted_only_when_disk_has_it,
    a_reaction_is_given_only_what_disk_has,
    a_reader_loses_its_place_only_for_what_disk_has,
    no_accepted_change_is_taken_back,
];

pub(crate) const WITH_STATES: &[JointCheck] = named![
    data_flows_only_through_a_running_component,
    the_rules_of_the_flow_hold,
    a_component_without_an_object_holds_no_place,
    a_new_object_begins_again,
    the_flow_never_stops_by_itself,
    every_wait_has_a_cause_that_the_graph_names,
    a_graph_without_a_cycle_gets_its_starting_data,
    no_drain_is_stuck,
    stop_returns_only_after_the_drain,
    one_change_disturbs_only_what_reads_it,
    the_switch_is_the_users,
    a_component_that_stops_at_once_processes_nothing_more,
    a_component_that_stops_at_once_keeps_its_place,
    nothing_is_taken_from_a_sender_that_is_given_up,
    a_reader_finishes_the_output_of_each_removed_sender,
    a_paused_component_holds_its_readers,
    a_removed_component_finishes_what_waits_for_it,
    a_component_that_failed_for_its_error_is_named,
    only_a_request_of_the_user_ends_an_error,
    a_component_that_the_user_stopped_is_off,
    a_place_is_taken_only_when_each_sender_has_an_object,
    the_first_object_of_a_sender_restarts_no_reader,
    a_wait_for_an_object_has_that_sender_as_its_cause,
    the_notice_goes_on_also_during_a_wait_for_an_object,
];

/// Of the example graphs of which the model says so: there nothing else stops a reader.
pub(crate) const OF_A_REMOVAL: &[JointCheck] = named![
    a_reader_gets_all_that_a_removed_sender_sent,
    a_reader_is_not_too_slow_for_a_removed_sender,
];

pub(crate) const LOGGED_WITH_STATES: &[JointCheck] = named![
    data_flows_only_through_a_running_component,
    the_rules_of_the_flow_hold,
    the_rules_of_the_log_hold,
    a_component_without_an_object_has_read_nothing,
    a_component_that_left_the_graph_holds_no_place,
    a_new_object_goes_on,
    the_flow_never_stops_by_itself,
    every_wait_has_a_cause_that_the_graph_names,
    the_graph_gets_its_data,
    no_drain_is_stuck,
    stop_returns_only_after_the_drain,
    the_flow_has_the_beginning_of_each_object,
    a_component_that_stops_at_once_processes_nothing_more,
    a_component_that_stops_at_once_keeps_its_place,
    nothing_is_taken_from_a_sender_that_is_given_up,
    a_reader_finishes_the_output_of_each_removed_sender,
    a_paused_component_holds_its_readers,
    a_removed_component_finishes_what_waits_for_it,
    a_component_that_failed_for_its_error_is_named,
    only_a_request_of_the_user_ends_an_error,
    a_component_that_the_user_stopped_is_off,
    a_place_is_taken_only_when_each_sender_has_an_object,
    the_first_object_of_a_sender_restarts_no_reader,
    a_wait_for_an_object_has_that_sender_as_its_cause,
    the_notice_goes_on_also_during_a_wait_for_an_object,
];

pub(crate) const WITNESSES: &[Check] = named![
    no_component_waits_for_a_sender,
    no_notice_goes_on_down_the_graph,
    no_waiting_component_leaves_a_record_for_later,
    no_reader_loses_its_place,
    no_component_is_in_error,
    no_component_restarts_completely,
    no_reader_that_loads_loses_its_place,
    no_failed_component_is_in_error,
    no_stopped_component_is_in_error,
    no_waiting_component_is_in_error,
    no_reader_is_called_slow,
    no_reader_that_waits_is_at_the_end_of_a_full_buffer,
    no_buffer_changes_its_size,
    no_reader_of_a_component_in_error_waits,
    no_restart_goes_on_down_the_graph,
    no_reader_starts_after_its_sender_has_pushed,
    no_join_waits_its_window,
    no_record_is_late,
    no_component_sends_nothing_for_a_record,
    no_drain_is_running,
    no_drain_leaves_a_record_for_later,
    no_process_can_restart_while_a_component_is_in_error,
    big_orders_never_processes_all_five_records,
];

pub(crate) const LOGGED_WITNESSES: &[Check] = named![
    no_step_waits_for_disk,
    no_reaction_waits_for_disk,
    no_crash_takes_a_step_back,
    no_component_waits_for_a_sender,
    no_reader_loses_its_place,
    no_component_is_in_error,
    no_component_restarts_completely,
    no_buffer_changes_its_size,
    no_push_waits_for_disk,
    no_reduce_waits_for_disk,
    no_drain_runs_behind_a_sender_that_ceased,
    no_crash_takes_a_change_of_size_back,
];

pub(crate) const WITNESSES_WITH_STATES: &[JointCheck] = named![
    no_component_fails_for_its_error,
    no_work_is_done_after_an_error,
    no_component_is_in_error_when_it_comes_back,
    no_reader_runs_before_its_sender,
    no_reader_waits_for_a_stopped_sender,
    no_reader_waits_for_a_failed_sender,
    no_work_is_done_after_a_stop_and_a_start,
    no_work_is_done_after_a_failure,
    no_work_is_done_after_a_failure_and_a_stop,
    no_component_processes_while_it_stops,
    no_subscriber_finishes_the_output_of_a_removed_producer,
    no_reader_takes_what_is_sent_during_a_removal,
    no_reader_goes_on_after_one_of_its_senders,
    no_reader_goes_on_with_a_sender_that_stays,
    no_reader_goes_on_beside_one_that_lost_its_sender,
    no_stop_is_tried_again_before_the_new_object,
    no_component_leaves_from_its_pause,
    no_sender_goes_on_without_a_removed_reader,
    no_reader_restarts_for_a_new_object_of_its_sender,
    no_reader_waits_for_a_sender_without_its_object,
    no_reader_waits_for_the_object_of_a_sender,
    no_wait_for_an_object_ends,
    no_reader_waits_while_another_sender_processes,
    no_work_is_done_with_a_second_object,
    no_running_component_is_switched_off,
    no_command_has_its_effect_later,
    no_stop_ends_a_drain,
    no_wait_has_a_cause_before_it,
    no_record_is_lost_with_a_sender_that_stops_at_once,
    no_component_leaves_with_a_record_to_process,
    no_paused_component_finishes,
    no_component_leaves_switched_off,
    no_record_waits_at_the_other_sender,
    no_sender_is_given_up_with_a_record_to_process,
    no_restart_goes_on_where_it_stopped,
    no_restart_ends_with_the_switch_off,
    no_error_ends_with_the_switch_off,
    no_work_is_done,
    no_notice_reaches_the_reader_of_both,
    no_restart_comes_from_one_of_two_senders,
];

pub(crate) const LOGGED_WITNESSES_WITH_STATES: &[JointCheck] = named![
    no_record_is_lost_with_a_sender_that_stops_at_once,
    no_component_leaves_with_a_record_to_process,
    no_reader_goes_on_after_one_of_its_senders,
    no_reader_goes_on_with_a_sender_that_stays,
    no_sender_is_given_up_with_a_record_to_process,
    no_crash_ends_the_work_of_a_removed_component,
    no_restart_goes_on_where_it_stopped,
    no_work_is_done,
    no_work_is_done_after_a_crash,
    the_witness_no_crash_takes_a_step_back,
    no_component_begins_again_after_a_crash,
    no_complete_restart_without_an_erasure,
    no_component_fails_for_its_error,
    no_component_fails_for_its_error_after_a_crash,
    no_start_request_ends_an_error,
    the_witness_no_push_waits_for_disk,
    no_new_object_goes_on,
    no_replaced_object_goes_on,
    no_component_begins_again_after_a_removal,
    no_following_waits_for_disk,
    no_drain_while_disk_is_behind,
    no_stop_ends_a_drain,
    no_reader_waits_for_a_sender,
    the_witness_no_reader_waits_for_the_object_of_a_sender,
    no_reaction_waits_for_a_load,
    no_reader_waits_for_the_object_of_a_sender_after_a_crash,
    the_witness_no_wait_for_an_object_ends,
    no_work_is_done_after_a_stop_and_a_start,
    no_work_is_done_after_a_failure,
];

/// `graph_flow_logged.qnt` takes two witnesses from `lcg.qnt` with their names.
fn the_witness_no_crash_takes_a_step_back(j: &JointSeen) -> bool {
    no_crash_takes_a_step_back(j.seen)
}

fn the_witness_no_push_waits_for_disk(j: &JointSeen) -> bool {
    no_push_waits_for_disk(j.seen)
}

/// Two witnesses of `graph_flow_logged.qnt` have the name of one of `graph_flow.qnt`
/// and another condition: this one says it of any moment, and the next one of a run without a crash.
fn the_witness_no_reader_waits_for_the_object_of_a_sender(j: &JointSeen) -> bool {
    !(j.around.in_step && j.any(|c| j.waits_to_begin(c)))
}

fn the_witness_no_wait_for_an_object_ends(j: &JointSeen) -> bool {
    j.around.crashes > 0 || no_wait_for_an_object_ends(j)
}

fn no_reader_waits_for_the_object_of_a_sender_after_a_crash(j: &JointSeen) -> bool {
    j.around.crashes == 0 || the_witness_no_reader_waits_for_the_object_of_a_sender(j)
}

mod tables {
    use super::*;
    use crate::actions::{snake_case, text};

    /// The properties that are only other ones together: each of those is in a list.
    const TOGETHER: [&str; 2] = ["the_shared_rules_hold", "all_the_rules_hold"];

    /// The properties that cannot be written on the state of the flow, and why.
    const NOT_OF_THE_FLOW: [(&str, &str); 1] = [(
        "the_rules_of_the_states_hold",
        "the 45 properties of component_state.qnt are about the ten states, the hooks and the list of what needs \
         fixing. The flow has of a state only what `Lifecycle` says, and the graph above it has the rest",
    )];

    /// The properties about a whole run, and not about one state.
    const OF_A_RUN: [&str; 7] = [
        "in_the_end_the_work_is_done",
        "only_steps_of_the_states",
        "only_steps_of_the_states_or_a_crash",
        "every_stop_returns",
        "the_graph_comes_to_rest",
        "the_graph_comes_to_rest_with_no_step_taken",
        "a_wait_ends_when_its_cause_is_fixed",
    ];

    fn model(name: &str) -> String {
        text(&format!("../lib/spec/{name}.qnt"))
    }

    /// The names that a model defines with a word, in every module of its file.
    fn defined(model: &str, word: &str) -> BTreeSet<String> {
        let start = format!("  {word} ");
        let lines = model.lines().filter_map(|line| line.strip_prefix(&start));
        lines
            .map(|rest| snake_case(rest.split([' ', '=']).next().expect("a name")))
            .collect()
    }

    /// The names in a list `val <name> = and { ... }`.
    fn conjunction(model: &str, name: &str) -> BTreeSet<String> {
        let (_, rest) = model
            .split_once(&format!("  val {name} = and {{"))
            .unwrap_or_else(|| panic!("the model has no `{name}`"));
        let (list, _) = rest.split_once('}').expect("the list ends");
        list.split([',', '\n'])
            .map(|part| snake_case(part.trim().trim_start_matches("F::")))
            .filter(|part| !part.is_empty())
            .collect()
    }

    fn names<T>(list: &[(&str, T)]) -> BTreeSet<String> {
        list.iter()
            .map(|(name, _)| name.trim_start_matches("the_witness_").to_string())
            .collect()
    }

    /// Each `val` is a property with its function, a witness with its function, a list of others, or not of the flow.
    fn compare(file: &str, properties: &[BTreeSet<String>], witnesses: BTreeSet<String>) {
        let model = model(file);
        let properties: BTreeSet<String> = properties.iter().flatten().cloned().collect();
        let both: Vec<_> = properties.intersection(&witnesses).collect();
        assert!(both.is_empty(), "{both:?}");
        let mut code = &properties | &witnesses;
        let mut vals = defined(&model, "val");
        vals.retain(|name| !TOGETHER.contains(&name.as_str()));
        let mut rules = conjunction(&model, "allTheRulesHold");
        rules.remove("the_shared_rules_hold");
        for (name, _) in NOT_OF_THE_FLOW {
            assert_eq!(vals.remove(name), rules.remove(name), "{name}");
        }
        assert_eq!(code, vals, "the lists here and the `val`s of {file}");
        // What the model holds together are properties here, and none is a witness.
        code.retain(|name| rules.contains(name));
        assert_eq!(code, rules, "{file}");
        assert!(rules.is_subset(&properties), "{file}");
        // A check that the model expects to be broken is one of a witness, or of the cycle that the code refuses.
        for line in model.lines().filter(|line| line.contains(" violated")) {
            let words: Vec<&str> = line.split_whitespace().collect();
            let [_, "check:", graph, "invariant", name, ..] = words[..] else {
                continue;
            };
            let known = witnesses.contains(&snake_case(name)) || graph == "graph_flow_cycle";
            assert!(known, "{graph}: {name}");
        }
        for run in defined(&model, "temporal") {
            assert!(OF_A_RUN.contains(&run.as_str()), "{file}: {run}");
        }
    }

    #[test]
    fn every_property_of_the_memory_graph_has_its_function() {
        assert_eq!(
            names(SHARED),
            conjunction(&model("mcg"), "theSharedRulesHold")
        );
        let lists = [SHARED, AT_THE_END, OF_A_RESTART, OF_TWO_PORTS].map(names);
        compare("mcg", &lists, names(WITNESSES));
    }

    #[test]
    fn every_property_of_the_logged_graph_has_its_function() {
        assert_eq!(
            names(SHARED),
            conjunction(&model("lcg"), "theSharedRulesHold")
        );
        let lists = [SHARED, AT_THE_END, LOGGED].map(names);
        compare("lcg", &lists, names(LOGGED_WITNESSES));
    }

    #[test]
    fn every_property_of_the_flow_with_states_has_its_function() {
        compare(
            "graph_flow",
            &[names(WITH_STATES), names(OF_A_REMOVAL)],
            names(WITNESSES_WITH_STATES),
        );
    }

    #[test]
    fn every_property_of_the_logged_flow_with_states_has_its_function() {
        let model = model("graph_flow_logged");
        assert_eq!(names(LOGGED), conjunction(&model, "theRulesOfTheLogHold"));
        let witnesses = names(LOGGED_WITNESSES_WITH_STATES);
        let mut of_a_removal = names(OF_A_REMOVAL);
        // The logged graph has no example graph for the other one.
        of_a_removal.remove("a_reader_is_not_too_slow_for_a_removed_sender");
        let properties = [names(LOGGED_WITH_STATES), of_a_removal];
        compare("graph_flow_logged", &properties, witnesses);
    }
}
