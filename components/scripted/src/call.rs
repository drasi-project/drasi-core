// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::fmt;

use drasi_contracts::contract::prelude::*;

use crate::ScriptedSettings;

/// A call of the graph on a component, which a script can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Hook {
    /// The graph builds an object.
    Build,
    /// The hook `initialize`.
    Initialize,
    /// The hook `start`.
    Start,
    /// The hook `pause`.
    Pause,
    /// The hook `resume`.
    Resume,
    /// The hook `stop`.
    Stop,
    /// The hook `dispose`.
    Dispose,
    /// The running object gets new settings.
    SettingsChanged,
    /// The graph asks what a planned change loses. There may be no object.
    Loses,
    /// The graph calls `run`. It goes on until the script ends it.
    Run,
    /// The component gets a record.
    Step,
    /// A reader asks for the present state.
    PresentState,
    /// A reader asks a bootstrap provider for its data.
    Provide,
    /// A reader has read all changes of a present state or of a provider, and
    /// waits for the end of the stream.
    DataEnd,
}

impl Hook {
    /// Returns whether the call is a part of the life of the object, and not of
    /// its work.
    pub fn is_life(self) -> bool {
        self <= Self::SettingsChanged
    }
}

/// What the graph gave with a call.
#[derive(Debug, Clone, PartialEq)]
pub enum With {
    /// Nothing.
    Nothing,
    /// The settings and the identity provider of a build.
    Build {
        /// The settings.
        settings: Box<ScriptedSettings>,
        /// The identity provider, when the definition gives one.
        identity: Option<Identity>,
    },
    /// The new settings of a running object.
    Settings(Box<ScriptedSettings>),
    /// The change that is planned.
    Change {
        /// The settings now.
        old: Box<ScriptedSettings>,
        /// The settings after the change.
        new: Box<ScriptedSettings>,
        /// Whether the component gets other inputs.
        inputs_changed: bool,
        /// The ports whose transforms change.
        transforms_changed: Vec<String>,
    },
    /// How the component stops.
    Stop(StopMode),
    /// What happens to the data at a dispose.
    Dispose(Data),
    /// The record of a step.
    Record(Record),
    /// The OUT port whose present state is asked for.
    Port(String),
    /// What a provider is asked for.
    Request(StartRequest),
}

/// One call that the graph made.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The name of the component.
    pub component: String,
    /// What was called.
    pub hook: Hook,
    /// The object that it was called on. The objects of an instance have
    /// numbers from 1, in the order in which they were built. It is 0 for
    /// [`Hook::Loses`], which is asked of no object.
    pub object: u64,
    /// What the graph gave with it.
    pub with: With,
    /// Whether the call has ended with success.
    pub succeeded: bool,
}

impl Call {
    /// The record, when the call is a step.
    pub fn record(&self) -> Option<&Record> {
        match &self.with {
            With::Record(record) => Some(record),
            _ => None,
        }
    }
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{} {:?}", self.component, self.object, self.hook)?;
        if let Some(record) = self.record() {
            write!(f, " {} through {}", record.id(), record.port())?;
        }
        if self.succeeded {
            f.write_str(" ok")?;
        }
        Ok(())
    }
}
