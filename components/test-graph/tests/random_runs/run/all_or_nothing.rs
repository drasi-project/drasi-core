// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A change that is all or nothing. It is open from its acceptance to its end, and it ends by
//! itself: applied, or put back. So what the run remembers of it waits for that end, and the run
//! looks for it before each line and at each rest.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use drasi_contracts::configuration_change::{
    ChangeRecord, ConfigurationChange, ConfigurationOperation, PutBackReason,
};
use drasi_lib::{
    definition::GraphDefinition,
    management::{ApplyOutcome, CommittedConfiguration},
    status::{Cause, ChangeEnd},
    DrasiError,
};
use drasi_test_graph::prelude::ComponentId;

use super::{finding, read, snapshots::differ, Accepted, Checked, Run};
use crate::{graphs::Settings, objects::has_started_with, script::Edit};

/// What a request asks for, beside its words.
#[derive(Clone)]
pub struct Asked {
    pub edits: Vec<(usize, Edit)>,
    pub settings: Vec<Settings>,
    /// Whether the request wants each component to be there. None for one that it does not name.
    pub there: Vec<Option<bool>>,
    /// The IDs of a snapshot, and its configuration.
    pub snapshot: Option<(Vec<Option<ComponentId>>, GraphDefinition)>,
}

/// What was there when a request was sent.
#[derive(Clone)]
pub struct Sent {
    /// The number of calls.
    pub mark: usize,
    /// An all-or-nothing change was open.
    pub was_open: bool,
    at: Instant,
    is_planned: bool,
    /// How many processes had ended.
    processes: usize,
    /// How many records each component had sent.
    records: Vec<Option<u64>>,
    /// The accepted configuration, for a request that is all or nothing.
    before: Option<GraphDefinition>,
}

/// An all-or-nothing change that was accepted.
pub struct OpenChange {
    pub revision: u64,
    pub edits: Vec<(usize, Edit)>,
    /// The settings and the ID of each component with it.
    pub settings: Vec<Settings>,
    pub ids: Vec<Option<ComponentId>>,
    /// The number of calls when it was sent.
    pub mark: usize,
    /// The graph was at rest then.
    is_planned: bool,
    /// Its components that no line had named since the last rest.
    pub quiet: BTreeSet<usize>,
    pub is_withdrawn: bool,
    processes: usize,
    sent: Instant,
    limit: Duration,
    will_wait: Option<(Vec<Cause>, usize)>,
    /// The configuration that a put-back brings again, with every ID.
    pub before: GraphDefinition,
    snapshot: Option<GraphDefinition>,
}

impl OpenChange {
    pub fn is_over_its_limit(&self) -> bool {
        self.sent.elapsed() >= self.limit
    }

    pub fn edit_of(&self, component: usize) -> Option<Edit> {
        let mut edits = self.edits.iter();
        let edit = edits.find(|(it, _)| *it == component);
        edit.map(|(_, edit)| *edit)
    }
}

/// How an all-or-nothing change ended: the revision that put it back and why, or none.
pub type End = Option<(u64, PutBackReason)>;

impl Run<'_> {
    pub(super) async fn is_to_send(&mut self, asked: &Asked) -> Checked<Sent> {
        let before = match self.how.all_or_nothing {
            Some(_) => Some(self.export().await?),
            None => None,
        };
        let sent = Sent {
            mark: self.scripts.mark(),
            was_open: self.open.is_some(),
            at: Instant::now(),
            is_planned: self.is_at_rest,
            processes: self.processes.ended.len(),
            records: self.has_sent(),
            before,
        };
        if self.graph.is_logged {
            let revision = read(self.test.core().configuration())?.revision;
            let asked = (asked.clone(), sent.clone(), self.how, revision);
            self.processes.unanswered.change = Some(asked);
        }
        Ok(sent)
    }

    /// Whether this is not the first process since the change was sent.
    pub fn is_in_a_later_process(&self, open: &OpenChange) -> bool {
        self.processes.ended.len() > open.processes
    }

    /// What the run remembers of an accepted request: now, or when its change has ended. `change`
    /// is its entry in the journal.
    pub(super) async fn takes(
        &mut self,
        change: &ConfigurationChange,
        mut asked: Asked,
        mut sent: Sent,
    ) -> Checked {
        if sent.was_open {
            // That change had ended when this request came, and only now the run knows how.
            self.reads_it_again(&mut asked);
            let was_put_back = matches!(self.since.ended.last(), Some((_, Some(_))));
            let open = self.since.put_back.last().filter(|_| was_put_back);
            if let (Some(open), Some(before)) = (open, &mut sent.before) {
                before.clone_from(&open.before);
            }
        }
        let mark = sent.mark;
        for (component, edit) in &asked.edits {
            let ids = asked.snapshot.as_ref().map(|(ids, _)| ids);
            let id = ids.and_then(|ids| ids[*component].clone());
            if let (Edit::Add | Edit::Another, Some(id)) = (edit, id) {
                self.comes_back_with(id, mark);
            }
        }
        let ids = self.ids_with(change, &asked);
        // The next process is asked for nothing that is booked here.
        self.processes.unanswered.change = None;
        self.since.changes.push(Accepted {
            edits: asked.edits.clone(),
            stop: self.how.stop.unwrap_or_default(),
            mark,
            sent: std::mem::take(&mut sent.records),
        });
        let changes = change.revision != change.from_revision;
        let (Some(limit), true) = (self.how.all_or_nothing, changes) else {
            let is_snapshot = asked.snapshot.is_some();
            self.accepted(&asked.edits, asked.settings, mark, is_snapshot, ids)?;
            self.has_the_ids()?;
            self.remembers_the_configuration().await?;
            return match &asked.snapshot {
                Some((_, export)) => self.has_this_configuration("unit 10, 24, 25", export).await,
                None => Ok(()),
            };
        };
        let is_quiet = |it: &usize| {
            let since = &self.since;
            !since.asked.contains(it) && !since.moving.contains(it) && !since.near.contains(it)
        };
        let quiet = asked.edits.iter().map(|(it, _)| *it).filter(is_quiet);
        let quiet = quiet.collect();
        for (component, edit) in &asked.edits {
            let comes = *edit != Edit::Remove && !self.there[*component];
            self.since.moving.insert(*component);
            if comes || *edit == Edit::Remove {
                self.since.unsure.insert(*component);
            }
            if comes {
                self.since.near.extend(self.graph.readers(*component));
            }
            // What it removes gets no hook before it is applied (unit 34).
            if *edit != Edit::Remove {
                self.since.asked.insert(*component);
            }
        }
        self.last_whole = Some(change.revision);
        self.open = Some(OpenChange {
            revision: change.revision,
            edits: asked.edits,
            settings: asked.settings,
            ids,
            mark,
            is_planned: sent.is_planned,
            quiet,
            is_withdrawn: false,
            processes: sent.processes,
            sent: sent.at,
            limit: Duration::from_millis(limit),
            will_wait: self.would_wait.take(),
            before: sent.before.expect("the configuration before it"),
            snapshot: asked.snapshot.map(|(_, export)| export),
        });
        self.remembers_the_configuration().await?;
        self.looks_at_the_open_change().await
    }

    /// The edits that lead to what was asked for from the configuration that is there now.
    fn reads_it_again(&self, asked: &mut Asked) {
        let all = || self.graph.all();
        let there = all().map(|it| asked.there[it].unwrap_or(self.there[it]));
        let there: Vec<bool> = there.collect();
        for component in all().filter(|it| asked.there[*it] != Some(true)) {
            asked.settings[component] = self.settings[component];
        }
        let ids = asked.snapshot.as_ref().map(|(ids, _)| &**ids);
        asked.edits = self.edits_to(&there, &asked.settings, ids);
    }

    /// The ID of each component with this change. The journal has those of the new ones.
    fn ids_with(&self, change: &ConfigurationChange, asked: &Asked) -> Vec<Option<ComponentId>> {
        let mut ids = self.snapshots.ids.clone();
        for (component, edit) in &asked.edits {
            if *edit == Edit::Remove {
                ids[*component] = None;
            }
        }
        for operation in &change.operations {
            let ConfigurationOperation::Added {
                record: ChangeRecord::Component(record),
            } = operation
            else {
                continue;
            };
            if let Some(component) = self.graph.place(record.name.as_ref()) {
                ids[component] = Some(record.id.clone());
            }
        }
        ids
    }

    /// How the change that gave this revision ended, if it has. The journal says it in every
    /// process that comes later, and after a request whose answer was lost.
    pub async fn end_of(&self, revision: u64) -> Checked<End> {
        let later = read(self.test.core().configuration_changes(revision).await)?;
        // The entry that puts a change back is the next one.
        let next = later.into_iter().next();
        let next = next.filter(|next| next.reverses == Some(revision));
        match next.map(|next| (next.revision, next.reason)) {
            None => Ok(None),
            Some((back, Some(reason))) => Ok(Some((back, reason))),
            Some((back, None)) => {
                let read = format!("revision {back} puts {revision} back, and says not why");
                finding("unit 22", read)
            }
        }
    }

    /// Notices the end of the open change.
    pub async fn looks_at_the_open_change(&mut self) -> Checked {
        let Some(open) = &self.open else {
            return Ok(());
        };
        let revision = open.revision;
        let now = read(self.test.core().configuration())?;
        if now.open_change().is_some_and(|it| it.revision == revision) {
            return Ok(());
        }
        let end = self.end_of(revision).await?;
        let open = self.open.take().expect("it was open");
        self.since.ended.push((revision, end.clone()));
        match end {
            Some((back, reason)) => self.was_put_back(open, back, reason, &now).await,
            None => self.was_applied(open, &now).await,
        }
    }

    async fn was_applied(&mut self, open: OpenChange, now: &CommittedConfiguration) -> Checked {
        self.reached.saw("an all-or-nothing change that is applied");
        // Another change can have been accepted since.
        let is_the_last = now.revision == open.revision;
        let mut found = self.nothing_that_it_built_has_failed(&open);
        // In a later process an object can have failed since. The next rest asks each one.
        if is_the_last && !self.is_in_a_later_process(&open) {
            found = found.and_then(|()| self.each_object_of_it_has_its_settings(&open));
        }
        let waited = |it: &&usize| !self.there[**it] && open.edit_of(**it).is_some();
        let named = self.since.requested.iter().filter(waited);
        let named: Vec<usize> = named.copied().collect();
        let is_at_rest = std::mem::replace(&mut self.is_at_rest, open.is_planned);
        let is_snapshot = open.snapshot.is_some();
        let taken = self.accepted(&open.edits, open.settings, open.mark, is_snapshot, open.ids);
        self.is_at_rest = is_at_rest;
        // A request can have come while the component waited for its change (unit 57).
        for component in named {
            self.to_run[component] = None;
            self.snapshots.wanted.insert(component, None);
        }
        taken.and(found)?;
        if is_the_last {
            self.has_the_ids()?;
        }
        match &open.snapshot {
            Some(export) if is_the_last => {
                self.has_this_configuration("unit 10, 24, 25", export).await
            }
            _ => Ok(()),
        }
    }

    async fn was_put_back(
        &mut self,
        open: OpenChange,
        back: u64,
        reason: PutBackReason,
        now: &CommittedConfiguration,
    ) -> Checked {
        self.reached.saw(match &reason {
            PutBackReason::Failed { .. } => "a put-back after a failure",
            PutBackReason::TimeLimit => "a put-back at the time limit",
            PutBackReason::Withdrawn => "a put-back after a withdrawal",
            PutBackReason::NewInstance => "a put-back by a new process",
            PutBackReason::StoreFailed { .. } => "a put-back for the store",
        });
        let found = self.the_put_back_has_its_cause(&open, back, &reason);
        let before = open.before.clone();
        let is_the_last = now.revision == back;
        if is_the_last && self.graph.is_logged {
            self.processes.configuration = Some((back, before.clone()));
        }
        self.will_wait.clone_from(&open.will_wait);
        let calls = self.calls();
        for (component, edit) in open.edits.iter().copied() {
            if edit == Edit::Remove {
                continue;
            }
            if !self.there[component] {
                // It was in the graph until now (unit 57).
                self.left_with(component, open.ids[component].clone(), open.mark);
                continue;
            }
            let name = self.graph.name_of(component);
            let setting = open.settings[component].setting;
            let has_begun_again = edit == Edit::Setting
                && has_started_with(&calls[open.mark..], &calls, name, setting);
            // Nothing tells it of a query.
            if has_begun_again || !self.graph.is_scripted(component) {
                self.slow.remove(&component);
                self.owe_an_error.remove(&component);
                self.snapshots.have_run.remove(&component);
            }
        }
        self.since.put_back.push(open);
        found?;
        match is_the_last {
            true => self.has_this_configuration("unit 20, 22", &before).await,
            false => Ok(()),
        }
    }

    /// Unit 52, 53: no change is open when the graph is at rest, and `settled` says how each one
    /// ended.
    pub async fn each_change_has_ended(&mut self) -> Checked {
        self.looks_at_the_open_change().await?;
        if let Some(open) = &self.open {
            let read = format!("revision {} is open at rest", open.revision);
            return finding("unit 52, P12", read);
        }
        for (revision, end) in std::mem::take(&mut self.since.ended) {
            let now = read(self.test.core().configuration())?.revision;
            let expected = match end {
                Some((revision, reason)) => ChangeEnd::PutBack { revision, reason },
                None if now == revision => ChangeEnd::Applied,
                None => ChangeEnd::Replaced { by: now },
            };
            let what = format!("the end of revision {revision}");
            let settled = self.test.core().settled(revision);
            let settled = Self::at_once(&mut self.waits, "P12", what, settled).await?;
            let settled = read(settled)?;
            if settled.ended != expected {
                let read = format!(
                    "revision {revision} ended with {:?}, and the journal says {expected:?}",
                    settled.ended
                );
                return finding("unit 22, 52", read);
            }
        }
        Ok(())
    }

    /// The answer to a request that came while a change was open. After an acceptance that change
    /// has ended.
    pub async fn answered_while_open(
        &mut self,
        answer: &Result<ApplyOutcome, DrasiError>,
        was: u64,
        is: u64,
    ) -> Checked {
        let open = self.open.as_ref().map(|open| open.revision);
        let open = open.expect("a change was open");
        match answer {
            Err(error) => {
                if let DrasiError::ChangeInProgress { open: named } = error {
                    self.reached
                        .saw("a definition that comes while a change is open");
                    if *named != open {
                        let read = format!("revision {open} is open, and the answer is {error}");
                        return finding("unit 53", read);
                    }
                }
                // Nothing but its put-back moves the revision.
                let is_right = is == was || self.end_of(open).await?.is_some_and(|it| it.0 == is);
                if !is_right {
                    let read = format!("a refused change ({error}): revision {was}, now {is}");
                    return finding("U2", read);
                }
            }
            Ok(outcome) => {
                self.looks_at_the_open_change().await?;
                if self.open.is_some() {
                    let revision = outcome.revision;
                    let read = format!("revision {revision} was accepted while {open} is open");
                    return finding("unit 53", read);
                }
            }
        }
        Ok(())
    }

    /// Unit 52: an open change can be withdrawn, and one that has ended cannot.
    pub(super) async fn withdraw(&mut self) -> Checked {
        let open = self.open.as_ref().map(|open| open.revision);
        let Some(revision) = open.or(self.last_whole) else {
            return Ok(());
        };
        let what = format!("the withdrawal of revision {revision}");
        let withdrawal = self.test.core().withdraw(revision);
        let answer = Self::at_once(&mut self.waits, "P12", what.clone(), withdrawal).await;
        let has_crashed = self.has_crashed();
        if let Some(open) = self.open.as_mut().filter(|_| has_crashed) {
            // Perhaps nobody got the answer. The next process says whether it has the withdrawal.
            open.is_withdrawn = true;
        }
        match (answer?, &mut self.open) {
            (Ok(back), Some(open)) if back == revision + 1 => open.is_withdrawn = true,
            (Err(DrasiError::NoOpenChange), _) => {}
            (answer, open) => {
                let read = format!("{what}, which was open: {}: {answer:?}", open.is_some());
                return finding("unit 52", read);
            }
        }
        self.looks_at_the_open_change().await?;
        match &self.open {
            None => Ok(()),
            Some(_) => finding("unit 52", format!("it is open after {what}")),
        }
    }

    pub(super) async fn has_this_configuration(
        &self,
        rule: &'static str,
        expected: &GraphDefinition,
    ) -> Checked {
        let now = self.export().await?;
        match now == *expected {
            true => Ok(()),
            false => finding(rule, differ(expected, &now)),
        }
    }
}
