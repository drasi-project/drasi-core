// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::contract::{graph_side, GraphTime, Position};
use serde::{Deserialize, Serialize};

/// C9: makes every epoch that leaves the runner.
///
/// The flow counts the epochs of an output, and the runner counts the loads. Both count from
/// 1, and a load and an output can have one component and one port name: an input can have
/// the name of a port for notices. So the epochs of the outputs are the even numbers and
/// those of the loads are the odd ones, and no record of the one has the id of a record of
/// the other.
///
/// A memory graph keeps nothing of the process before. So its counts begin at the Graph
/// Time, in milliseconds, at which the runner was made: the first object of a component has
/// twice that time as its epoch, and each new one has two more. No id of this process is one
/// of the process before.
///
/// The flow counts the epochs of a place, and a component that is removed and added again can
/// get another place. So every component that is added counts after the highest count that a
/// component had when it left ([`Epochs::left`]), and a component that comes back never gives
/// an epoch that it had before.
///
/// A logged graph goes on with the ids that its store has (A16), so it takes the beginning
/// from there: [`Epochs::from_stored`].
///
/// Only the two functions here make a [`Position`] of a count, so no place can forget the
/// beginning. There is no way back: nobody gives the runner a position. A component can
/// keep one, and compares it with the ids that it gets.
///
/// The prices:
///
/// - The epoch in an id is a long number.
/// - When the clock of the system is set back across a restart, or a host gives a clock that
///   begins again at the same time, an epoch can come again in a memory graph, and an id
///   with it. The same holds for a process that counted further than the milliseconds that it
///   lived.
pub(crate) struct Epochs {
    before_the_first: u64,
    /// The loads of the processes before this one, in a logged graph.
    loads_before: u64,
    /// The highest count of the epochs of a component that has left.
    given: u64,
}

/// What the store of a logged graph has of its [`Epochs`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredEpochs {
    /// Where the counts of the graph begin. It never changes.
    before_the_first: u64,
    /// How many numbers of loads were given.
    loads: u64,
    /// The highest count of the epochs of a component that has left.
    given: u64,
}

impl Epochs {
    pub(crate) fn new(made_at: GraphTime) -> Self {
        Self {
            before_the_first: made_at.as_millis().saturating_sub(1),
            loads_before: 0,
            given: 0,
        }
    }

    /// A component has left or was exchanged, and this was the count of its epochs. After an
    /// exchange the log has only this count of it, which a process without the component never reads.
    pub(crate) fn left(&mut self, count: u64) {
        self.given = self.given.max(count);
    }

    /// The count after which a component that is added now begins. It keeps that one for as
    /// long as it is in the definition.
    pub(crate) fn given(&self) -> u64 {
        self.given
    }

    /// A16: the epochs of a logged graph go on in a new process. The flow has its counts from
    /// the store, so the same record has the same id. The numbers of the loads can begin at 1
    /// again: they follow those of the processes before.
    pub(crate) fn from_stored(stored: StoredEpochs) -> Self {
        Self {
            before_the_first: stored.before_the_first,
            loads_before: stored.loads,
            given: stored.given,
        }
    }

    /// What the store must have, when this is the highest number that a load has had in this
    /// process. It goes with the first write of the load, or an earlier one.
    pub(crate) fn to_store(&self, last_load: u64) -> StoredEpochs {
        StoredEpochs {
            before_the_first: self.before_the_first,
            loads: self.loads_before.saturating_add(last_load),
            given: self.given,
        }
    }

    fn position(&self, count: u64, is_a_load: bool, number: u64) -> Position {
        let count = self.before_the_first.saturating_add(count);
        let epoch = count.saturating_mul(2).saturating_add(is_a_load.into());
        graph_side::position(epoch, number)
    }

    /// The place of a record in the output of a component. `epoch` is the one of the flow and
    /// what the component counts after ([`Self::given`]).
    pub(crate) fn of_output(&self, epoch: u64, number: u64) -> Position {
        self.position(epoch, false, number)
    }

    /// The place of a record of starting data in the load with this number.
    pub(crate) fn of_load(&self, load: u64, number: u64) -> Position {
        self.position(self.loads_before.saturating_add(load), true, number)
    }
}
