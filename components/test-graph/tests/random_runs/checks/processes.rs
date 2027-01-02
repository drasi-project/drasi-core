// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checks that came with the logged graph: what the next process has of the one before it. And
//! one for every graph: no model takes a record twice, or takes one without its result.

use std::collections::BTreeMap;

use drasi_lib::{
    graph::LifecycleState,
    status::{Cause, Problem},
};
use drasi_test_graph::{
    prelude::{ComponentId, RecordId},
    Call, Hook,
};

use crate::{
    graphs::Role,
    run::{finding, Checked, Ended, Run, Seen},
};

/// What is known of the records that one model sent in one epoch: the cause of each, by number.
type Causes<'a> = BTreeMap<u64, &'a RecordId>;

fn is_too_slow(causes: &[Cause], name: &str) -> bool {
    let mut causes = causes.iter();
    causes.any(|it| it.component == name && matches!(it.problem, Problem::TooSlow { .. }))
}

impl Run<'_> {
    /// The process that a call belongs to, when it is not the first one.
    pub(super) fn process_of(&self, at: usize) -> Option<&Ended> {
        let mut ended = self.processes.ended.iter();
        ended.rfind(|ended| ended.at <= at)
    }

    /// A11, S5, A16: a crash came between these two calls.
    pub(super) fn has_crashed_between(&self, first: usize, second: usize) -> bool {
        let mut ended = self.processes.ended.iter();
        ended.any(|ended| ended.is_crash && first < ended.at && ended.at <= second)
    }

    /// LG3: where a process began, between these two calls, that has erased what was left of the
    /// component.
    pub(super) fn erased_between(
        &self,
        id: &ComponentId,
        first: usize,
        second: usize,
    ) -> Option<usize> {
        let mut ended = self.processes.ended.iter();
        let ended =
            ended.find(|ended| first < ended.at && ended.at <= second && ended.left.contains(id));
        ended.map(|ended| ended.at)
    }

    /// L3, L4, A16, LG2 and LG4: every push that the source heard to be accepted is there, and a
    /// component that only got data since the last rest goes on from its place. The next process
    /// began at this number of calls. `lost`: the source whose last push got no answer and is
    /// there.
    pub fn each_component_goes_on(&self, now: &Seen, at: usize, lost: Option<usize>) -> Checked {
        let Some(before) = &self.before else {
            return Ok(());
        };
        let had_a_cause = |component: usize| {
            let name = self.graph.name_of(component);
            before.causes.iter().any(|cause| cause.component == name)
        };
        // A fix that was done after the rest can have let it begin again, and then its readers too.
        let since_the_rest = &now.calls[before.calls.len().min(at)..at];
        let has_begun_again = |component: usize| {
            let name = self.graph.name_of(component);
            let begins = [Hook::Start, Hook::PresentState, Hook::DataEnd];
            let mut calls = since_the_rest.iter();
            calls.any(|call| call.component == name && begins.contains(&call.hook))
        };
        // One without a place begins again as soon as it can, and its readers with it (B6).
        let has_no_place = |component: usize| {
            let mut senders = self.graph.reads(component).iter();
            senders.any(|sender| before.place(self.graph, component, *sender).is_none())
        };
        for component in self.graph.all() {
            let mut line = self.graph.above(component);
            line.push(component);
            if !self.there[component]
                || !self.is_left_alone(component)
                || line
                    .into_iter()
                    .any(|it| had_a_cause(it) || has_no_place(it) || has_begun_again(it))
            {
                continue;
            }
            let name = self.graph.name_of(component);
            let (had, has) = (before.sent(component), now.sent(component));
            if self.graph.role(component) == Role::Source {
                let told = self.told_since(component, lost);
                if had.map(|had| had + told) != has {
                    let read = format!(
                        "`{name}` had sent {had:?} at the last rest and told {told} since, and in \
                         the next process it has sent {has:?}"
                    );
                    return finding("L3, A16", read);
                }
                continue;
            }
            let places = |seen: &Seen| -> BTreeMap<String, Option<u64>> {
                let inputs = seen.metrics[component].iter().flat_map(|it| &it.inputs);
                inputs.map(|it| (it.name.clone(), it.position)).collect()
            };
            let (was, is) = (places(before), places(now));
            // One that loses its place has none until it begins again (LG6).
            if was.values().any(Option::is_none) || is_too_slow(&now.causes, name) {
                continue;
            }
            let goes_on = has >= had && was.iter().all(|(port, was)| is.get(port) >= Some(was));
            let calls = now.calls[at..].iter().filter(|call| call.component == name);
            let mut records = calls.filter_map(|call| call.record());
            let loads = records.any(|record| record.is_starting_data());
            if !goes_on || loads {
                let read = format!(
                    "`{name}` had sent {had:?} and was at {was:?}. In the next process it has sent \
                     {has:?} and is at {is:?}, and it loads: {loads}"
                );
                return finding("L4, LG2, LG4", read);
            }
        }
        Ok(())
    }

    /// LG4, LG6: no failure outlives the process. So at its first rest a component is Failed only
    /// for a hook that failed since, or because it has lost its place.
    pub(super) fn no_failure_is_from_before(&self, seen: &Seen) -> Checked {
        let Some(at) = self.since.begins_at else {
            return Ok(());
        };
        for component in self.graph.all() {
            let has_failed = matches!(
                seen.state(component),
                Some(LifecycleState::Failed | LifecycleState::CreationFailed)
            );
            let name = self.graph.name_of(component);
            let arms = self.arms.iter().filter(|arm| arm.component == component);
            let mut fired = arms.filter_map(|arm| arm.fired(self.graph, &seen.calls));
            if has_failed && !is_too_slow(&seen.causes, name) && !fired.any(|call| call >= at) {
                let read = format!(
                    "`{name}` has failed in an earlier process: {:?}",
                    seen.causes
                );
                return finding("LG4, LG6", read);
            }
        }
        Ok(())
    }

    /// C6, C9, L1 and L4: a scripted model sends one record for each that it takes. So the causes
    /// from one sender go up by one, and no two records have the same one. Else a record was taken
    /// twice, or taken without its result.
    pub(super) fn each_record_of_a_model_has_its_own_cause(&self, calls: &[Call]) -> Checked {
        let mut sent: BTreeMap<(&ComponentId, u64), (usize, Causes)> = BTreeMap::new();
        for record in calls.iter().filter_map(|call| call.record()) {
            let id = record.id();
            let model = self.graph.place(record.port());
            let model = model.filter(|it| self.graph.is_scripted(*it));
            let (Some(model), Some(cause)) = (model, id.cause()) else {
                continue;
            };
            if record.is_starting_data() {
                continue;
            }
            let key = (id.component(), id.position().epoch());
            let (_, causes) = sent.entry(key).or_insert_with(|| (model, Causes::new()));
            let first = causes.entry(id.position().number()).or_insert(cause);
            if *first != cause {
                let name = self.graph.name_of(model);
                let read = format!("{id} of `{name}` came after {first}, and after {cause}");
                return finding("C6, C9, L4", read);
            }
        }
        for (model, causes) in sent.values() {
            let name = self.graph.name_of(*model);
            // The last cause from each sender, and the number of the record that it caused.
            let mut last: BTreeMap<(&ComponentId, u64), (u64, u64)> = BTreeMap::new();
            let mut numbers = causes.keys();
            let (mut next, mut whole_from) = (numbers.next().copied(), 0);
            for (number, cause) in causes {
                if next != Some(*number) || whole_from == 0 {
                    // No reader took the records between, so nothing is known of them.
                    whole_from = *number;
                }
                next = Some(number + 1);
                let from = (cause.component(), cause.position().epoch());
                let is = cause.position().number();
                let was = last.insert(from, (is, *number));
                let Some((was, at)) = was else {
                    continue;
                };
                if is <= was || at >= whole_from && is != was + 1 {
                    let read = format!(
                        "`{name}` took {cause} for its record {number}, after the number {was} of \
                         the same sender for its record {at}"
                    );
                    return finding("C6, C9, L1, L4", read);
                }
            }
        }
        Ok(())
    }
}
