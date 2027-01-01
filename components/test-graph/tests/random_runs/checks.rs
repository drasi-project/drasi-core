// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The rules of `lib/spec/rules/computation-graph.md` that a host can see from outside: those
//! that hold after each line, those that hold at each rest, and those of the end of a script.

mod can_fail;
mod snapshots;

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::{
    graph::LifecycleState,
    status::{Cannot, Cause, Flow, Problem},
};
use drasi_test_graph::{
    prelude::{Activity, Change, ComponentId, Data, StopMode},
    Call, Hook, With,
};

use crate::{
    graphs::{Role, BUFFER},
    run::{finding, Checked, Run, Seen},
    script::{Edit, Fails},
};

/// What the scripts must have shown (task 9 of the step).
pub const TO_REACH: [&str; 9] = [
    "a reader that lost its place",
    "a reader that waits for a sender (S1)",
    "a refused push",
    "a refused request",
    "a refused change",
    "a new object that keeps its data",
    "a new object that begins again",
    "a Blocked reader",
    "a panic",
];

/// What the scripts with snapshots must have shown.
pub const WITH_SNAPSHOTS_TO_REACH: [&str; 6] = [
    "a saved snapshot",
    "an applied snapshot",
    "a component that came back with its ID",
    "another kind under a name",
    "a full definition",
    "a `dispose` that failed",
];

/// How often each thing came.
#[derive(Default)]
pub struct Reached(pub BTreeMap<&'static str, usize>);

impl Reached {
    pub fn saw(&mut self, what: &'static str) {
        *self.0.entry(what).or_default() += 1;
    }

    pub fn join(&mut self, other: &Self) {
        for (what, times) in &other.0 {
            *self.0.entry(what).or_default() += times;
        }
    }
}

/// The last record that a reader took at one of its ports.
struct Last {
    sender: ComponentId,
    epoch: u64,
    number: u64,
    at: usize,
}

/// The id of the row of a change, and its value.
fn row(change: &Change) -> (String, Option<u64>) {
    let item = change.item().or(change.before());
    let id = item.and_then(|item| item.text("id"));
    let value = change.item().and_then(|item| item.number("value"));
    let id = id.unwrap_or(change.id()).to_owned();
    (id, value.map(|value| value as u64))
}

impl Run<'_> {
    // -----------------------------------------------------------------
    // After every line.
    // -----------------------------------------------------------------

    pub fn after_each_line(&mut self) -> Checked {
        self.no_buffer_is_over_its_size()?;
        let calls = self.calls();
        self.each_record_comes_once_and_in_order(&calls)?;
        self.no_reader_gets_a_refused_push(&calls)?;
        self.no_object_is_used_after_its_end(&calls)
    }

    /// C2.
    fn no_buffer_is_over_its_size(&self) -> Checked {
        let metrics = self.test.core().progress_metrics();
        for component in metrics.unwrap_or_default() {
            for port in &component.outputs {
                if port.held > port.size || port.size != BUFFER {
                    let (held, size) = (port.held, port.size);
                    let read = format!("`{}` holds {held} of {size}", component.name);
                    return finding("C2", read);
                }
            }
        }
        Ok(())
    }

    /// C2, C6, C9, and B7 and A6 for the epochs.
    fn each_record_comes_once_and_in_order(&self, calls: &[Call]) -> Checked {
        let places = |name: &str| self.graph.place(name);
        let above: Vec<_> = self.graph.all().map(|it| self.graph.above(it)).collect();
        let mut begun = vec![None; above.len()];
        let mut stopped = vec![None; above.len()];
        let mut starts: Vec<Vec<usize>> = vec![Vec::new(); above.len()];
        // The start that gave a port its present epoch.
        let mut used: BTreeMap<(usize, &str), usize> = BTreeMap::new();
        let mut loaded: BTreeMap<(usize, &str), usize> = BTreeMap::new();
        let mut last: BTreeMap<(usize, &str), Last> = BTreeMap::new();
        // The senders that a reader had before, each with its last record and its epoch.
        let mut gone: BTreeMap<(usize, ComponentId), u64> = BTreeMap::new();
        let mut erased = vec![None; above.len()];
        for (at, call) in calls.iter().enumerate() {
            let Some(reader) = places(&call.component) else {
                continue;
            };
            if call.hook == Hook::Start {
                starts[reader].push(at);
            }
            match call.hook {
                Hook::Build | Hook::Start => begun[reader] = Some(at),
                Hook::Stop => stopped[reader] = Some(at),
                Hook::Dispose if call.succeeded && call.with == With::Dispose(Data::Erase) => {
                    erased[reader] = Some(at);
                }
                _ => {}
            }
            let Some(record) = call.record().filter(|_| call.succeeded) else {
                continue;
            };
            let port = (reader, record.port());
            if record.is_starting_data() {
                loaded.insert(port, at);
                continue;
            }
            let id = record.id();
            let now = Last {
                sender: id.component().clone(),
                epoch: id.position().epoch(),
                number: id.position().number(),
                at,
            };
            let was = last.get(&port);
            let since = was.map(|was| was.at);
            // One that loads shows the marker row of its sources. One that starts empty shows
            // nothing, so a new beginning is allowed after each start of it or above it. A
            // query tells nobody of its starts.
            let has_begun_again = if self.graph.components[reader].starts_empty {
                let mut before = above[reader].iter().chain([&reader]);
                before.any(|it| begun[*it] > since || !self.graph.is_scripted(*it))
            } else {
                loaded.get(&port).copied() > since
            };
            // A reader that starts empty can still finish the records of an epoch (S1) after the
            // start that began the next one. So each new epoch needs a start of its own.
            let is_new_epoch =
                was.is_some_and(|was| was.sender != now.sender || was.epoch < now.epoch);
            let has_begun_again = if is_new_epoch && self.graph.components[reader].starts_empty {
                let line = || above[reader].iter().chain([&reader]);
                let first = line().filter_map(|it| starts[*it].first()).max();
                let after = used.get(&port).or(first).copied();
                let own = line()
                    .flat_map(|it| &starts[*it])
                    .filter(|it| Some(**it) > after);
                let own = own.min().copied();
                used.extend(own.map(|own| (port, own)));
                own.is_some() || line().any(|it| !self.graph.is_scripted(*it))
            } else {
                has_begun_again
            };
            let read = |what: &str| {
                let was = was.map(|was| (was.epoch, was.number));
                let (epoch, number) = (now.epoch, now.number);
                format!(
                    "{what}: `{}` got epoch {epoch}, number {number} of `{}` after {was:?} (call \
                     {at} after {since:?})",
                    call.component,
                    record.port()
                )
            };
            match was {
                None if !has_begun_again => {
                    return finding("B2", read("a record before the starting data"));
                }
                None => {}
                Some(was) if was.sender != now.sender => {
                    gone.insert((reader, was.sender.clone()), was.epoch);
                    if let Some(epoch) = gone.remove(&(reader, now.sender.clone())) {
                        if !self.snapshots.is_back(&now.sender, &was.sender, at) {
                            return finding("B7, A6", read("a sender that has left"));
                        }
                        if now.epoch <= epoch {
                            return finding(
                                "C9, A6",
                                read("a sender that is back, in an old epoch"),
                            );
                        }
                    }
                    if !has_begun_again {
                        return finding("B7, A6", read("another sender, and no new beginning"));
                    }
                }
                Some(was) if now.epoch < was.epoch => {
                    return finding("B7, A6", read("the epochs go back"));
                }
                Some(was) if now.epoch > was.epoch && !has_begun_again => {
                    return finding("B7, A6", read("a new epoch, and no new beginning"));
                }
                Some(was) if now.epoch > was.epoch => {}
                // Its data was erased, and a snapshot brought it back with its ID.
                Some(was) if places(record.port()).is_some_and(|it| erased[it] > Some(was.at)) => {
                    return finding("C9, A6", read("a sender that is back, in its old epoch"));
                }
                Some(was) if now.number == was.number + 1 => {}
                Some(was) if now.number == was.number => {
                    let is_between = |mark: usize| was.at < mark && mark <= at;
                    let mut commands = self.commands.iter();
                    let was_cut = stopped[reader].is_some_and(is_between)
                        || commands.any(|(mark, it)| *it == reader && is_between(*mark));
                    if !was_cut {
                        return finding("C2, C6, C9", read("a record comes twice"));
                    }
                }
                Some(was) if now.number < was.number => {
                    return finding("C2, C6, C9", read("the numbers go back"));
                }
                Some(_) if !has_begun_again => {
                    return finding("C2, C6, C9", read("a record is missing"));
                }
                Some(_) => {}
            }
            last.insert(port, now);
        }
        Ok(())
    }

    /// F3.
    fn no_reader_gets_a_refused_push(&self, calls: &[Call]) -> Checked {
        let records = calls.iter().filter_map(|call| Some((call, call.record()?)));
        for (call, record) in records {
            for change in record.changes() {
                let (id, value) = row(change);
                if value.is_some_and(|value| self.refused.contains(&value)) {
                    let read = format!("`{}` got `{id}` of a refused push", call.component);
                    return finding("F3", read);
                }
            }
        }
        Ok(())
    }

    /// P3.
    fn no_object_is_used_after_its_end(&self, calls: &[Call]) -> Checked {
        let mut disposed = BTreeSet::new();
        let mut damaged = BTreeSet::new();
        let mut is_read_on = false;
        let panics = self.panics.iter().copied().chain(self.new_panics(calls));
        let panics: BTreeSet<usize> = panics.collect();
        for (at, call) in calls.iter().enumerate() {
            if call.hook == Hook::Loses {
                continue; // It is asked of no object.
            }
            if disposed.contains(&call.object) && call.hook == Hook::DataEnd {
                is_read_on = true;
                continue;
            }
            if disposed.contains(&call.object) && call.hook != Hook::Dispose {
                return finding("P3", format!("a call after `dispose`: {call}"));
            }
            if damaged.contains(&call.object) && call.hook == Hook::Start {
                let calls = calls.iter().filter(|it| it.object == call.object);
                let calls: Vec<_> = calls.map(ToString::to_string).collect();
                return finding("P3", format!("a start of a damaged object: {calls:?}"));
            }
            if call.hook == Hook::Dispose {
                disposed.insert(call.object);
            }
            if panics.contains(&at) {
                damaged.insert(call.object);
            }
        }
        // Finding 34: the starting data that an object gave are read to their end after its `dispose`.
        match is_read_on {
            true => finding("finding 34", ""),
            false => Ok(()),
        }
    }

    /// The calls that panicked since the last rest.
    pub fn new_panics<'a>(&'a self, calls: &'a [Call]) -> impl Iterator<Item = usize> + 'a {
        let panics = self.arms.iter().filter(|arm| arm.how == Fails::Panics);
        panics.filter_map(|arm| arm.fired(self.graph, calls))
    }

    // -----------------------------------------------------------------
    // After every rest.
    // -----------------------------------------------------------------

    pub fn after_each_rest(&mut self, seen: &Seen) -> Checked {
        if let Some(known) = self
            .ends_with(seen)
            .or_else(|| self.ends_with_a_snapshot(seen))
        {
            return finding(known, "");
        }
        self.the_graph_has_its_components(seen)?;
        self.every_state_has_its_cause(seen)?;
        self.the_work_is_done(seen)?;
        self.follows_what_is_owed(seen);
        self.a_slow_reader_stays_failed(seen)?;
        self.no_other_component_got_a_hook(seen)?;
        self.a_reader_without_its_sender_is_blocked(seen)?;
        self.the_switch_is_the_users(seen)?;
        self.what_waits_is_what_the_change_said(seen)?;
        self.a_new_object_goes_on(seen)?;
        self.after_each_rest_with_a_snapshot(seen)?;
        self.sees(seen);
        Ok(())
    }

    fn the_graph_has_its_components(&self, seen: &Seen) -> Checked {
        for component in self.graph.all() {
            let name = self.graph.name_of(component);
            // A removal whose clean-up failed for good waits for a request (P8, P13).
            let stays = !self.there[component]
                && seen.causes.iter().any(|cause| {
                    cause.component == name
                        && matches!(cause.problem, Problem::CleanUpFailed { .. })
                });
            if seen.infos[component].is_some() != self.there[component] && !stays {
                let state = seen.state(component);
                return finding("P3", format!("`{name}` is {state:?} after the last change"));
            }
        }
        Ok(())
    }

    /// P13, W2, W3.
    fn every_state_has_its_cause(&self, seen: &Seen) -> Checked {
        for info in seen.infos.iter().flatten() {
            let name = &info.name;
            let own = |cause: &&Cause| cause.component == *name;
            let held = |cause: &&Cause| cause.holds_back.contains(name);
            let held_by = |cannot: Cannot| {
                let mut held = seen.causes.iter().filter(held);
                held.any(|cause| cause.cannot == Some(cannot))
            };
            let to_run = self.graph.place(name).and_then(|it| self.to_run[it]);
            let is_clean_up =
                |cause: &Cause| matches!(cause.problem, Problem::CleanUpFailed { .. });
            let right = match info.state {
                LifecycleState::Running => {
                    let leaves_it = |cause: &Cause| {
                        is_clean_up(cause)
                            || matches!(cause.problem, Problem::UpdateNotBuilt { .. })
                    };
                    !seen.causes.iter().any(|it| held(&it))
                        && seen.causes.iter().filter(own).all(leaves_it)
                        && to_run != Some(false)
                }
                LifecycleState::Pending => held_by(Cannot::BeBuilt),
                LifecycleState::Blocked => {
                    // The sender that leaves the graph can wait for a request.
                    let leaves = |cause: &Cause| {
                        let sender = self.graph.place(&cause.component);
                        is_clean_up(cause) && sender.is_some_and(|it| !self.there[it])
                    };
                    let mut held = seen.causes.iter().filter(held);
                    held_by(Cannot::Start) || held.any(leaves)
                }
                LifecycleState::Failed | LifecycleState::CreationFailed => {
                    let mut own = seen.causes.iter().filter(own);
                    own.any(|cause| cause.cannot.is_none() && cause.holds_back.contains(name))
                }
                LifecycleState::Stopped => to_run != Some(true),
                LifecycleState::Stopping | LifecycleState::Disposing => {
                    seen.causes.iter().filter(own).any(is_clean_up)
                }
                LifecycleState::Creating => {
                    let component = self.graph.place(name);
                    component.is_some_and(|it| self.is_half_built(seen, it))
                }
                _ => false,
            };
            if !right {
                let read = format!(
                    "`{name}` is {} at rest, it is to run: {to_run:?}, and what needs fixing is \
                     {:?}",
                    info.state, seen.causes
                );
                return finding("P13, W2, W3", read);
            }
        }
        Ok(())
    }

    /// G7, S1, G2.
    fn the_work_is_done(&self, seen: &Seen) -> Checked {
        for reader in self.graph.all() {
            let Some(metrics) = &seen.metrics[reader] else {
                continue;
            };
            let mut before = self.graph.above(reader);
            before.push(reader);
            if !before.iter().all(|it| seen.processes(*it)) {
                continue;
            }
            for sender in self.graph.reads(reader) {
                let name = self.graph.name_of(*sender);
                let input = metrics.inputs.iter().find(|input| input.from == name);
                let position = input.and_then(|input| input.position);
                let sent = seen.sent(*sender);
                if position.is_none() || position != sent {
                    let read = format!(
                        "`{}` is at {position:?} of `{name}`, which has sent {sent:?}, and all \
                         of them process",
                        metrics.name
                    );
                    return finding("G7, S1, G2", read);
                }
            }
        }
        Ok(())
    }

    /// `needsNew`, UF5: a component goes on as it was when the object for its settings could not
    /// be built. The object of a later change has those settings too. When it begins again with
    /// one of them, that ends the error of a lost place. A snapshot can bring back the setting
    /// that its object has: nothing is built then, and the error stays (UF5).
    fn follows_what_is_owed(&mut self, seen: &Seen) {
        for component in self.graph.all() {
            let name = self.graph.name_of(component);
            let is_not_built = seen.causes.iter().any(|cause| {
                cause.component == name && matches!(cause.problem, Problem::UpdateNotBuilt { .. })
            });
            let is_scripted = self.graph.is_scripted(component);
            let begins_again = |(it, edit): &(usize, Edit)| {
                *it == component && (*edit == Edit::Setting || !is_scripted)
            };
            if !is_not_built {
                let has_begun_again = !is_scripted || self.has_another_setting(seen, component);
                if self.owe_a_setting.remove(&component) && has_begun_again {
                    self.slow.remove(&component);
                }
            } else if self.since.edits.iter().any(begins_again) {
                self.owe_a_setting.insert(component);
            }
        }
    }

    /// S3, S5, G9.
    fn a_slow_reader_stays_failed(&mut self, seen: &Seen) -> Checked {
        for component in self.graph.all() {
            let name = self.graph.name_of(component);
            let slow = seen.causes.iter().find_map(|cause| match &cause.problem {
                Problem::TooSlow { inputs } if cause.component == name => Some(inputs),
                _ => None,
            });
            let state = seen.state(component);
            let Some(inputs) = slow else {
                // A failed component takes no live setting: it gets another object, which can
                // be Blocked. It is Stopped when it is not to run, and its place stays lost
                // (UF5). An object that has not begun has no place either, so only the next
                // start shows whether the graph has forgotten it ([`Run::owe_an_error`]). The
                // same when the new object fails by itself before the graph fails it for its
                // place, and when the `stop` of that failure fails.
                let mut edits = self.since.edits.iter().filter(|(it, _)| *it == component);
                let keeps_its_data = edits.any(|(_, edit)| matches!(edit, Edit::Live | Edit::Kept));
                let mut inputs = seen.metrics[component].iter().flat_map(|it| &it.inputs);
                let mut own = seen.causes.iter().filter(|cause| cause.component == name);
                let is_right = match state {
                    Some(LifecycleState::Blocked) => true,
                    Some(LifecycleState::Failed | LifecycleState::Stopping) => {
                        own.any(|cause| cause.cannot.is_none())
                    }
                    Some(LifecycleState::Stopped) => {
                        self.to_run[component] == Some(false)
                            && inputs.any(|input| input.position.is_none())
                    }
                    _ => false,
                };
                let is_right = is_right && self.has_another_object(seen, component);
                let was_slow = keeps_its_data && is_right && self.slow.remove(&component);
                if was_slow && state != Some(LifecycleState::Blocked) {
                    self.owe_an_error.insert(component, self.since.mark);
                    self.reached.saw("a lost place behind another failure");
                }
                // Finding 16: the new object ends the failure. So does the one of its own setting,
                // which begins again with a sender that came (B6).
                let has_come = |(it, edit): &(usize, Edit)| {
                    *edit == Edit::Add && self.graph.reads(component).contains(it)
                };
                let begins_again = self.since.edits.iter().any(has_come)
                    && self.has_another_object(seen, component);
                if self.had_not_run(component) || begins_again {
                    self.slow.remove(&component);
                }
                if self.slow.contains(&component) {
                    let read = format!("`{name}` was too slow, nobody started it: {state:?}");
                    return finding("S3, S5, G9", read);
                }
                continue;
            };
            let is_named = |sender: &usize| {
                let from = self.graph.name_of(*sender);
                let buffer = format!("{}.{from}.ports.out.buffer", self.graph.section(*sender));
                let mut inputs = inputs.iter();
                // A sender that has left the graph has no settings.
                let buffer = if self.there[*sender] { &buffer } else { "" };
                inputs.any(|it| it.from == from && it.port == from && it.buffer == buffer)
            };
            let named = self.graph.reads(component).iter().filter(|it| is_named(it));
            // The old object was started, and its lost place is the one at the sender that left.
            if inputs.iter().any(|it| it.port.is_empty())
                && self.has_its_old_object(seen, component)
            {
                return finding("finding 21", "");
            }
            if state != Some(LifecycleState::Failed)
                || inputs.is_empty()
                || named.count() != inputs.len()
            {
                return finding("S3, S5, G9", format!("`{name}` is {state:?}: {inputs:?}"));
            }
            if self.slow.insert(component) {
                self.reached.saw("a reader that lost its place");
            }
            if self.owe_an_error.remove(&component).is_some() {
                self.reached.saw("an earlier error that is told");
            }
        }
        Ok(())
    }

    fn is_slow(&self, component: usize) -> bool {
        self.slow.contains(&component)
    }

    /// The hooks that the component got since the last rest.
    pub fn hooks_since<'a>(&self, seen: &'a Seen, component: usize) -> Vec<&'a Call> {
        let name = self.graph.name_of(component);
        let calls = seen.calls[self.since.mark..].iter();
        calls
            .filter(|call| call.component == name && call.hook.is_life())
            .collect()
    }

    pub fn is_armed(&self, component: usize) -> bool {
        self.arms.iter().any(|arm| arm.component == component)
    }

    /// P4, G2: only a component that a line names gets a hook. A reader of a component that
    /// comes or goes is named too (P5), and one that lost its place is stopped (G9).
    fn no_other_component_got_a_hook(&self, seen: &Seen) -> Checked {
        if self.before.is_none() {
            return Ok(());
        }
        for component in self.graph.all() {
            let since = &self.since;
            if since.asked.contains(&component)
                || since.near.contains(&component)
                || self.is_armed(component)
            {
                continue;
            }
            let hooks = self.hooks_since(seen, component);
            let only_stops = hooks.iter().all(|call| call.hook == Hook::Stop);
            if !only_stops || !hooks.is_empty() && !self.is_slow(component) {
                let hooks: Vec<_> = hooks.iter().map(ToString::to_string).collect();
                let state = seen.state(component);
                let read = format!("no line named it, and it is {state:?}: {hooks:?}");
                return finding("P4, G2", read);
            }
        }
        Ok(())
    }

    /// P5.
    fn a_reader_without_its_sender_is_blocked(&self, seen: &Seen) -> Checked {
        for reader in self.graph.all() {
            if !self.there[reader] || self.has_every_sender(reader) {
                continue;
            }
            let name = self.graph.name_of(reader);
            let state = seen.state(reader);
            let waits = matches!(
                state,
                Some(
                    LifecycleState::Blocked
                        | LifecycleState::Failed
                        | LifecycleState::CreationFailed
                        | LifecycleState::Stopping
                )
            );
            if !waits {
                let read = format!("`{name}` is {state:?}, and a sender of it is gone");
                return finding("P5", read);
            }
            let was = self.before.as_ref().and_then(|before| before.state(reader));
            let is_left_alone = !self.since.asked.contains(&reader)
                && !self.is_armed(reader)
                && self.to_run[reader] == Some(true)
                // A new object that could not be built is tried again with the change.
                && !{ self.before.iter().flat_map(|before| &before.causes) }
                    .any(|cause| cause.component == name);
            // Finding 16: a reader gets a new object for a sender that is back.
            let is_back = |(it, edit): &(usize, Edit)| {
                *edit == Edit::Add && self.graph.reads(reader).contains(it)
            };
            if was == Some(LifecycleState::Running)
                && state == Some(LifecycleState::Blocked)
                && is_left_alone
                && !self.since.edits.iter().any(is_back)
                && self.graph.is_scripted(reader)
            {
                let hooks = self.hooks_since(seen, reader);
                let first = hooks.first().map(|call| (call.hook, &call.with));
                let kept = !hooks
                    .iter()
                    .any(|call| matches!(call.hook, Hook::Dispose | Hook::Build));
                let drains = first == Some((Hook::Stop, &With::Stop(StopMode::Drain)));
                // Its window can hold a record while the Graph Time stands still, and then
                // the drain ends at its time limit.
                let has_window = self.graph.window.is_some_and(|(join, _)| join == reader);
                let aborts = first == Some((Hook::Stop, &With::Stop(StopMode::Abort)));
                if !(drains || has_window && aborts) || !kept {
                    let read = format!("`{name}` ran and lost its sender: {hooks:?}");
                    return finding("P5", read);
                }
            }
        }
        Ok(())
    }

    /// G3.
    fn the_switch_is_the_users(&self, seen: &Seen) -> Checked {
        for component in self.graph.all() {
            let Some(info) = &seen.infos[component] else {
                continue;
            };
            // One that is on its way out has the switch as the user left it.
            if !self.there[component] {
                continue;
            }
            let right = match self.flow[component] {
                Flow::Drain if info.state == LifecycleState::Running => info.flow == Flow::Off,
                // A command has its effect while the component is Running.
                Flow::Drain => info.flow != Flow::On,
                asked => info.flow == asked,
            };
            if !right && info.flow == Flow::On && self.loses_its_switch(component) {
                return finding("finding 31", "");
            }
            if !right {
                let read = format!(
                    "the switch of `{}`, which is {}, is {:?} after {:?}",
                    info.name, info.state, info.flow, self.flow[component]
                );
                return finding("G3", read);
            }
        }
        Ok(())
    }

    /// V1.
    fn what_waits_is_what_the_change_said(&self, seen: &Seen) -> Checked {
        let Some((said, mark)) = &self.will_wait else {
            return Ok(());
        };
        let has_failed = |arm: &crate::run::Arm| {
            let fired = arm.fired(self.graph, &seen.calls);
            fired.is_some_and(|at| at >= *mark)
        };
        let fails = seen.causes.iter().any(|cause| cause.cannot.is_none());
        if fails || self.arms.iter().any(has_failed) || *said == seen.causes {
            return Ok(());
        }
        let read = format!(
            "the change said {said:?}, and the graph says {:?}",
            seen.causes
        );
        finding("V1", read)
    }

    /// G6: a planned change of a setting that keeps the data.
    fn a_new_object_goes_on(&self, seen: &Seen) -> Checked {
        let Some(before) = self.before.as_ref() else {
            return Ok(());
        };
        for (component, edit) in &self.since.planned {
            let component = *component;
            let edits = self.since.edits.iter().filter(|(it, _)| *it == component);
            let line = self.graph.above(component);
            let mut above = line.iter();
            let is_alone = edits.count() == 1
                && !self.is_armed(component)
                && !self.since.requested.contains(&component)
                && !above.any(|it| self.since.asked.contains(it) || self.is_armed(*it));
            let runs = before.processes(component) && seen.processes(component);
            let name = self.graph.name_of(component);
            // An object that could not be built before is built now.
            let is_new = !before.causes.iter().any(|cause| cause.component == name);
            if !runs || !self.graph.is_scripted(component) {
                continue;
            }
            let calls = seen.calls[self.since.mark..].iter();
            let calls: Vec<_> = calls.filter(|call| call.component == name).collect();
            let objects = calls.iter().filter(|call| call.hook == Hook::Build);
            let objects = objects.count();
            let loads = calls.iter().filter_map(|call| call.record());
            let loads = loads.filter(|record| record.is_starting_data()).count();
            let has_begun_again = loads > 0 || seen.sent(component) < before.sent(component);
            let expected = match edit {
                Edit::Kept => 1,
                Edit::Live => 0,
                _ => continue,
            };
            if !is_alone || !is_new {
                continue;
            }
            if objects != expected || has_begun_again {
                let read = format!(
                    "{edit:?} of `{name}`: {objects} new objects, {loads} records of starting \
                     data, sent {:?} before and {:?} now",
                    before.sent(component),
                    seen.sent(component)
                );
                return finding("G6, UF4", read);
            }
        }
        Ok(())
    }

    fn sees(&mut self, seen: &Seen) {
        let waits = seen.metrics.iter().flatten().any(|component| {
            let readers = component.outputs.iter().flat_map(|port| &port.readers);
            let mut doing = readers.map(|reader| reader.activity);
            doing.any(|activity| activity == Activity::WaitingForSender)
        });
        if waits {
            self.reached.saw("a reader that waits for a sender (S1)");
        }
        let mut states = self.graph.all().map(|it| seen.state(it));
        if states.any(|state| state == Some(LifecycleState::Blocked)) {
            self.reached.saw("a Blocked reader");
        }
        for (component, edit) in self.since.edits.clone() {
            let name = self.graph.name_of(component);
            let calls = seen.calls[self.since.mark..].iter();
            let calls: Vec<_> = calls.filter(|call| call.component == name).collect();
            let is_new = calls.iter().any(|call| call.hook == Hook::Build);
            let mut records = calls.iter().filter_map(|call| call.record());
            let loads = records.any(|record| record.is_starting_data());
            let starts_empty = self.graph.reads(component).is_empty();
            match edit {
                _ if !is_new || !seen.processes(component) => {}
                Edit::Kept if !loads => self.reached.saw("a new object that keeps its data"),
                Edit::Setting if loads || starts_empty => {
                    self.reached.saw("a new object that begins again");
                }
                _ => {}
            }
        }
        let panics: Vec<_> = self.new_panics(&seen.calls).collect();
        for _ in &panics {
            self.reached.saw("a panic");
        }
        self.panics.extend(panics);
    }

    // -----------------------------------------------------------------
    // At the end of a script.
    // -----------------------------------------------------------------

    /// Everything runs, and each scripted reader has the last row of each source above it.
    pub fn at_the_end(&self, seen: &Seen, closing: &BTreeMap<usize, u64>) -> Checked {
        for component in self.graph.all() {
            if !seen.processes(component) {
                let name = self.graph.name_of(component);
                let read = format!("`{name}` is {:?} at the end", seen.state(component));
                return finding("P13", read);
            }
        }
        for reader in self.graph.all() {
            if self.graph.reads(reader).is_empty() || !self.graph.is_scripted(reader) {
                continue;
            }
            let records = self.script(reader).records();
            let changes = records.iter().flat_map(|record| record.changes());
            let got: BTreeSet<u64> = changes.filter_map(|it| row(it).1).collect();
            for source in self.graph.above(reader) {
                let missing = closing.get(&source).filter(|value| !got.contains(value));
                if missing.is_some() {
                    let read = format!(
                        "`{}` has not the last row of `{}`",
                        self.graph.name_of(reader),
                        self.graph.name_of(source)
                    );
                    return finding("G7", read);
                }
            }
            if !self.graph.components[reader].starts_empty {
                self.a_reader_has_the_rows_of_its_sources(reader)?;
            }
        }
        Ok(())
    }

    /// B2, B4: the last load at each port and the changes after it give the rows outside.
    fn a_reader_has_the_rows_of_its_sources(&self, reader: usize) -> Checked {
        let records = self.script(reader).records();
        for sender in self.graph.reads(reader) {
            let name = self.graph.name_of(*sender);
            let mut rows: BTreeMap<String, u64> = BTreeMap::new();
            // The last row of a load that goes on. The rows of a load come in the order of
            // their ids, so a row that is not after it begins another load.
            let mut load: Option<String> = None;
            for record in records.iter().filter(|record| record.port() == name) {
                for change in record.changes() {
                    let (id, value) = row(change);
                    if record.is_starting_data() {
                        if load.as_ref().is_none_or(|last| id <= *last) {
                            rows.clear();
                        }
                        load = Some(id.clone());
                    } else {
                        load = None;
                    }
                    match value {
                        Some(value) => drop(rows.insert(id, value)),
                        None => drop(rows.remove(&id)),
                    }
                }
            }
            let mut sources = self.graph.above(*sender);
            sources.push(*sender);
            sources.retain(|it| self.graph.role(*it) == Role::Source);
            let outside = sources.iter().flat_map(|source| self.rows(*source));
            let outside: BTreeMap<String, u64> = outside.collect();
            if rows != outside {
                let read = format!(
                    "`{}` has {rows:?} from `{name}`, and the rows are {outside:?}",
                    self.graph.name_of(reader)
                );
                return finding("B2, B4", read);
            }
        }
        Ok(())
    }

    /// P14, and P3 for the calls after the end. The shutdown began at this number of calls.
    pub fn after_the_shutdown(&self, mark: usize) -> Checked {
        let calls = self.calls();
        self.no_object_is_used_after_its_end(&calls)?;
        self.each_object_has_one_end(&calls)?;
        // P10: every component is in the configuration then, so each keeps its data.
        let mut ends = calls[mark..].iter();
        match ends.find(|call| call.with == With::Dispose(Data::Erase)) {
            Some(call) => finding("P10, P14", format!("{call} erases at the shutdown")),
            None => Ok(()),
        }
    }

    /// P14. A `dispose` that failed is called again (P8), and none after one that succeeded.
    fn each_object_has_one_end(&self, calls: &[Call]) -> Checked {
        for built in { calls.iter() }.filter(|call| call.hook == Hook::Build && call.succeeded) {
            let mine = |call: &&Call| call.object == built.object && call.hook == Hook::Dispose;
            let ends: Vec<bool> = calls.iter().filter(mine).map(|it| it.succeeded).collect();
            let first = ends.iter().position(|succeeded| *succeeded);
            if first.is_none_or(|first| first + 1 != ends.len()) {
                let read =
                    format!("the calls of `dispose` for {built}, and if they succeeded: {ends:?}");
                return finding("P14", read);
            }
        }
        Ok(())
    }
}
