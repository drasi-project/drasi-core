// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How a change stops what it stops (unit 62, decision 109): each object is told the way that its
//! change named, and with a drain nothing is lost of what a component had been sent.

use std::collections::{BTreeMap, BTreeSet};

use drasi_lib::management::ChangeStop;
use drasi_test_graph::{
    prelude::{Record, StopMode},
    Call, Hook, With,
};

use crate::{
    graphs::BUFFER,
    run::{finding, Accepted, Checked, Run, Seen},
    script::Edit,
};

impl Accepted {
    /// The change gives the component another object, or takes it or a sender of it away.
    fn stops(&self, run: &Run<'_>, component: usize) -> bool {
        let has = |it: usize, edits: &[Edit]| {
            let mut its = self.edits.iter().filter(|(edited, _)| *edited == it);
            its.any(|(_, edit)| edits.contains(edit))
        };
        let goes = [Edit::Remove, Edit::Another];
        let own = [Edit::Remove, Edit::Another, Edit::Setting, Edit::Kept];
        let mut senders = run.graph.reads(component).iter();
        has(component, &own) || senders.any(|sender| has(*sender, &goes))
    }

    fn touches(&self, run: &Run<'_>, component: usize) -> bool {
        let edited = |it: &usize| self.edits.iter().any(|(edited, _)| edited == it);
        edited(&component) || run.graph.reads(component).iter().any(edited)
    }
}

impl Run<'_> {
    /// More was pushed above it since the last rest than a buffer holds, so it can have lost its
    /// place (S3). That stops it too, and a later change or a sender that is gone can hide it.
    fn can_be_too_slow(&self, component: usize) -> bool {
        let pushed = &self.since.pushed;
        let above = self.graph.above(component).into_iter();
        let mut above = above.filter_map(|it| pushed.get(&it));
        above.any(|pushed| *pushed > BUFFER as u64)
    }

    /// The Graph Time stands still, so its drain can come to its limit.
    fn joins_late(&self, component: usize) -> bool {
        self.graph.window.is_some_and(|(join, _)| join == component)
    }

    /// The one change since the last rest that can have stopped the component. None when another
    /// one, a request or a failure can have stopped it too.
    fn only_change_of(&self, seen: &Seen, component: usize) -> Option<&Accepted> {
        let name = self.graph.name_of(component);
        let before = self.before.as_ref()?;
        // One that is gone is a cause for its readers only.
        let mut causes = before.causes.iter().chain(&seen.causes);
        let has_a_cause = causes.any(|it| it.component == name && it.cannot.is_none());
        // One that waits for a sender has nothing to finish, also with a drain (unit 62, G5).
        let mut line = self.graph.above(component).into_iter().chain([component]);
        let waits = line.any(|it| !before.processes(it));
        if has_a_cause
            || waits
            || self.joins_late(component)
            || self.can_be_too_slow(component)
            || !self.graph.is_scripted(component)
            || self.is_armed(component)
            || self.since.requested.contains(&component)
        {
            return None;
        }
        let mut changes = self.since.changes.iter();
        let change = changes.find(|it| it.touches(self, component))?;
        let is_the_only_one = !changes.any(|it| it.touches(self, component));
        (is_the_only_one && change.stops(self, component)).then_some(change)
    }

    /// Unit 62, P3, P5: a change that stops at once tells `Abort`, and each other one `Drain`.
    pub(super) fn each_stop_is_as_its_change_says(&self, seen: &Seen) -> Checked {
        for component in self.graph.all() {
            let Some(change) = self.only_change_of(seen, component) else {
                continue;
            };
            let name = self.graph.name_of(component);
            let expected = With::Stop(match change.stop {
                ChangeStop::StopAtOnce => StopMode::Abort,
                ChangeStop::DrainThenStop => StopMode::Drain,
            });
            let calls = seen.calls[self.since.mark..].iter();
            let mut stops = calls.filter(|it| it.component == name && it.hook == Hook::Stop);
            if let Some(stop) = stops.find(|stop| stop.with != expected) {
                let own = seen.calls[self.since.mark..].iter();
                let own = own.filter(|it| it.component == name);
                let read = format!(
                    "{stop} was told {:?} by a change that says {:?}: {:?}. Its calls: {:?}",
                    stop.with,
                    change.stop,
                    change.edits,
                    own.map(ToString::to_string).collect::<Vec<_>>(),
                );
                return finding("unit 62, P5", read);
            }
        }
        Ok(())
    }

    /// P5, G5, UF6: a component that leaves with a drain takes what its senders had sent when the
    /// change was sent, and its readers take what it sent for that.
    pub(super) fn a_drain_finishes_the_work(&self, seen: &Seen) -> Checked {
        let Some(before) = &self.before else {
            return Ok(());
        };
        for component in self.graph.all() {
            let Some(change) = self.only_change_of(seen, component) else {
                continue;
            };
            let leaves =
                change.edits.contains(&(component, Edit::Remove)) && !self.there[component];
            let mut near = self.graph.above(component);
            near.extend(self.graph.readers(component));
            near.push(component);
            // A reader that waits for another sender, which stays, loses what it has not processed
            // of this one (G5). Those that read this one themselves wait because it has left.
            let readers = self.graph.readers(component);
            let others = readers.iter().flat_map(|it| self.graph.reads(*it)).copied();
            let others = others.filter(|it| !near.contains(it));
            let others = others.filter(|it| !self.graph.above(*it).contains(&component));
            let others: BTreeSet<usize> = others.collect();
            let waits = others
                .iter()
                .any(|it| self.there[*it] && !seen.processes(*it));
            near.extend(others);
            // One that is Running can still wait for a sender that has no state (G10).
            let has_its_places = |it: usize| {
                let mut senders = self.graph.reads(it).iter();
                senders.all(|sender| before.place(self.graph, it, *sender).is_some())
            };
            let is_free = |it: &usize| {
                before.processes(*it)
                    && has_its_places(*it)
                    && !self.is_armed(*it)
                    && !self.since.requested.contains(it)
                    && !self.since.switched.contains(it)
                    && self.graph.is_scripted(*it)
                    && !self.joins_late(*it)
                    && !self.can_be_too_slow(*it)
                    && !before.causes.iter().chain(&seen.causes).any(|cause| {
                        cause.component == self.graph.name_of(*it) && cause.cannot.is_none()
                    })
            };
            let others = self.since.changes.iter();
            let mut others = others.filter(|other| other.mark != change.mark);
            let is_alone = !others.any(|other| near.iter().any(|it| other.touches(self, *it)));
            if !leaves
                || change.stop == ChangeStop::StopAtOnce
                || !is_alone
                || waits
                || !near.iter().all(is_free)
            {
                continue;
            }
            let name = self.graph.name_of(component);
            let records = |name: &'static str| {
                let calls = seen.calls.iter();
                let calls = calls.filter(move |it| it.component == name && it.succeeded);
                calls
                    .filter_map(Call::record)
                    .filter(|it| !it.is_starting_data())
            };
            let mut taken: BTreeMap<&str, &Record> = BTreeMap::new();
            taken.extend(records(name).map(|record| (record.port(), record)));
            for sender in self.graph.reads(component) {
                let from = self.graph.name_of(*sender);
                let sent = change.sent[*sender].unwrap_or_default();
                let has = taken.get(from).map_or(0, |it| it.id().position().number());
                let had = before
                    .place(self.graph, component, *sender)
                    .unwrap_or_default();
                if has.max(had) < sent {
                    let read = format!(
                        "`{name}` left with a drain and took {has} of the {sent} records that \
                         `{from}` had sent"
                    );
                    return finding("P5, G5, UF6", read);
                }
            }
            // What it took before the last rest has come to its readers by then.
            let since = seen.calls[before.calls.len().min(seen.calls.len())..].iter();
            let since = since.filter(|it| it.component == name && it.succeeded);
            let mut since = since.filter_map(Call::record);
            let Some(last) = since.rfind(|it| !it.is_starting_data()) else {
                continue;
            };
            for reader in self.graph.readers(component) {
                let reader = self.graph.name_of(reader);
                let got = records(reader).rfind(|record| record.port() == name);
                if got.and_then(|got| got.id().cause()) != Some(last.id()) {
                    let read = format!(
                        "`{name}` left with a drain, and the last record that it took is {}. \
                         `{reader}` has not got what came of it",
                        last.id()
                    );
                    return finding("P5, G5, UF6", read);
                }
            }
        }
        Ok(())
    }
}
