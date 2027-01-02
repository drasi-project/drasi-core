// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The end of a process, and the next one. A logged graph goes on from its store `disk`, so what
//! the run remembers of the data and of the configuration stays. What a line said in the moment of
//! a crash counts for nothing: the next process says what was accepted.

use std::{collections::BTreeSet, fmt::Write as _, future::Future};

use drasi_lib::{definition::GraphDefinition, status::Flow};
use drasi_test_graph::{
    prelude::{Change, ComponentId, Error, PushError},
    Call, Hook, Script,
};
use tokio::select;

use super::{
    all_or_nothing::{Asked, Sent},
    finding, read, Checked, Run, Since,
};
use crate::{objects::not_disposed, script::How};

/// The rule of a finding that is none: the process ended in the middle of a line.
const THE_PROCESS_ENDED: &str = "the process ended";

/// What the waits of the run need.
#[derive(Default)]
pub struct Waits {
    /// Answers that took more than [`super::SLOW`].
    pub slow: Vec<String>,
    /// The store of a logged graph. Its crash ends each wait.
    pub disk: Option<Script>,
}

impl Waits {
    pub(super) async fn unless_it_crashes<T>(&self, work: impl Future<Output = T>) -> Checked<T> {
        let Some(disk) = &self.disk else {
            return Ok(work.await);
        };
        select! {
            biased;
            done = work => Ok(done),
            Ok(()) = disk.wait_crash() => finding(THE_PROCESS_ENDED, ""),
        }
    }
}

/// A process that has ended, and the beginning of the next one.
pub struct Ended {
    /// The line in which it ended.
    pub line: usize,
    /// How many writes the store had then.
    pub writes: u64,
    /// A line had asked for a crash that can have been its end.
    pub is_crash: bool,
    /// The number of calls when it ended, and when the next one had started.
    pub at: usize,
    pub until: usize,
    /// The components whose beginning in the next process can be one of its own: a line had named
    /// them since the last rest, or a sender of them had come or left.
    pub named: BTreeSet<usize>,
    /// Those that were to leave. The next process erases what is left of their data (LG3).
    pub left: BTreeSet<ComponentId>,
}

/// What the present line has asked, as long as it has no answer.
#[derive(Default)]
pub struct Unanswered {
    /// A change, its words, and the revision before it.
    pub change: Option<(Asked, Sent, How, u64)>,
    pub push: Option<UnansweredPush>,
    /// A command of the switch.
    pub switch: Option<(usize, Flow)>,
    /// A start or a retry.
    pub start: Option<usize>,
}

pub struct UnansweredPush {
    source: usize,
    /// In the log of the source.
    position: u64,
    change: Change,
    /// How many records the source had sent before it.
    sent: Option<u64>,
}

/// The processes of a logged graph.
#[derive(Default)]
pub struct Processes {
    pub ended: Vec<Ended>,
    /// The crashes that lines have asked for and that nobody has seen.
    armed: usize,
    pub unanswered: Unanswered,
    /// The configuration of the last answer, and its revision.
    pub configuration: Option<(u64, GraphDefinition)>,
    /// The objects of earlier processes whose `dispose` did not succeed.
    gone: BTreeSet<u64>,
    /// How many of them had ended at the last rest.
    rested: usize,
}

impl Processes {
    /// At a rest the present process has erased all that was to leave.
    pub(super) fn has_come_to_rest(&mut self) {
        self.rested = self.ended.len();
    }

    /// The component is in the configuration again. When no rest has come since a process ended,
    /// nobody knows whether the next one had erased it by then. Else it stays with its data.
    pub(super) fn may_have_kept(&mut self, id: &ComponentId) {
        for ended in &mut self.ended[self.rested..] {
            ended.left.remove(id);
        }
    }

    /// An object ends with its process, also without a `dispose`. So its build counts for nothing
    /// in the next one.
    pub(super) fn without_the_gone(&self, calls: &mut [Call]) {
        if self.gone.is_empty() {
            return;
        }
        let builds = calls.iter_mut().filter(|call| call.hook == Hook::Build);
        for build in builds.filter(|call| self.gone.contains(&call.object)) {
            build.succeeded = false;
        }
    }

    /// Where each process ended, and the last calls before the hooks of its end.
    pub fn text(&self, calls: &[Call]) -> String {
        let mut text = String::new();
        for (number, ended) in self.ended.iter().enumerate() {
            let how = if ended.is_crash { "crashed" } else { "ended" };
            let (line, writes) = (ended.line, ended.writes);
            let _ = writeln!(
                text,
                "process {} {how} in line {line}, at write {writes} of `disk`, after:",
                number + 1
            );
            let is_an_end = |call: &&Call| matches!(call.hook, Hook::Stop | Hook::Dispose);
            let ends = calls[..ended.at].iter().rev().take_while(is_an_end).count();
            let last = ended.at - ends;
            for call in &calls[last.saturating_sub(10)..last] {
                let _ = writeln!(text, "    {call}");
            }
        }
        text
    }
}

impl Run<'_> {
    pub fn has_crashed(&self) -> bool {
        self.waits.disk.as_ref().is_some_and(Script::crashed)
    }

    /// The process is to end at this write from now. The store has the write, or has it not.
    pub(super) fn arms_a_crash(&mut self, write: u64, is_stored: bool) {
        let Some(disk) = &self.waits.disk else {
            return;
        };
        match is_stored {
            true => disk.crash_after_write(write),
            false => disk.crash_at_write(write),
        }
        self.processes.armed += 1;
    }

    /// What the next process must have when this one ends.
    pub(super) async fn remembers_the_configuration(&mut self) -> Checked {
        if self.waits.disk.is_none() {
            return Ok(());
        }
        let core = self.test.core();
        let revision = || read(core.configuration()).map(|it| it.revision);
        loop {
            let before = revision()?;
            let export = self.export().await?;
            // An all-or-nothing change can be put back at any moment.
            if revision()? == before {
                self.processes.configuration = Some((before, export));
                return Ok(());
            }
        }
    }

    /// How many records each component has sent.
    pub(super) fn has_sent(&self) -> Vec<Option<u64>> {
        let metrics = self.test.core().progress_metrics().unwrap_or_default();
        let sent = |component: usize| {
            let name = self.graph.name_of(component);
            let metrics = metrics.iter().find(|it| it.name == name)?;
            metrics.outputs.first().map(|port| port.sent)
        };
        self.graph.all().map(sent).collect()
    }

    /// The source tells one change. When the process ends before the answer, the next one says
    /// whether the graph has it.
    pub(super) async fn tells(
        &mut self,
        source: usize,
        position: u64,
        change: Change,
    ) -> Checked<Result<(), PushError>> {
        if self.waits.disk.is_some() {
            self.processes.unanswered.push = Some(UnansweredPush {
                source,
                position,
                change: change.clone(),
                sent: self.has_sent()[source],
            });
        }
        let answer = self.told(source, position, change).await?;
        if answer.is_err() && self.has_crashed() {
            return finding(THE_PROCESS_ENDED, "");
        }
        self.processes.unanswered.push = None;
        if answer.is_ok() {
            *self.since.pushed.entry(source).or_default() += 1;
        }
        Ok(answer)
    }

    /// Ends the process, if it has not crashed, and goes on in the next one.
    pub(super) async fn next_process(&mut self) -> Checked {
        let mut is_crash = self.has_crashed();
        // A step that waits would hold the shutdown up.
        self.release();
        loop {
            let at = self.scripts.mark();
            let writes = self.waits.disk.as_ref().map_or(0, Script::writes);
            let answer = self.test.restart().await;
            self.processes.ended.push(Ended {
                line: self.lines,
                writes,
                is_crash: is_crash || self.processes.armed > 0,
                at,
                until: self.scripts.mark(),
                named: BTreeSet::new(),
                left: BTreeSet::new(),
            });
            let seen = usize::from(is_crash);
            self.processes.armed = self.processes.armed.saturating_sub(seen);
            let done = match self.has_crashed() {
                true => Ok(()),
                false => self.goes_on(answer.err()).await,
            };
            // The next one can crash too, as soon as in its start.
            is_crash = self.has_crashed();
            if !is_crash {
                return done;
            }
        }
    }

    /// What the next process has of what was asked before it, and what the run knows of it.
    async fn goes_on(&mut self, error: Option<Error>) -> Checked {
        let calls = self.calls();
        if let Some(error) = error {
            let causes = read(self.test.core().needs_fixing().await)?;
            let mut arms = self.arms.iter();
            let has_failed = arms.any(|arm| arm.fired(self.graph, &calls).is_some());
            if causes.is_empty() && !has_failed {
                return finding("LG4, P13", format!("the next process: {error}"));
            }
        }
        let at = self.processes.ended.last().expect("an end").at;
        for component in self.graph.all() {
            let name = self.graph.name_of(component);
            let now = not_disposed(&calls, name);
            let before = not_disposed(&calls[..at], name).into_iter();
            let gone = before.filter(|it| now.contains(it));
            self.processes.gone.extend(gone);
        }
        self.has_the_configuration().await?;
        let lost = self.has_the_unanswered_push();
        self.has_a_switch_of_the_user().await?;
        if let Some(component) = self.processes.unanswered.start.take() {
            // It can have begun again, which ends its error.
            self.slow.remove(&component);
            self.owe_an_error.remove(&component);
        }
        let now = self.look().await?;
        self.each_component_goes_on(&now, at, lost)?;

        let armed = self.arms.iter().map(|arm| arm.component);
        let named: BTreeSet<usize> = self.since.named().chain(armed).collect();
        let left = self.snapshots.have_left(at);
        let ended = self.processes.ended.iter_mut().rev();
        for ended in ended.take_while(|it| it.line == self.lines) {
            ended.named.extend(&named);
            ended.left.extend(left.iter().cloned());
        }
        self.since = Since {
            mark: self.scripts.mark(),
            ended: std::mem::take(&mut self.since.ended),
            begins_at: Some(at),
            ..Since::default()
        };
        // The code keeps no stop by a person (unit 6), so each one is to run. LG5 says that it is
        // kept, and that is open for the owner.
        for component in self.graph.all() {
            self.to_run[component] = Some(true);
            self.snapshots.wanted.insert(component, Some(true));
        }
        (self.before, self.will_wait, self.would_wait) = (None, None, None);
        (self.state_before, self.is_at_rest) = (None, false);
        let ended = self.processes.ended.last().expect("an end");
        self.reached.saw(match ended.is_crash {
            true => "a process that crashed",
            false => "a process that ended in order",
        });
        Ok(())
    }

    /// LG5, unit 5 and 56: the configuration is the one of the last answer, or the one of the
    /// request that got none. A change that was open is put back, or its removals go on.
    async fn has_the_configuration(&mut self) -> Checked {
        self.looks_at_the_open_change().await?;
        if let Some((asked, sent, how, was)) = self.processes.unanswered.change.take() {
            let later = read(self.test.core().configuration_changes(was).await)?;
            let mut later = later.into_iter().filter(|entry| entry.reverses.is_none());
            if let Some(entry) = later.next() {
                self.reached.saw("a change whose answer was lost");
                self.how = how;
                let taken = Box::pin(self.takes(&entry, asked, sent)).await;
                self.how = How::default();
                taken?;
            }
        }
        let now = read(self.test.core().configuration())?.revision;
        if let Some((revision, export)) = &self.processes.configuration {
            self.has_this_configuration("LG5, unit 5", export).await?;
            if *revision != now {
                let read = format!("the last answer was revision {revision}, and now it is {now}");
                return finding("LG5, unit 5", read);
            }
        }
        Ok(())
    }

    /// Whether the push without an answer is in the graph. Else the source tells it again (A16).
    fn has_the_unanswered_push(&mut self) -> Option<usize> {
        let push = self.processes.unanswered.push.take()?;
        let is_there = push
            .sent
            .is_some_and(|sent| self.has_sent()[push.source] == Some(sent + 1));
        let not_told = &mut self.outside(push.source).not_told;
        not_told.retain(|(position, _)| *position != push.position);
        if is_there {
            self.reached.saw("a push whose answer was lost");
            return Some(push.source);
        }
        // They are told in the order of the log.
        let after = not_told.partition_point(|(position, _)| *position < push.position);
        not_told.insert(after, (push.position, push.change));
        None
    }

    /// LG5, G3: a switch whose command got no answer is as before the command, or as after it.
    pub async fn has_a_switch_of_the_user(&mut self) -> Checked {
        let Some((component, new)) = self.processes.unanswered.switch.take() else {
            return Ok(());
        };
        let Some(info) = self
            .info(component)
            .await?
            .filter(|_| self.there[component])
        else {
            return Ok(());
        };
        let old = self.flow[component];
        let is_on = |flow: Flow| flow == Flow::On;
        let mut both = [new, old].into_iter();
        let Some(flow) = both.find(|flow| is_on(*flow) == is_on(info.flow)) else {
            let (name, is) = (&info.name, info.flow);
            let read = format!("the switch of `{name}` was {old:?}, then {new:?}, and is {is:?}");
            return finding("LG5, G3", read);
        };
        self.flow[component] = flow;
        self.snapshots.switches.insert(info.id, flow);
        Ok(())
    }

    /// Whether only data has come to the component since the last rest, and to those above it.
    pub fn is_left_alone(&self, component: usize) -> bool {
        let named: BTreeSet<usize> = self.since.named().collect();
        let mut line = self.graph.above(component).into_iter().chain([component]);
        line.all(|it| !named.contains(&it) && !self.is_armed(it))
    }

    /// How many changes of the source the graph has taken since the last rest. `lost`: the source
    /// whose last one got no answer.
    pub fn told_since(&self, source: usize, lost: Option<usize>) -> u64 {
        let pushed = self.since.pushed.get(&source).copied().unwrap_or_default();
        pushed + u64::from(lost == Some(source))
    }
}

impl Since {
    /// The components that a line has named, and the readers of one that came or left.
    fn named(&self) -> impl Iterator<Item = usize> + '_ {
        let sets = [&self.asked, &self.moving, &self.near, &self.unsure];
        let edited = self.edits.iter().map(|(component, _)| *component);
        sets.into_iter().flatten().copied().chain(edited)
    }
}
