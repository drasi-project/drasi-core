// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The state of a component as the accepted design model states it
//! (`lib/spec/component_state.qnt`): the twelve states, the transitions
//! between them, and the states in which the graph may call each hook.
//!
//! The tables in this module are the model's tables. The tests of this
//! module read the model's text and fail when a table here differs from it,
//! so a rule cannot change on one side only.
//!
//! The controller follows the model, and publishes the state in two fields,
//! [`RealizationState`] and [`ComponentLifecycle`].
//! [`ObservedComponent::state`] gives the one state that the two fields
//! publish, name for name, so that a published change can be checked against
//! [`LifecycleState::transition_allowed`]: `lib/spec/conformance.py` does that
//! for every change that the tests make. The model's header lists where the
//! controller differs in other ways, under "Where DrasiLib differs today".

#[cfg(any(test, feature = "test-support"))]
use super::ObservedGraph;
use super::{ComponentLifecycle, ObservedComponent, RealizationState};

/// The state of a component in the graph. A component that is not in the
/// graph has no state: where a function takes `Option<LifecycleState>`,
/// `None` stands for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub enum LifecycleState {
    /// The node is in the graph and has no object: the graph has not built
    /// it yet, or a part that it is built with is missing.
    Pending,
    /// The graph is building the object. The clean-up of a failed attempt
    /// also runs in this state.
    Creating,
    /// The object is built, and it cannot start until something outside it
    /// changes: a producer is not in the graph or is leaving it, or a
    /// connection does not fit.
    Blocked,
    /// The last attempt to build the object failed.
    CreationFailed,
    /// The object is built, it can start, and it is not started.
    Stopped,
    /// The `start` hook is running.
    Starting,
    /// The component is started and ready.
    Running,
    /// The `pause` hook is running.
    Quiescing,
    /// The component is paused for a change of the graph.
    Quiesced,
    /// The `stop` hook is running, or it failed and waits for another try.
    Stopping,
    /// The component stopped because of a failure.
    Failed,
    /// The `dispose` hook is running, or it failed and waits for another
    /// try. A node is deleted only from this state.
    Disposing,
}

/// A hook that the graph calls on a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LifecycleHook {
    /// `initialize`, as part of building the object.
    Initialize,
    /// `start`.
    Start,
    /// `pause`.
    Pause,
    /// `resume`.
    Resume,
    /// `stop`.
    Stop,
    /// `dispose`.
    Dispose,
}

use LifecycleHook as Hook;
use LifecycleState::{
    Blocked, Creating, CreationFailed, Disposing, Failed, Pending, Quiesced, Quiescing, Running,
    Starting, Stopped, Stopping,
};

/// Every transition a component can make (`TRANSITIONS` in the model).
/// `None` is a component that is not in the graph.
const TRANSITIONS: [(Option<LifecycleState>, Option<LifecycleState>); 38] = [
    (None, Some(Pending)),                   // added
    (Some(Pending), Some(Creating)),         // create
    (Some(Pending), Some(Disposing)),        // removed before it was built
    (Some(Creating), Some(Stopped)),         // built, can start
    (Some(Creating), Some(Blocked)),         // built, dependency missing
    (Some(Creating), Some(CreationFailed)),  // creation fails
    (Some(CreationFailed), Some(Creating)),  // create again
    (Some(CreationFailed), Some(Disposing)), // removed
    (Some(Blocked), Some(Stopped)),          // dependency met
    (Some(Blocked), Some(Disposing)),        // dispose
    (Some(Blocked), Some(Failed)),           // new setting refused, or damaged object put back
    (Some(Stopped), Some(Blocked)),          // dependency lost
    (Some(Stopped), Some(Starting)),         // start
    (Some(Stopped), Some(Disposing)),        // dispose
    (Some(Stopped), Some(Failed)),           // new setting refused, or damaged object put back
    (Some(Starting), Some(Running)),         // ready
    (Some(Starting), Some(Quiescing)),       // pause
    (Some(Starting), Some(Quiesced)),        // held
    (Some(Starting), Some(Stopping)),        // stop, failure or dependency lost
    (Some(Running), Some(Quiescing)),        // pause
    (Some(Running), Some(Quiesced)),         // held
    (Some(Running), Some(Stopping)),         // stop, failure or dependency lost
    (Some(Quiescing), Some(Quiesced)),       // at a boundary
    (Some(Quiescing), Some(Running)),        // withdrawn
    (Some(Quiescing), Some(Starting)),       // withdrawn before it was ready
    (Some(Quiescing), Some(Stopping)),       // stop, failure or dependency lost
    (Some(Quiesced), Some(Running)),         // resume
    (Some(Quiesced), Some(Starting)),        // resume before it was ready
    (Some(Quiesced), Some(Stopping)),        // stop, failure or dependency lost
    (Some(Stopping), Some(Stopped)),         // stopped
    (Some(Stopping), Some(Blocked)),         // stopped, dependency missing
    (Some(Stopping), Some(Failed)),          // stopped after a failure
    (Some(Failed), Some(Starting)),          // start again
    (Some(Failed), Some(Stopped)),           // stop request
    (Some(Failed), Some(Blocked)),           // stop request, dependency missing
    (Some(Failed), Some(Disposing)),         // dispose
    (Some(Disposing), None),                 // removed
    (Some(Disposing), Some(Pending)),        // replaced or shut down
];

/// Every state in which the graph may call a hook (`VALID_CALLS` in the
/// model).
const VALID_CALLS: [(LifecycleHook, LifecycleState); 17] = [
    (Hook::Initialize, Pending),
    (Hook::Initialize, CreationFailed),
    (Hook::Start, Stopped),
    (Hook::Start, Failed),
    (Hook::Pause, Starting),
    (Hook::Pause, Running),
    (Hook::Resume, Quiesced),
    (Hook::Stop, Starting),
    (Hook::Stop, Running),
    (Hook::Stop, Quiescing),
    (Hook::Stop, Quiesced),
    (Hook::Stop, Stopping), // another attempt
    (Hook::Dispose, Blocked),
    (Hook::Dispose, Stopped),
    (Hook::Dispose, Failed),
    (Hook::Dispose, Creating),  // the clean-up of a failed initialization
    (Hook::Dispose, Disposing), // another attempt
];

impl LifecycleState {
    /// The twelve states.
    pub const ALL: [LifecycleState; 12] = [
        Pending,
        Creating,
        Blocked,
        CreationFailed,
        Stopped,
        Starting,
        Running,
        Quiescing,
        Quiesced,
        Stopping,
        Failed,
        Disposing,
    ];

    /// The name of the state, as the model and the documents write it.
    pub const fn name(self) -> &'static str {
        match self {
            Pending => "Pending",
            Creating => "Creating",
            Blocked => "Blocked",
            CreationFailed => "CreationFailed",
            Stopped => "Stopped",
            Starting => "Starting",
            Running => "Running",
            Quiescing => "Quiescing",
            Quiesced => "Quiesced",
            Stopping => "Stopping",
            Failed => "Failed",
            Disposing => "Disposing",
        }
    }

    /// The component is started and its connections are switched on
    /// (`ACTIVE` in the model).
    pub const fn is_active(self) -> bool {
        matches!(self, Starting | Running | Quiescing | Quiesced)
    }

    /// The model has the transition from `from` to `to`. `None` is a
    /// component that is not in the graph. A component that stays in its
    /// state makes no transition, so equal values give `false`.
    pub(crate) fn transition_allowed(
        from: Option<LifecycleState>,
        to: Option<LifecycleState>,
    ) -> bool {
        TRANSITIONS.contains(&(from, to))
    }

    /// The model has the transition from this state to `to`.
    pub fn can_move_to(self, to: LifecycleState) -> bool {
        Self::transition_allowed(Some(self), Some(to))
    }

    /// The graph may call `hook` on a component in this state.
    pub fn allows(self, hook: LifecycleHook) -> bool {
        VALID_CALLS.contains(&(hook, self))
    }

    /// The state that today's two fields publish, name for name: the
    /// realization while no object is built, and the lifecycle once it is.
    ///
    pub const fn published(
        realization: RealizationState,
        lifecycle: ComponentLifecycle,
    ) -> LifecycleState {
        match realization {
            RealizationState::Pending => Pending,
            RealizationState::Creating => Creating,
            RealizationState::Blocked => Blocked,
            RealizationState::CreationFailed => CreationFailed,
            RealizationState::Disposing => Disposing,
            RealizationState::Created => match lifecycle {
                ComponentLifecycle::Stopped => Stopped,
                ComponentLifecycle::Starting => Starting,
                ComponentLifecycle::Running => Running,
                ComponentLifecycle::Quiescing => Quiescing,
                ComponentLifecycle::Quiesced => Quiesced,
                ComponentLifecycle::Stopping => Stopping,
                ComponentLifecycle::Failed => Failed,
            },
        }
    }
}

impl std::fmt::Display for LifecycleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl ObservedComponent {
    /// The one state that this observation publishes:
    /// [`LifecycleState::published`] of its two fields, except that a built
    /// component at rest that waits for a part (`waiting_for`) is `Blocked`.
    /// `Stopped` means that the component can start.
    pub const fn state(&self) -> LifecycleState {
        match LifecycleState::published(self.realization, self.lifecycle) {
            LifecycleState::Stopped if self.failure.is_none() && !self.waiting_for.is_empty() => {
                LifecycleState::Blocked
            }
            state => state,
        }
    }
}

/// The environment variable that names the file [`record_published`] appends
/// to.
#[cfg(any(test, feature = "test-support"))]
const TRANSITION_LOG_VARIABLE: &str = "DRASI_LIFECYCLE_TRANSITIONS";

/// Appends each change of a component's published state, from one
/// publication of the graph to the next, to the file that
/// [`TRANSITION_LOG_VARIABLE`] names: one line `from to verdict thread`,
/// separated by tabs, where `-` is a component that is not in the graph and
/// the verdict is `model` for a transition of the model's table and `other`
/// for any other. A test thread carries its test's name, so a line names the
/// test that made the change.
///
/// The record is what a reader of the graph can see. Several steps of the
/// controller between two publications show as one change.
///
/// This exists only in test builds and with the `test-support` feature, and
/// it records nothing while the variable is not set.
#[cfg(any(test, feature = "test-support"))]
pub(in crate::graph) fn record_published(previous: &ObservedGraph, current: &ObservedGraph) {
    use drasi_contracts::sync::MutexExt as _;
    use std::{
        fs::File,
        io::Write as _,
        sync::{Mutex, OnceLock},
    };

    static LOG: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    let Some(log) = LOG.get_or_init(|| {
        let path = std::env::var_os(TRANSITION_LOG_VARIABLE)?;
        let file = File::options().create(true).append(true).open(path).ok()?;
        Some(Mutex::new(file))
    }) else {
        return;
    };
    if previous.components.ptr_eq(&current.components) {
        return;
    }
    let mut lines = String::new();
    for change in previous.components.diff(&current.components) {
        let (from, to) = match change {
            im::ordmap::DiffItem::Add(_, added) => (None, Some(added.state())),
            im::ordmap::DiffItem::Update { old, new } => (Some(old.1.state()), Some(new.1.state())),
            im::ordmap::DiffItem::Remove(_, removed) => (Some(removed.state()), None),
        };
        if from == to {
            continue;
        }
        let name = |state: Option<LifecycleState>| state.map_or("-", LifecycleState::name);
        let verdict = if LifecycleState::transition_allowed(from, to) {
            "model"
        } else {
            "other"
        };
        let thread = std::thread::current();
        lines.push_str(&format!(
            "{}\t{}\t{verdict}\t{}\n",
            name(from),
            name(to),
            thread.name().unwrap_or("-")
        ));
    }
    if !lines.is_empty() {
        // One write per publication: an append of this size is not split
        // between the processes of a parallel test run.
        let _ = log.lock_recover().write_all(lines.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// The accepted model. The tables of this module are compared with it.
    const MODEL: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/spec/component_state.qnt"
    ));

    fn state(name: &str) -> Option<LifecycleState> {
        if name == "NotInGraph" {
            return None;
        }
        let found = LifecycleState::ALL
            .iter()
            .copied()
            .find(|state| state.name() == name);
        assert!(
            found.is_some(),
            "the model names a state that the code does not have: {name}"
        );
        found
    }

    fn hook(name: &str) -> LifecycleHook {
        match name {
            "Initialize" => Hook::Initialize,
            "StartHook" => Hook::Start,
            "Pause" => Hook::Pause,
            "Resume" => Hook::Resume,
            "StopHook" => Hook::Stop,
            "DisposeHook" => Hook::Dispose,
            other => panic!("the model names a hook that the code does not have: {other}"),
        }
    }

    /// The pairs of the model's table `pure val <name>: ... = Set( ... )`.
    fn table(name: &str) -> Vec<(String, String)> {
        let start = MODEL
            .find(&format!("pure val {name}:"))
            .unwrap_or_else(|| panic!("the model has no table {name}"));
        let body = &MODEL[start..];
        let end = body
            .find("\n  )\n")
            .unwrap_or_else(|| panic!("the table {name} has no end"));
        let mut pairs = Vec::new();
        for line in body[..end].lines().skip(1) {
            let mut rest = line.split("//").next().unwrap_or("");
            while let Some(open) = rest.find('(') {
                let close = open
                    + rest[open..]
                        .find(')')
                        .expect("a pair is closed on its line");
                let (first, second) = rest[open + 1..close]
                    .split_once(',')
                    .expect("a pair has two parts");
                pairs.push((first.trim().to_owned(), second.trim().to_owned()));
                rest = &rest[close + 1..];
            }
        }
        pairs
    }

    #[test]
    fn the_states_are_the_models() {
        let model: BTreeSet<&str> = MODEL
            .lines()
            .filter_map(|line| line.trim().strip_prefix("pure val "))
            .filter_map(|rest| rest.split_once(": ComponentState = "))
            .map(|(name, _)| name)
            .filter(|name| *name != "NotInGraph")
            .collect();
        let code: BTreeSet<&str> = LifecycleState::ALL
            .iter()
            .map(|state| state.name())
            .collect();
        assert_eq!(code.len(), 12);
        assert_eq!(model, code);
    }

    #[test]
    fn the_transitions_are_the_models() {
        let model: BTreeSet<_> = table("TRANSITIONS")
            .iter()
            .map(|(from, to)| (state(from), state(to)))
            .collect();
        let code: BTreeSet<_> = TRANSITIONS.iter().copied().collect();
        assert_eq!(
            code.len(),
            TRANSITIONS.len(),
            "a transition is listed twice"
        );
        assert_eq!(model, code);
    }

    #[test]
    fn the_states_of_each_hook_are_the_models() {
        let model: BTreeSet<_> = table("VALID_CALLS")
            .iter()
            .map(|(name, from)| {
                (
                    hook(name),
                    state(from).expect("a hook is called in a state"),
                )
            })
            .collect();
        let code: BTreeSet<_> = VALID_CALLS.iter().copied().collect();
        assert_eq!(code.len(), VALID_CALLS.len(), "a call is listed twice");
        assert_eq!(model, code);
    }

    #[test]
    fn the_active_states_are_the_models() {
        let line = MODEL
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("pure val ACTIVE: Set[ComponentState] = Set(")
            })
            .expect("the model names its active states");
        let model: BTreeSet<_> = line
            .trim_end_matches(')')
            .split(',')
            .map(|name| state(name.trim()).expect("an active state is a state"))
            .collect();
        let code: BTreeSet<_> = LifecycleState::ALL
            .iter()
            .copied()
            .filter(|state| state.is_active())
            .collect();
        assert_eq!(model, code);
    }

    #[test]
    fn no_transition_keeps_the_state_and_each_state_is_on_one() {
        for state in LifecycleState::ALL {
            assert!(
                !state.can_move_to(state),
                "{state} has a transition to itself"
            );
            assert!(
                TRANSITIONS.iter().any(|(_, to)| *to == Some(state)),
                "no transition enters {state}"
            );
            assert!(
                TRANSITIONS.iter().any(|(from, _)| *from == Some(state)),
                "no transition leaves {state}"
            );
        }
    }

    #[test]
    fn every_published_pair_has_one_state() {
        let realizations = [
            RealizationState::Pending,
            RealizationState::Creating,
            RealizationState::Created,
            RealizationState::Blocked,
            RealizationState::CreationFailed,
            RealizationState::Disposing,
        ];
        let lifecycles = [
            ComponentLifecycle::Stopped,
            ComponentLifecycle::Starting,
            ComponentLifecycle::Running,
            ComponentLifecycle::Quiescing,
            ComponentLifecycle::Quiesced,
            ComponentLifecycle::Stopping,
            ComponentLifecycle::Failed,
        ];
        let mut published = BTreeSet::new();
        for realization in realizations {
            for lifecycle in lifecycles {
                let state = LifecycleState::published(realization, lifecycle);
                let expected = if realization == RealizationState::Created {
                    format!("{lifecycle:?}")
                } else {
                    format!("{realization:?}")
                };
                assert_eq!(state.name(), expected);
                published.insert(state);
            }
        }
        let expected: BTreeSet<_> = LifecycleState::ALL.iter().copied().collect();
        assert_eq!(published, expected);
    }
}
