// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checks that came with the snapshots: the settings that each object has, who is in the
//! graph, which object a reader keeps, and what happens to the data of an old object.

use drasi_lib::{
    graph::LifecycleState,
    status::{Cause, Fix, Problem},
};
use drasi_test_graph::{
    prelude::{ComponentId, Data, StopMode},
    Call, Hook, With,
};

use crate::{
    graphs::Settings,
    objects::{has_worked, is_the_end, not_disposed, object_of, settings_of, the_end_after},
    run::{finding, read, Checked, Run, Seen, Snapshots},
    script::Edit,
};

impl Snapshots {
    /// Whether a snapshot brought the component back before this call, and after the other one had
    /// come. The first one can still send after that snapshot was sent, because the changes before
    /// it are carried out first.
    pub fn is_back(&self, id: &ComponentId, after: &ComponentId, at: usize) -> bool {
        let came = self.came_first.get(after).copied().unwrap_or_default();
        let mut returns = self.returns.iter().filter(|it| it.id == *id);
        returns.any(|it| came <= it.mark && it.mark <= at)
    }
}

fn has_problem(causes: &[Cause], name: &str, is_it: impl Fn(&Problem) -> bool) -> bool {
    let mut causes = causes.iter();
    causes.any(|cause| cause.component == name && is_it(&cause.problem))
}

impl Run<'_> {
    pub(super) fn after_each_rest_with_a_snapshot(&mut self, seen: &Seen) -> Checked {
        self.each_object_has_its_settings(seen)?;
        self.each_component_is_the_one_of_its_entry(seen)?;
        self.a_reader_keeps_its_object(seen)?;
        self.each_object_was_told_of_its_data(seen)?;
        Ok(())
    }

    /// None for a component without an object, and for a query.
    pub fn settings_of_its_object(&self, component: usize, calls: &[Call]) -> Option<Settings> {
        let object = object_of(calls, self.graph.name_of(component))?;
        settings_of(calls, object)
    }

    /// Whether the component got an object since the last rest. A query shows no call.
    pub(super) fn has_another_object(&self, seen: &Seen, component: usize) -> bool {
        let name = self.graph.name_of(component);
        let before = self.before.as_ref();
        let before = before.and_then(|before| object_of(&before.calls, name));
        !self.graph.is_scripted(component) || object_of(&seen.calls, name) != before
    }

    /// Whether the object has another `setting` than the one at the last rest.
    pub(super) fn has_another_setting(&self, seen: &Seen, component: usize) -> bool {
        let of = |calls: &[Call]| self.settings_of_its_object(component, calls);
        let before = self.before.as_ref().and_then(|before| of(&before.calls));
        before.map(|it| it.setting) != of(&seen.calls).map(|it| it.setting)
    }

    pub fn sees_a_dispose_that_failed(&mut self) {
        let calls = self.calls();
        let arms = self.arms.iter().filter(|arm| arm.hook == Hook::Dispose);
        let failed = arms.filter(|arm| arm.fired(self.graph, &calls).is_some());
        for _ in 0..failed.count() {
            self.reached.saw("a `dispose` that failed");
        }
    }

    /// Unit 16, 17 and 50: when the graph is Settled, each object has the accepted settings, or
    /// the list of what needs fixing says why not.
    pub(super) fn each_object_has_its_settings(&self, seen: &Seen) -> Checked {
        for component in self.graph.all() {
            let name = self.graph.name_of(component);
            let is_told = has_problem(&seen.causes, name, |problem| {
                matches!(
                    problem,
                    Problem::UpdateNotBuilt { .. }
                        | Problem::CreationFailed { .. }
                        | Problem::UpdateRefused { .. }
                        | Problem::CleanUpFailed { .. }
                )
            });
            if !self.there[component] || is_told || !self.graph.is_scripted(component) {
                continue;
            }
            if object_of(&seen.calls, name).is_none() {
                continue;
            }
            let has = self.settings_of_its_object(component, &seen.calls);
            let accepted = self.settings[component];
            if has.map(Settings::numbers) != Some(accepted.numbers()) {
                let state = seen.state(component);
                let read = format!(
                    "`{name}` is {state:?} with {has:?}, and the accepted ones are {accepted:?}: \
                     {:?}",
                    seen.causes
                );
                return finding("unit 16, 17, 50", read);
            }
        }
        Ok(())
    }

    /// `component_state.qnt`: a component stays in Creating until its half-built object is
    /// disposed, and waits for a request when that failed for good. It has no object that works.
    pub(super) fn is_half_built(&self, seen: &Seen, component: usize) -> bool {
        let name = self.graph.name_of(component);
        let is_told = seen.causes.iter().any(|cause| {
            let has_failed = matches!(cause.problem, Problem::CleanUpFailed { .. });
            cause.component == name && has_failed && cause.fix == Fix::Retry
        });
        let works = |object: u64| {
            let mut calls = seen.calls.iter().filter(|call| call.object == object);
            has_worked(&seen.calls, object) && !calls.any(|call| call.hook == Hook::Dispose)
        };
        let calls = seen.calls.iter().filter(|call| call.component == name);
        let mut built = calls.filter(|call| call.hook == Hook::Build).peekable();
        seen.state(component) == Some(LifecycleState::Creating)
            && is_told
            && built.peek().is_some()
            && !built.any(|call| works(call.object))
    }

    /// Unit 10, 24 and 25.
    pub(super) fn each_component_is_the_one_of_its_entry(&self, seen: &Seen) -> Checked {
        for component in self.graph.all().filter(|it| self.there[*it]) {
            let name = self.graph.name_of(component);
            let Some(info) = &seen.infos[component] else {
                continue;
            };
            let (_, entry) = read(self.test.core().component_entry(name))?;
            if entry.id.as_ref() != Some(&info.id) || info.kind.as_ref() != Some(&entry.kind) {
                let read = format!(
                    "`{name}` is {} {:?}, and its entry is {:?} {}",
                    info.id, info.kind, entry.id, entry.kind
                );
                return finding("unit 10, 24, 25", read);
            }
        }
        Ok(())
    }

    fn calls_since<'a>(
        &'a self,
        seen: &'a Seen,
        component: usize,
    ) -> impl Iterator<Item = &'a Call> + 'a {
        let name = self.graph.name_of(component);
        let calls = seen.calls[self.since.mark..].iter();
        calls.filter(move |call| call.component == name)
    }

    pub fn edits_since(&self, component: usize) -> impl Iterator<Item = Edit> + '_ {
        let edits = self.since.edits.iter();
        edits
            .filter(move |(it, _)| *it == component)
            .map(|(_, edit)| *edit)
    }

    /// P5, UF4, choice 37: a reader is the same object when its sender leaves, when it comes,
    /// and when another one takes its name.
    pub(super) fn a_reader_keeps_its_object(&mut self, seen: &Seen) -> Checked {
        let Some(before) = &self.before else {
            return Ok(());
        };
        let mut knows = 0;
        for reader in self.since.near.iter().copied() {
            let name = self.graph.name_of(reader);
            let calls = || self.calls_since(seen, reader);
            if !self.graph.is_scripted(reader) || !calls().any(|it| it.hook == Hook::Build) {
                continue;
            }
            let is_named = self.since.requested.contains(&reader)
                || self.is_armed(reader)
                || self.edits_since(reader).any(|edit| edit != Edit::Live);
            // One that loses its place is Failed, and then a live setting needs a new object.
            let lost_its_place = calls().any(|it| it.with == With::Stop(StopMode::Abort));
            let has_a_cause = lost_its_place
                || has_problem(&before.causes, name, |_| true)
                || has_problem(&seen.causes, name, |_| true);
            if is_named || has_a_cause {
                continue;
            }
            // Finding 16: a reader that has not run since a sender last came has no place at any,
            // and it gets a new object when the next one comes.
            if self.had_not_run(reader) {
                knows += 1;
                continue;
            }
            // Its setting came in the change in which a sender left or came.
            let live = self.since.live_with_a_sender.iter();
            if let Some((_, edit)) = live.rev().find(|(it, _)| *it == reader) {
                let known = match edit {
                    Edit::Another => "finding 8.2-engine-3b task 3",
                    _ => "finding 25",
                };
                return finding(known, "");
            }
            let hooks = calls().filter(|call| call.hook.is_life());
            let read = format!(
                "`{name}` was {:?} and is {:?}, the edits were {:?}, and it got a new object: {:?}",
                before.state(reader),
                seen.state(reader),
                self.since.edits,
                hooks.map(ToString::to_string).collect::<Vec<_>>()
            );
            return finding("P5, UF4, choice 37", read);
        }
        for _ in 0..knows {
            self.reached.saw("finding 16, and the script goes on");
        }
        Ok(())
    }

    /// P10, G6, unit 13: only the removal of a component erases its data. The last object of one
    /// that leaves is told `Erase`, and each object that another one takes over from `Keep`. None
    /// is left behind.
    pub(super) fn each_object_was_told_of_its_data(&self, seen: &Seen) -> Checked {
        let calls = &seen.calls;
        for component in self.graph.all() {
            let name = self.graph.name_of(component);
            let left = not_disposed(calls, name);
            let may_have_one = usize::from(seen.infos[component].is_some());
            let is_told = has_problem(&seen.causes, name, |problem| {
                matches!(problem, Problem::CleanUpFailed { .. })
            });
            if left.len() > may_have_one && !is_told {
                let state = seen.state(component);
                let read = format!("`{name}` is {state:?}, and {left:?} have no `dispose`");
                return finding("P10, G6, unit 13", read);
            }
            let mut erased_first = false;
            for at in self.since.mark..calls.len() {
                let (call, told) = (&calls[at], &calls[at].with);
                if call.component != name || call.hook != Hook::Dispose {
                    continue;
                }
                let mut before = calls[..at].iter().filter(|it| it.object == call.object);
                let is_removed = self.was_to_leave(component, at);
                let expected = match before.find(|it| it.hook == Hook::Dispose) {
                    // It failed, and is called again with the same words (P8).
                    Some(first) => first.with.clone(),
                    None if is_removed && is_the_end(calls, at) => {
                        let is_erased = std::mem::take(&mut erased_first);
                        if is_erased && *told == With::Dispose(Data::Keep) {
                            return finding("finding 32", "");
                        }
                        With::Dispose(Data::Erase)
                    }
                    // No rule says what a half-built object of a component that leaves is told, nor
                    // the first of two objects.
                    None if is_removed && !has_worked(calls, call.object) => continue,
                    None if is_removed && the_end_after(calls, at).is_some() => {
                        erased_first |= *told == With::Dispose(Data::Erase);
                        continue;
                    }
                    None => With::Dispose(Data::Keep),
                };
                if *told != expected {
                    let edits: Vec<_> = self.edits_since(component).collect();
                    let its = calls[self.since.mark..].iter();
                    let its = its.filter(|it| it.component == name && it.hook.is_life());
                    let its: Vec<_> = its.map(ToString::to_string).collect();
                    let read = format!(
                        "{call} was told {told:?}, and not {expected:?}. The edits were {edits:?}, \
                         and its calls {its:?}"
                    );
                    return finding("P10, G6, unit 13", read);
                }
            }
        }
        Ok(())
    }

    /// The findings and the known faults that end a script with a snapshot here, each with the
    /// step of plan 8.2 that repairs it.
    pub(super) fn ends_with_a_snapshot(&self, seen: &Seen) -> Option<&'static str> {
        let is_built = |reader: usize| {
            let mut calls = self.calls_since(seen, reader);
            calls.any(|call| call.hook == Hook::Build)
        };
        // The object has the settings already, so the model leaves it Failed.
        let is_built_for_nothing = |component: &usize| {
            let was = self
                .before
                .as_ref()
                .and_then(|before| before.state(*component));
            let back = self.since.brought_back.iter().filter(|it| *it == component);
            was == Some(LifecycleState::Failed)
                && back.count() == self.edits_since(*component).count()
                && !self.since.requested.contains(component)
                && is_built(*component)
        };
        if self.since.brought_back.iter().any(is_built_for_nothing) {
            return Some("finding u4_a_change_back_leaves_a_failed_component_as_it_is");
        }
        // It came while this sender was away and has never read it, and its next object could not
        // be built.
        let reads_nothing = |reader: usize| {
            let name = self.graph.name_of(reader);
            let is_old = has_problem(&seen.causes, name, |problem| {
                matches!(problem, Problem::UpdateNotBuilt { .. })
            });
            let has_no_place = self.graph.reads(reader).iter().any(|sender| {
                self.has_never_read(reader, *sender)
                    && seen.processes(*sender)
                    && !seen.has_a_place(self.graph, reader, *sender)
            });
            is_old && has_no_place && seen.processes(reader)
        };
        let has_it = self.graph.all().any(reads_nothing);
        has_it.then_some("finding 28")
    }
}
