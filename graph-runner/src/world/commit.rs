// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The index of a component, and the time in which a memory graph commits its session.
//!
//! In a logged graph nothing is put off: the flow has the step before its session is
//! committed, so no stop, command or failure can take the step back.

use std::sync::Arc;

use drasi_contracts::contract::{
    graph_side::ReadPorts, Error, IndexHandle, Need, Ports, Result, StopMode,
};
use drasi_graph_flow::{Command, ComponentId as Place, FlowError, Lifecycle};

use super::{Node, Rest, World};
use crate::{
    index::Indexes,
    session::{Erasure, Sessions},
    Failure, IndexStore, LaterIndex, PutOffCall, RunnerError, StoreCall,
};

/// The index store of a component.
pub(super) struct Index {
    handle: IndexHandle,
    sessions: Sessions,
    /// The component of a memory graph has begun again, and what the index holds must go
    /// before its next step. No two such moments have the same number.
    to_clear: Option<u64>,
}

impl Index {
    pub(super) fn new(indexes: Arc<Indexes>, has_archive: bool) -> Self {
        Self {
            handle: indexes.handle(has_archive),
            sessions: Sessions::new(indexes),
            to_clear: None,
        }
    }

    /// The same indexes for another object, with nothing to do first.
    pub(super) fn another(&self) -> Self {
        Self::new(self.indexes().clone(), self.handle.archive.is_some())
    }

    pub(super) fn handle(&self) -> IndexHandle {
        self.handle.clone()
    }

    pub(super) fn indexes(&self) -> &Arc<Indexes> {
        self.sessions.indexes()
    }

    /// Both write in the same session.
    pub(super) fn is(&self, store: &IndexStore) -> bool {
        self.sessions.indexes().are_of(store)
    }

    /// What the component waits for at the store.
    pub(super) fn waits_for(&self) -> Option<StoreCall> {
        match self.sessions.commits() {
            true => Some(StoreCall::Commit),
            false => self.sessions.begins().then_some(StoreCall::Begin),
        }
    }

    pub(super) fn erasure(&self) -> Erasure {
        self.sessions.erasure()
    }
}

/// What happened to a component during a commit, by the controller, by the user or in
/// its work.
#[derive(Debug, Clone)]
pub(super) enum PutOff {
    Leaves(Lifecycle),
    Command(Command),
    Fails(Failure),
}

impl PutOff {
    /// It ends the work at once, so the component gives back the record of its step.
    fn ends_the_work(&self) -> bool {
        match self {
            Self::Leaves(lifecycle) => *lifecycle != Lifecycle::Stopping { abort: false },
            Self::Command(command) => *command == Command::Stop,
            Self::Fails(_) => true,
        }
    }

    pub(super) fn call(&self) -> PutOffCall {
        match self {
            Self::Leaves(Lifecycle::Stopping { abort: true }) => PutOffCall::Stops(StopMode::Abort),
            Self::Leaves(Lifecycle::Stopping { abort: false }) => {
                PutOffCall::Stops(StopMode::Drain)
            }
            Self::Leaves(_) => PutOffCall::Pauses,
            Self::Command(command) => PutOffCall::Command(*command),
            Self::Fails(_) => PutOffCall::Failure,
        }
    }
}

/// K4: whether the ports need this, or use it when it is given.
pub(crate) fn asks_for(ports: &Ports, need: Need) -> bool {
    ports.needed().contains(&need) || ports.accepted().contains(&need)
}

/// What the `Build` of an object gets, when its component has these ports.
pub(crate) fn handle_of(handle: Option<IndexHandle>, ports: &Ports) -> Result<IndexHandle> {
    match handle {
        Some(handle) => Ok(handle),
        None if asks_for(ports, Need::IndexStore) || asks_for(ports, Need::Archive) => {
            Err(Error::permanent("the component has no index store"))
        }
        None => Err(Error::permanent(
            "the component has no index store: ask for one with \
             `ports.needs(Need::IndexStore)`",
        )),
    }
}

impl Node {
    pub(super) fn puts_off_a_stop(&self) -> bool {
        let stops = |asked: &PutOff| matches!(asked, PutOff::Leaves(Lifecycle::Stopping { .. }));
        self.put_off.iter().any(stops)
    }

    pub(super) fn puts_off_a_failure(&self) -> bool {
        let fails = |asked: &PutOff| matches!(asked, PutOff::Fails(_));
        self.put_off.iter().any(fails)
    }
}

impl World {
    // ---- The commit

    /// The session of a step of this component in a memory graph is committed from now on, until
    /// [`Self::commit_ended`]. Meanwhile nothing that the controller or the user
    /// asks takes the record of the step back, so the step counts when the commit
    /// succeeds. A failure of the work beside the step waits too, for no longer than
    /// the commit.
    ///
    /// A sender does not wait for that (S3). A reader that loses its place in this
    /// time, or whose sender begins again, throws away its state and its index
    /// before its next record (B6, B7), and so also what was committed.
    pub(crate) fn commit_begins(&mut self, at: Place) -> Result<(), FlowError> {
        self.node_mut(at)?.commits = true;
        Ok(())
    }

    /// Does what was asked in the meantime, in its order, also after one that cannot be
    /// done. Returns the first error.
    pub(crate) fn commit_ended(&mut self, at: Place) -> Result<(), RunnerError> {
        let node = self.node_mut(at)?;
        node.commits = false;
        let put_off = std::mem::take(&mut node.put_off);
        let node = self.node(at)?;
        if put_off.is_empty() {
            // Nothing has changed but this, and that matters only to its own end.
            if node.leaving {
                node.turn.send_replace(());
            }
            return Ok(());
        }
        let mut done = Ok(());
        for asked in put_off {
            done = done.and(self.follows(Rest::PutOff(at, asked)));
        }
        // The object can go back now.
        done.and(self.settle())
    }

    pub(super) fn does_put_off(&mut self, at: Place, asked: PutOff) -> Result<(), RunnerError> {
        match asked {
            PutOff::Leaves(lifecycle) => self.leaves_running(at, lifecycle),
            PutOff::Command(command) => match self.takes_a_command(at, command) {
                // The drain that a stop was to end is over already.
                Err(RunnerError::SwitchIsThere { on: false, .. }) => Ok(()),
                done => done,
            },
            PutOff::Fails(failure) => self.fails(at, failure),
        }
    }

    /// Returns whether this is done after the commit.
    pub(super) fn puts_off(&mut self, at: Place, asked: PutOff) -> Result<bool, RunnerError> {
        let node = self.node(at)?;
        if !node.commits || (node.put_off.is_empty() && !asked.ends_the_work()) {
            return Ok(false);
        }
        if let PutOff::Command(command) = &asked {
            let commands = node.put_off.iter().rev();
            let last = commands.clone().find_map(|asked| match asked {
                PutOff::Command(command) => Some(*command),
                PutOff::Leaves(_) | PutOff::Fails(_) => None,
            });
            // The same refusal as without a commit.
            let on = *command == Command::Start;
            let (is_on, drains) = match last {
                Some(last) => (last == Command::Start, last == Command::Drain),
                None => (self.flow.joint(at)?.on, self.flow.drains(at)?),
            };
            if is_on == on && !(*command == Command::Stop && drains) {
                return Err(self.switch_is_there(at, on)?);
            }
        }
        self.node_mut(at)?.put_off.push(asked);
        Ok(true)
    }

    // ---- The index

    pub(crate) fn index_of(&self, at: Place) -> Result<IndexHandle> {
        let node = self.node(at).map_err(Error::permanent)?;
        handle_of(node.index.as_ref().map(Index::handle), &node.ports)
    }

    /// UF3: the component has the object that was built with `later`.
    pub(crate) fn gives_index(&self, at: Place, later: &LaterIndex) -> Result<(), FlowError> {
        if let Some(index) = &self.node(at)?.index {
            later.is_of(index.indexes());
        }
        Ok(())
    }

    pub(crate) fn sessions_of(&self, at: Place) -> Result<Option<Sessions>, FlowError> {
        let index = self.node(at)?.index.as_ref();
        Ok(index.map(|index| index.sessions.clone()))
    }

    /// The component begins again. In a logged graph the write of that moment erases it.
    pub(super) fn index_is_to_clear(&mut self, at: Place) -> Result<(), FlowError> {
        if self.line.is_some() {
            return Ok(());
        }
        let number = self.number();
        if let Some(index) = &mut self.node_mut(at)?.index {
            index.to_clear = Some(number);
        }
        Ok(())
    }

    pub(super) fn index_to_clear(
        &self,
        at: Place,
    ) -> Result<Option<(u64, IndexHandle)>, FlowError> {
        let index = self.node(at)?.index.as_ref();
        Ok(index.and_then(|index| Some((index.to_clear?, index.handle.clone()))))
    }

    /// The index is empty. What waited for that goes on.
    pub(crate) fn index_cleared(&mut self, at: Place, number: u64) -> Result<(), RunnerError> {
        if let Some(index) = &mut self.node_mut(at)?.index {
            if index.to_clear == Some(number) {
                index.to_clear = None;
            }
        }
        self.settle()
    }
}
