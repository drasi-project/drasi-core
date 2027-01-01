// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt, time::Duration};

use drasi_contracts::contract::{ComponentId, Error, RecordId, StopMode};

use crate::{Returned, RunnerError};

/// What the runner tells the controller. The events of one component come in
/// the order in which they happened.
#[derive(Debug)]
pub enum Event {
    /// The component has failed (S5, G9). The runner has stopped it in the flow at the
    /// moment of the failure, as [`Runner::stops`](crate::Runner::stops) with
    /// `StopMode::Abort` does, so nothing of it moves any more and its readers take
    /// nothing that was sent later (S1). [`Event::WorkEnded`] follows without a call.
    /// There is one failure at most until the next
    /// [`Runner::runs`](crate::Runner::runs).
    ///
    /// It also comes after [`Runner::stops`](crate::Runner::stops) and
    /// [`Runner::pauses`](crate::Runner::pauses), before the end of the work: a drain that
    /// lost its place is [`Failure::LostItsPlace`]. So [`Event::WorkEnded`] after a drain
    /// with no failure means that each record was done.
    ///
    /// During a commit of the index session, that moment is the end of the commit.
    Failed {
        /// The component.
        component: ComponentId,
        /// Why.
        failure: Failure,
        /// B2, B3: whether it did not have all of its starting data. Then the next start loads
        /// all of it again.
        loads: bool,
    },
    /// G4: the work of the component has ended after
    /// [`Runner::stops`](crate::Runner::stops),
    /// [`Runner::pauses`](crate::Runner::pauses) or [`Event::Failed`], and its object is
    /// back.
    /// The hook may be called now.
    WorkEnded {
        /// The component.
        component: ComponentId,
        /// Its object, whole or damaged.
        object: Returned,
        /// What ended the work, and so which hook comes next.
        ended_by: EndedBy,
    },
    /// `run` returned, and the component stays Running. This is information only: it
    /// changes nothing in the flow or in a state, and no call of the runner depends on
    /// it. A graph whose sources have all returned goes on.
    RunReturned {
        /// The component.
        component: ComponentId,
        /// How.
        how: RunEnd,
    },
    /// B1, B2, G10: a component that has inputs has all of its starting data, or needs none,
    /// and has its place on them: each of its senders has an object. From now on
    /// it processes what its senders send. It comes once for each time that the component
    /// begins, also when it begins again (B6). A start that goes on with the data
    /// of before (C6) has none, and a load that is given up has none. This is information
    /// only: no call depends on it.
    Ready {
        /// The component.
        component: ComponentId,
    },
    /// S4, S7: the component is slow: it processes, and it has not processed the oldest
    /// record of a full buffer, so the next record of that sender can make it lose its
    /// place. It comes once, and again only after the component had processed everything
    /// of that sender. This is information only: no call depends on it.
    IsSlow {
        /// The component.
        component: ComponentId,
        /// The input that it is slow for.
        input: LostInput,
    },
    /// S3: the component lost its place at these inputs while it did not work. The graph
    /// calls nothing for it now: the next start is answered with [`Event::Failed`] (G9).
    /// A component that works has [`Event::Failed`] at once, and not this. This is
    /// information only: no call depends on it.
    LostItsPlace {
        /// The component.
        component: ComponentId,
        /// Every input that it was too slow for until now.
        inputs: Vec<LostInput>,
    },
    /// The answer to one [`Runner::settings_changed`](crate::Runner::settings_changed).
    /// The answers come in the order of the calls.
    SettingsChanged {
        /// The component.
        component: ComponentId,
        /// What became of the settings.
        answer: SettingsAnswer,
        /// How long `settings_changed` took, without the wait for the step before it, also when
        /// the end of the work cut it. None: it was not called.
        took: Option<Duration>,
    },
}

/// What ended the work of a component. The end of its `run` does not: that is
/// [`Event::RunReturned`], and the component works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedBy {
    /// [`Runner::stops`](crate::Runner::stops): `stop` comes next, with this mode. It is
    /// `Abort` when a drain was cut by a second call.
    Stop(StopMode),
    /// [`Runner::pauses`](crate::Runner::pauses): `pause` comes next.
    Pause,
    /// [`Event::Failed`], also when a stop or a pause was asked for: `stop` comes next,
    /// with `StopMode::Abort`.
    Failure,
    /// L1: the store of a logged graph did not take a write, so the whole runner has ended
    /// ([`RunnerError::StoreFailed`]). The component has not
    /// failed.
    StoreFailed,
}

/// What became of new settings for an object that works.
#[derive(Debug, Clone)]
pub enum SettingsAnswer {
    /// The object has them.
    Taken,
    /// `settings_changed` returned this error. The component works on.
    Refused(Error),
    /// The work ended before `settings_changed` had returned, or before it was
    /// called. This comes before [`Event::WorkEnded`], and the object can have a
    /// part of the settings when the work was ended at once.
    WorkEnded,
    /// `settings_changed` panicked. The component fails for that:
    /// [`Failure::SettingsPanicked`] comes next.
    Panicked,
}

/// How a `run` that does not fail its component returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// Without an error. `run` is not called again before the next start.
    Finished,
    /// With the refusal of a push, because the switch is off (F3). `run` is
    /// called again when the switch is on.
    SwitchedOff,
}

/// Why a component has failed.
#[derive(Debug, Clone)]
pub enum Failure {
    /// Its `run` returned this error, which says if trying again can help.
    Run(Error),
    /// A step returned this error. Nothing of the step is kept, and the same
    /// record comes again when the component runs again (C6, S5).
    Step {
        /// The record of the step.
        record: RecordId,
        /// The error, which says if trying again can help.
        error: Error,
    },
    /// B2, B3: its starting data did not come whole. Nothing of it is kept, and
    /// the load begins again when the component runs again.
    StartingData {
        /// The IN port that the data was for.
        port: String,
        /// The name of the sender or of the bootstrap provider.
        from: String,
        /// The error, which says if trying again can help.
        error: Error,
    },
    /// The index store could not be emptied when the component began again. That
    /// is tried again when the component runs again.
    Index(Error),
    /// The state store panicked. Nothing of the step or of the push counts. When it
    /// panicked in a write or a clear, what it has is not known, and only an object that
    /// begins again can run ([`RunnerError::Torn`]).
    State(Error),
    /// Its work panicked, so its object is damaged: it is never started again.
    Panicked(String),
    /// The same for a panic of `settings_changed` while the component worked.
    SettingsPanicked(String),
    /// S3, G9: it was too slow for these inputs. The graph does not try again
    /// by itself: a start request ends the error.
    LostItsPlace(Vec<LostInput>),
    /// The runner could not go on with its work.
    Runner(RunnerError),
}

impl Failure {
    /// Returns whether the graph may start the component again by itself.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Run(error)
            | Self::Step { error, .. }
            | Self::StartingData { error, .. }
            | Self::Index(error)
            | Self::State(error) => error.is_retryable(),
            Self::Panicked(_)
            | Self::SettingsPanicked(_)
            | Self::LostItsPlace(_)
            | Self::Runner(_) => false,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Run(error) => write!(f, "`run`: {error}"),
            Self::Step { record, error } => write!(f, "the step for {record}: {error}"),
            Self::StartingData { port, from, error } => {
                write!(f, "the starting data for `{port}` from `{from}`: {error}")
            }
            Self::Index(error) => write!(f, "the index store: {error}"),
            Self::State(error) => write!(f, "the state: {error}"),
            Self::Panicked(message) => write!(f, "a panic: {message}"),
            Self::SettingsPanicked(message) => {
                write!(f, "a panic of `settings_changed`: {message}")
            }
            Self::LostItsPlace(inputs) => {
                write!(f, "too slow to keep up with its inputs:{}", names(inputs))
            }
            Self::Runner(error) => error.fmt(f),
        }
    }
}

/// An input that a component was too slow for (S3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostInput {
    /// The IN port of the component.
    pub port: String,
    /// The name of the sender.
    pub sender: String,
}

pub(crate) fn names(inputs: &[LostInput]) -> String {
    let names = inputs.iter();
    let names = names.map(|LostInput { port, sender }| format!(" `{port}` from `{sender}`"));
    names.collect()
}
