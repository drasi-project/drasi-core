// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The runs that `make_runs.py` writes, cut into stretches.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{ensure, Context as _};
use drasi_scripted_components::Hook;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::left_out::{Left, DIFFERS, LEFT_OUT};

/// The components of the model, by their numbers.
pub(super) const NAMES: [&str; 2] = ["orders", "email"];

/// The settings of the objects of each component that has one, in order.
pub(super) type Objects = BTreeMap<String, Vec<u64>>;

/// A file of `unit_runs`.
#[derive(Deserialize)]
pub(super) struct File {
    pub(super) instance: String,
    pub(super) seed: String,
    pub(super) given: Given,
    pub(super) runs: Vec<Vec<Step>>,
}

/// The constants of the instance.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Given {
    pub(super) n: usize,
    pub(super) first: Vec<u64>,
    pub(super) auto_start: Vec<usize>,
    /// The components that are built with the part that can be absent.
    pub(super) uses: Vec<usize>,
    pub(super) persistent: bool,
}

#[derive(Deserialize)]
pub(super) struct Step {
    #[serde(rename = "do")]
    pub(super) action: String,
    #[serde(default)]
    pub(super) picks: Picks,
    pub(super) outcome: String,
    pub(super) set: Map<String, Value>,
    /// The state after this step is at rest, and a host reads this there.
    pub(super) seen: Option<Seen>,
}

impl Step {
    /// The graph does not take it by itself.
    pub(super) fn is_from_outside(&self) -> bool {
        let outside = ["fails", "stop", "shutdown", "withdraw", "timeLimit"];
        outside.contains(&&self.action[..])
    }
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Picks {
    pub(super) c: Option<usize>,
    pub(super) ok: Option<bool>,
    #[serde(default)]
    pub(super) target: Vec<u64>,
    pub(super) mode: Option<String>,
    pub(super) request: Option<u64>,
    pub(super) fault: Option<bool>,
    pub(super) conflict: Option<bool>,
    pub(super) boundary: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Seen {
    pub(super) needs_fixing: Vec<Fix>,
    pub(super) graph_status: String,
    pub(super) failed: Vec<usize>,
}

#[derive(Clone, Deserialize)]
pub(super) struct Fix {
    pub(super) component: usize,
    pub(super) problem: String,
}

/// The fields of `State` that the driver reads.
#[derive(Clone, Deserialize)]
pub(super) struct State {
    pub(super) life: String,
    pub(super) config: Vec<u64>,
    pub(super) revision: u64,
    pub(super) journal: Vec<Entry>,
    pub(super) nodes: Vec<Node>,
    pub(super) change: Change,
    pub(super) keeping: bool,
    pub(super) part: bool,
}

impl State {
    /// The open change names the component.
    pub(super) fn is_changing(&self, c: usize) -> bool {
        !self.change.phase.is_empty() && self.change.previous[c] != self.config[c]
    }

    /// The open change has still to build an object of the component before its apply: the first
    /// one of a component that it adds, or a new one beside the object that the component has.
    pub(super) fn is_to_prepare(&self, c: usize) -> bool {
        let node = &self.nodes[c];
        let needs_another = node.update == "Recreate" || node.state == "Failed";
        let needs_one = match node.active {
            0 => self.is_changing(c) && self.change.previous[c] == 0,
            _ => self.is_changing(c) && needs_another,
        };
        needs_one && self.config[c] != 0 && node.staged != self.config[c]
    }

    /// Its removal is accepted, and no open change holds it back.
    pub(super) fn is_removed(&self, c: usize) -> bool {
        self.nodes[c].leaving && !self.is_changing(c)
    }
}

#[derive(Clone, Deserialize)]
pub(super) struct Entry {
    pub(super) revision: u64,
    pub(super) request: u64,
    pub(super) mode: String,
    pub(super) reverses: u64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Node {
    pub(super) state: String,
    pub(super) active: u64,
    pub(super) staged: u64,
    pub(super) to_run: bool,
    pub(super) failure: String,
    pub(super) update: String,
    pub(super) stale: bool,
    pub(super) leaving: bool,
}

impl Node {
    pub(super) fn has_object(&self) -> bool {
        self.active != 0 || self.staged != 0
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Change {
    pub(super) phase: String,
    pub(super) previous: Vec<u64>,
    /// The components of the change that could not be built before its apply.
    pub(super) not_built: Vec<usize>,
}

pub(super) fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/management/unit_runs")
}

/// The folder that `DRASI_UNIT_RUNS` names, or the committed one.
pub(super) fn folder() -> PathBuf {
    std::env::var_os("DRASI_UNIT_RUNS").map_or_else(committed, PathBuf::from)
}

pub(super) fn file(folder: &Path, instance: &str) -> anyhow::Result<File> {
    let path = folder.join(format!("{instance}.json"));
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let file: File = serde_json::from_str(&text).with_context(|| path.display().to_string())?;
    // What the driver takes for granted about an instance.
    ensure!(file.instance == instance && file.given.n == NAMES.len());
    ensure!(!file.given.persistent && file.given.uses.iter().all(|c| *c == 1));
    Ok(file)
}

/// A step of the host or a failure of a running component, and the steps of the graph after it,
/// up to the next state at rest. The first one of a run is the build of the instance.
pub(super) struct Stretch<'a> {
    /// The number of its first step in the run.
    pub(super) at: usize,
    pub(super) steps: &'a [Step],
    pub(super) before: State,
    /// The states after each step.
    pub(super) states: Vec<State>,
    pub(super) seen: &'a Seen,
    /// The instance was stopped while it had no component, and was not started since.
    pub(super) stopped_empty: bool,
    /// The next end of an all-or-nothing change is that its time limit passes.
    pub(super) passes_the_limit: bool,
}

impl<'a> Stretch<'a> {
    pub(super) fn first(&self) -> &'a Step {
        &self.steps[0]
    }

    pub(super) fn after(&self) -> &State {
        &self.states[self.states.len() - 1]
    }

    /// The component that the first step picked.
    pub(super) fn component(&self) -> anyhow::Result<usize> {
        self.first().picks.c.context("the step picks no component")
    }

    /// This stretch has the end of a change of the host, and a host can read it.
    pub(super) fn ends_a_change(&self) -> bool {
        let is_new = self.first().outcome == "Accepted" || !self.before.change.phase.is_empty();
        is_new && self.after().change.phase.is_empty() && self.after().life != "ShutDown"
    }

    /// The instance is stopped or shut down while the graph is at work.
    pub(super) fn is_interrupted(&self) -> bool {
        let mut later = self.steps[1..].iter();
        later.any(|step| ["stop", "shutdown"].contains(&&step.action[..]))
    }

    /// The components whose `run` fails while the graph is at work.
    pub(super) fn failed_meanwhile(&self) -> BTreeSet<usize> {
        let mut later: Vec<_> = self.steps[1..].iter().collect();
        later.retain(|step| step.action == "fails");
        later.iter().filter_map(|step| step.picks.c).collect()
    }

    /// Where the order of the run counts, with the state before it: a step from outside after
    /// the first, and a failure that puts the change back.
    pub(super) fn points(&self) -> impl Iterator<Item = (usize, &State)> {
        let steps = self.steps_from().enumerate().skip(1);
        let points =
            steps.filter(|(_, (step, _))| step.is_from_outside() || step.outcome == "PutBack");
        points.map(|(at, (_, before))| (at, before))
    }

    /// How many calls of each hook the run has in the stretch before a step.
    pub(super) fn calls_before(&self, at: usize) -> BTreeMap<(usize, Hook), u64> {
        let mut counts = BTreeMap::new();
        let steps = self.steps_from().take(at);
        for (c, hook, _) in steps.flat_map(|(step, before)| calls_of(step, before)) {
            *counts.entry((c, hook)).or_insert(0) += 1;
        }
        counts
    }

    /// The graph makes a call before a point and one after it that it makes one after the other, in
    /// an order of its own: the builds of first objects, the updates on an object, the removals.
    pub(super) fn is_in_its_own_order(&self, at: usize, before: &State) -> bool {
        let mut earlier = self.steps[..at].iter();
        let mut held = self.held(at, before).into_iter();
        earlier.any(|step| ["build", "update"].contains(&&step.action[..]))
            && held.any(|(c, hook, _)| {
                let node = &before.nodes[c];
                let builds =
                    hook == Hook::Initialize && node.state == "Pending" && node.active == 0;
                builds || hook == Hook::SettingsChanged || before.is_removed(c)
            })
    }

    /// The calls that come after a point and that can wait for it: the component, the hook, and
    /// which call of the hook in this stretch it is. An open change calls nothing of its apply
    /// while something that it prepares waits.
    pub(super) fn held(&self, at: usize, before: &State) -> Vec<(usize, Hook, u64)> {
        let step = &self.steps[at];
        let calls = self.calls_before(at);
        let failures = self.failures();
        let is_not_it = |c: usize| step.is_from_outside() || step.picks.c != Some(c);
        // The graph gives new settings and builds first objects one after the other, in its own
        // order: one that waits would hold the one that is to fail.
        let one_by_one = |hook| [Hook::SettingsChanged, Hook::Initialize].contains(&hook);
        let goes_on = ["update", "build"].contains(&&step.action[..]);
        let next = (0..NAMES.len()).filter(|c| is_not_it(*c));
        let next = next.filter_map(|c| {
            let hook = next_call(before, c).filter(|hook| !(goes_on && one_by_one(*hook)))?;
            let number = calls.get(&(c, hook)).copied().unwrap_or(0) + 1;
            Some((c, hook, number))
        });
        // A script has one outcome for a call, so a call that is to fail cannot wait.
        let mut held: Vec<_> = next.filter(|call| !failures.contains(call)).collect();
        let prepares = |(c, hook, _): &(usize, Hook, u64)| {
            before.is_to_prepare(*c) && *hook == Hook::Initialize
        };
        if before.change.phase == "Preparing" && held.iter().any(prepares) {
            held.retain(|call| prepares(call) || !before.is_changing(call.0));
        }
        held
    }

    /// The settings of the objects at the end.
    pub(super) fn objects(&self) -> Objects {
        let nodes = NAMES.into_iter().zip(&self.after().nodes);
        let objects = nodes.filter(|(_, node)| node.has_object());
        objects
            .map(|(name, node)| {
                let mut settings = vec![node.active, node.staged];
                settings.retain(|setting| *setting != 0);
                settings.sort_unstable();
                (name.to_owned(), settings)
            })
            .collect()
    }

    /// Each step, with the state before it.
    pub(super) fn steps_from(&self) -> impl Iterator<Item = (&'a Step, &State)> {
        let before = std::iter::once(&self.before).chain(&self.states);
        self.steps.iter().zip(before)
    }

    /// The calls that fail: the component, the hook, and which call of the hook in this stretch
    /// it is.
    pub(super) fn failures(&self) -> Vec<(usize, Hook, u64)> {
        let mut counts = BTreeMap::new();
        let mut failed = Vec::new();
        for (step, before) in self.steps_from() {
            for (c, hook, ok) in calls_of(step, before) {
                let count = counts.entry((c, hook)).or_insert(0);
                *count += 1;
                if !ok {
                    failed.push((c, hook, *count));
                }
            }
        }
        failed
    }

    /// The calls that fail after a step.
    pub(super) fn failures_from(&self, at: usize) -> Vec<(usize, Hook)> {
        let steps = self.steps_from().skip(at + 1);
        let calls = steps.flat_map(|(step, before)| calls_of(step, before));
        let failed = calls.filter(|(.., ok)| !ok);
        failed.map(|(c, hook, _)| (c, hook)).collect()
    }

    /// The components that were told to leave the graph, also by a shutdown: those that had an
    /// active object, and the others. An object that a change had only prepared can be told to
    /// erase too, and the model does not say it.
    pub(super) fn removed(&self) -> [BTreeSet<&'static str>; 2] {
        let removed = self.steps_from().flat_map(|(step, before)| {
            let leaves = move |c: &usize| match step.action.as_str() {
                "remove" => step.picks.c == Some(*c),
                "shutdown" => before.is_removed(*c),
                _ => false,
            };
            let leave = (0..NAMES.len()).filter(leaves);
            leave.map(|c| (NAMES[c], before.nodes[c].active))
        });
        let (built, others): (Vec<_>, Vec<_>) = removed.partition(|(_, active)| *active != 0);
        [built, others].map(|removed| removed.into_iter().map(|(name, _)| name).collect())
    }

    /// The stretch is a request for one component that changes nothing of the graph: it is
    /// refused, or it asks for what is already so.
    pub(super) fn asks_for_nothing(&self) -> bool {
        let first = self.first();
        let is_request = first.action.starts_with("request");
        is_request && self.steps.len() == 1 && !first.set.contains_key("nodes")
    }
}

/// The calls of hooks that can fail in a step of the graph, and whether each succeeds.
pub(super) fn calls_of(step: &Step, before: &State) -> Vec<(usize, Hook, bool)> {
    let (Some(c), ok) = (step.picks.c, step.picks.ok.unwrap_or(true)) else {
        return Vec::new();
    };
    let node = &before.nodes[c];
    let stops = ["switch", "remove"].contains(&&step.action[..]) && node.state == "Running";
    let mut calls = match step.action.as_str() {
        // An object that is not initialized is disposed at once.
        "build" | "stage" if !ok => vec![(c, Hook::Initialize, false), (c, Hook::Dispose, true)],
        "build" | "stage" => vec![(c, Hook::Initialize, true)],
        "update" => vec![(c, Hook::SettingsChanged, ok)],
        "startComponent" => vec![(c, Hook::Start, ok)],
        "discard" => vec![(c, Hook::Dispose, true)],
        "remove" if node.has_object() => vec![(c, Hook::Dispose, ok)],
        _ => Vec::new(),
    };
    if stops {
        calls.insert(0, (c, Hook::Stop, true));
    }
    calls
}

/// The next call of a hook that the graph makes on the component from this state, if nothing
/// comes in between.
pub(super) fn next_call(state: &State, c: usize) -> Option<Hook> {
    let (node, setting) = (&state.nodes[c], state.config[c]);
    let runs = node.state == "Running";
    let starts = state.life == "IsRunning" && node.to_run && node.state == "Stopped";
    let has_part = c == 0 || state.part;
    if state.life == "ShutDown" || node.state == "NotInGraph" {
        return None;
    }
    if node.leaving {
        // The removals of an open change are last.
        let goes = !state.is_changing(c) && node.failure != "Removal";
        return match goes {
            true if runs => Some(Hook::Stop),
            true if node.has_object() => Some(Hook::Dispose),
            _ => None,
        };
    }
    let is_same = node.active == setting && node.update != "Recreate";
    if node.active == 0 && node.staged == 0 {
        // The apply builds a component of the change that could not be built before.
        let builds = node.state == "Pending" || state.is_changing(c);
        return (builds && has_part).then_some(Hook::Initialize);
    }
    if is_same {
        return starts.then_some(Hook::Start);
    }
    if node.update == "InPlace" && node.state != "Failed" {
        return Some(Hook::SettingsChanged);
    }
    if node.staged != setting {
        return (!node.stale && has_part).then_some(Hook::Initialize);
    }
    match runs {
        true => Some(Hook::Stop),
        false => {
            let will_run = state.life == "IsRunning" && node.to_run;
            (will_run && node.failure != "Update").then_some(Hook::Start)
        }
    }
}

/// The stretches of a run that can be compared, and why the run is left there, if it is.
///
/// `follows` names a row of [`DIFFERS`]: a stretch that meets it does not end the run.
pub(super) fn stretches(
    run: &[Step],
    follows: Option<Left>,
) -> anyhow::Result<(Vec<Stretch<'_>>, Option<Left>)> {
    let mut fields = Map::new();
    let mut states = Vec::new();
    for step in run {
        fields.extend(step.set.clone());
        states.push(State::deserialize(Value::Object(fields.clone()))?);
    }
    let (mut stretches, mut at, mut stopped_empty) = (Vec::new(), 0, false);
    while at < run.len() {
        let rest = run[at..].iter().position(|step| step.seen.is_some());
        let end = at + rest.context("the run does not end at rest")?;
        let mut ends = run[at..].iter().filter(|step| {
            step.outcome == "PutBack" || step.action == "endChange" || step.action == "shutdown"
        });
        let stretch = Stretch {
            at,
            steps: &run[at..=end],
            before: states[at.saturating_sub(1)].clone(),
            states: states[at..=end].to_vec(),
            seen: run[end].seen.as_ref().context("a state at rest")?,
            stopped_empty,
            passes_the_limit: ends.next().is_some_and(|step| step.action == "timeLimit"),
        };
        for (step, before) in stretch.steps_from() {
            stopped_empty = match step.action.as_str() {
                "stop" => {
                    let mut nodes = before.nodes.iter();
                    nodes.all(|node| node.state == "NotInGraph")
                }
                "start" | "newInstance" => false,
                _ => stopped_empty,
            };
        }
        let rows = LEFT_OUT.iter().chain(DIFFERS);
        let mut met = rows.filter(|(_, is_met, _)| is_met(&stretch));
        let followed = follows.is_some() && met.clone().any(|(left, ..)| Some(*left) == follows);
        if let (false, Some((left, ..))) = (followed, met.next()) {
            return Ok((stretches, Some(*left)));
        }
        stretches.push(stretch);
        at = end + 1;
    }
    Ok((stretches, None))
}
