// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checks of a change that is all or nothing: its end has its cause, it is applied only when
//! every object has its settings, and a put-back leaves each component with the object from before.

use drasi_contracts::configuration_change::PutBackReason;
use drasi_lib::definition::DefinitionError;
use drasi_test_graph::{Call, Hook};

use crate::{
    graphs::Settings,
    objects::object_of,
    run::{finding, read, Asked, Checked, OpenChange, Run, Seen},
    script::Edit,
};

impl Run<'_> {
    /// A component that the change has something to do with: it changes it, or a sender of it comes
    /// or goes (`changed` in `open_change/configurations.rs`).
    fn is_a_part(&self, open: &OpenChange, component: usize) -> bool {
        let comes_or_goes = |it: &usize| match open.edit_of(*it) {
            Some(edit) => edit == Edit::Remove || !self.there[*it],
            None => false,
        };
        open.edit_of(component).is_some() || self.graph.reads(component).iter().any(comes_or_goes)
    }

    /// A hook of the component has failed since this number of calls, because a line said so.
    fn has_failed_since(&self, component: usize, hooks: &[Hook], mark: usize) -> bool {
        let calls = self.calls();
        let mut arms = self.arms.iter().filter(|arm| arm.component == component);
        arms.any(|arm| {
            hooks.contains(&arm.hook) && arm.fired(self.graph, &calls).is_some_and(|at| at >= mark)
        })
    }

    /// Whether the last object that was built for the component before this number of calls could
    /// not be built, and no other one since.
    fn had_failed_before(&self, name: &str, mark: usize) -> bool {
        let calls = self.calls();
        let mut calls = calls.iter().enumerate();
        let last = calls.rfind(|(_, call)| {
            call.component == name && matches!(call.hook, Hook::Build | Hook::Initialize)
        });
        last.is_some_and(|(at, call)| at < mark && !call.succeeded)
    }

    /// Unit 33, 52, 55 and 56: nothing but a failure of one of its components, its time limit, a
    /// withdrawal or the end of the process puts a change back.
    pub fn the_put_back_has_its_cause(
        &self,
        open: &OpenChange,
        back: u64,
        reason: &PutBackReason,
    ) -> Checked {
        let all = [
            Hook::Build,
            Hook::Initialize,
            Hook::Start,
            Hook::Stop,
            Hook::Dispose,
            Hook::Step,
            Hook::Run,
        ];
        let is_right = match reason {
            PutBackReason::Withdrawn => open.is_withdrawn,
            PutBackReason::TimeLimit => open.is_over_its_limit(),
            PutBackReason::NewInstance => self.is_in_a_later_process(open),
            // No write fails here, and after a crash the configuration takes nothing either.
            PutBackReason::StoreFailed { .. } => false,
            PutBackReason::Failed { component, cause } => {
                let component = self.graph.place(component);
                let component = component.filter(|it| self.is_a_part(open, *it));
                component.is_some_and(|it| {
                    // An object that could not be stopped before cannot get anything (unit 55).
                    let before = self.before.as_ref();
                    let was_kept =
                        before.is_some_and(|it_was| it_was.is_kept(self.graph.name_of(it)));
                    cause.contains("too slow")
                        || was_kept
                        || self.has_failed_since(it, &[Hook::Stop, Hook::Dispose], 0)
                        || self.has_failed_since(it, &all, open.mark)
                })
            }
        };
        if is_right && back == open.revision + 1 {
            return Ok(());
        }
        if let PutBackReason::Failed { component, .. } = reason {
            if back == open.revision + 1 && self.had_failed_before(component, open.mark) {
                return finding("finding 53", "");
            }
        }
        let revision = open.revision;
        let edits = &open.edits;
        finding(
            "unit 33, 52, 55",
            format!("revision {back} puts {revision} back, whose edits are {edits:?}: {reason:?}"),
        )
    }

    /// Unit 20, 33: an object that the change needs and that could not be built puts it back, also
    /// when another try could pass.
    pub fn nothing_that_it_built_has_failed(&self, open: &OpenChange) -> Checked {
        for (component, edit) in open.edits.iter().copied() {
            let comes = !self.there[component] && edit != Edit::Remove;
            let is_new = comes || matches!(edit, Edit::Setting | Edit::Kept);
            let name = self.graph.name_of(component);
            let had_a_cause = self.before.as_ref().is_none_or(|before| {
                let mut causes = before.causes.iter();
                causes.any(|cause| cause.component == name)
            });
            let is_alone = open.quiet.contains(&component)
                && !had_a_cause
                && !self.since.requested.contains(&component)
                && self.edits_since(component).next().is_none();
            let hooks = [Hook::Build, Hook::Initialize];
            if is_new && is_alone && self.has_failed_since(component, &hooks, open.mark) {
                let read = format!(
                    "the new object of `{name}` could not be built ({edit:?}), and revision {} is \
                     applied",
                    open.revision
                );
                return finding("unit 20, 33", read);
            }
        }
        Ok(())
    }

    /// The first line of the table of `plan-8-2-put-back.md`: when a change has ended as applied,
    /// and not only at the next rest, each object that it changes has its settings (unit 20).
    pub fn each_object_of_it_has_its_settings(&self, open: &OpenChange) -> Checked {
        let calls = self.calls();
        for (component, edit) in open.edits.iter().copied() {
            // It changes nothing of this component, which an earlier change can still have to build.
            // When that fails, the component was Failed before this change (unit 55, 58).
            let only_names_it = edit == Edit::Add && self.there[component];
            if edit == Edit::Remove || only_names_it || !self.graph.is_scripted(component) {
                continue;
            }
            let has = self.settings_of_its_object(component, &calls);
            let accepted = open.settings[component];
            if has.map(Settings::numbers) != Some(accepted.numbers()) {
                let read = format!(
                    "revision {} is applied, and `{}` has {has:?} and not {accepted:?}",
                    open.revision,
                    self.graph.name_of(component)
                );
                return finding("unit 20", read);
            }
        }
        Ok(())
    }

    /// `others_under_a_name`: an all-or-nothing change puts no other component under a name.
    pub fn names_another(&mut self, refused: &DefinitionError) -> Checked {
        let is_right = |place: &str| place.ends_with(".kind") || place.ends_with(".id");
        if refused.issues.iter().all(|issue| is_right(&issue.location)) {
            self.reached
                .saw("another component under a name, refused for all or nothing");
            return Ok(());
        }
        finding("T1", format!("a whole configuration: {refused}"))
    }

    /// T1: nothing of the request is at fault but that the component has gone. DrasiLib says it in
    /// this way when that happened after the request was sent, and with `NotFound` otherwise.
    pub fn has_gone_since(refused: &DefinitionError) -> bool {
        refused.issues.iter().all(|issue| {
            let says = "no component of the configuration is named";
            issue.location.starts_with("remove[") && issue.message.starts_with(says)
        })
    }

    /// The entries of this request that have another kind than the open change has under their name.
    pub fn differ_in_kind(&self, asked: &Asked) -> Vec<String> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let edits = asked.edits.iter().copied();
        let edits = edits.filter(|(_, edit)| *edit != Edit::Remove);
        let differ = edits.map(|(it, _)| it).filter(|it| {
            let comes = open.edit_of(*it).is_some_and(|edit| edit != Edit::Remove);
            comes && open.settings[*it].is_other != asked.settings[*it].is_other
        });
        let place = |it| format!("{}.{}", self.graph.section(it), self.graph.name_of(it));
        differ.map(place).collect()
    }

    /// T1: a name belongs to one component. So a partial definition is refused at these entries when
    /// the configuration has another kind under their names.
    pub fn names_these(places: &[String], refused: &DefinitionError) -> bool {
        !places.is_empty()
            && refused.issues.iter().all(|issue| {
                let is_named = places.contains(&issue.location);
                is_named && issue.message.contains("which the merge keeps")
            })
    }

    /// Unit 53: a definition is told that a change is open, whatever else it says. So that refusal is
    /// right only when the change has ended before it, and is applied. When it has gone back, the
    /// definition had met it while it was open: after that it would have been right.
    pub async fn met_an_open_change(&mut self) -> Checked {
        let open = self.open.as_ref().map(|open| open.revision);
        let open = open.expect("a change was open");
        let now = read(self.test.core().configuration())?;
        let is_open = now.open_change().is_some_and(|it| it.revision == open);
        if is_open || self.end_of(open).await?.is_some() {
            return finding("finding 59", "");
        }
        self.reached.saw("a refused change");
        Ok(())
    }

    /// Unit 20, 54 and 57: after a put-back each component that ran has the object from before, and
    /// goes on with its data unless the change had it begin again. What the change would have
    /// removed got no hook: `no_other_component_got_a_hook` sees that.
    pub(super) fn a_put_back_leaves_each_object(&self, seen: &Seen) -> Checked {
        let Some(before) = &self.before else {
            return Ok(());
        };
        for open in &self.since.put_back {
            for (component, edit) in open.edits.iter().copied() {
                let name = self.graph.name_of(component);
                let mut line = self.graph.above(component);
                let is_named = |it: &usize| {
                    self.is_armed(*it)
                        || self.since.requested.contains(it)
                        || self.edits_since(*it).next().is_some()
                };
                // One that had refused a setting, or that could not be built, gets a new object.
                let had_a_cause = before.causes.iter().any(|cause| cause.component == name);
                let runs = before.processes(component) && seen.processes(component);
                let others = self.since.put_back.iter();
                let others = others.filter(|it| it.edit_of(component).is_some());
                line.retain(|it| is_named(it) || self.since.asked.contains(it));
                if edit == Edit::Remove
                    || !self.graph.is_scripted(component)
                    || !runs
                    || had_a_cause
                    || is_named(&component)
                    || !line.is_empty()
                    || others.count() != 1
                {
                    continue;
                }
                let had = object_of(&before.calls, name);
                let has = object_of(&seen.calls, name);
                let calls = seen.calls[self.since.mark..].iter();
                let calls: Vec<&Call> = calls.filter(|call| call.component == name).collect();
                let built = calls.iter().filter(|call| call.hook == Hook::Build).count();
                let records = calls.iter().filter_map(|call| call.record());
                let loads = records.filter(|record| record.is_starting_data()).count();
                let goes_on = loads == 0 && seen.sent(component) >= before.sent(component);
                if had != has || built > 1 || edit != Edit::Setting && !goes_on {
                    let read = format!(
                        "{edit:?} of `{name}` was put back: it had the object {had:?} and has \
                         {has:?}, {built} were built, {loads} records of starting data, sent {:?} \
                         before and {:?} now",
                        before.sent(component),
                        seen.sent(component)
                    );
                    return finding("unit 20, 54", read);
                }
            }
        }
        Ok(())
    }
}
