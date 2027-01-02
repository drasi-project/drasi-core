// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The two edges of a logged graph (L3, A15): what comes in is accepted, and what goes out is
//! given to a reaction, only when the store has it. The flow has the rules, and this is who
//! waits and who wakes them. A continuous model waits for none of it.
//!
//! The wait for a place is here for a memory graph too, with its one other cause (G10).
//!
//! - **A push** has the number of its write, and gets the answer of the store to that write
//!   ([`Answer`]). The flow counts each one as accepted, also when nobody waits for the answer
//!   any more.
//! - **A record**: the reaction is marked as waiting for the store, and the next answer wakes
//!   it ([`World::waits_for_its_record`]).
//! - **A place**: a component takes its place when each of its senders has an object (G10). The
//!   report that gives the last of them its object ends with a look at each component
//!   ([`World::settle`]), and that ends the wait. In a logged graph a reaction waits too until
//!   the store has every step of its senders: one that starts empty or loads from its inputs
//!   before it begins, and one that loads from a bootstrap provider at the end of its load. Under a source that never pauses
//!   that would never be. So as long as nothing else
//!   holds the reaction back, its senders put no new write on the line, as if the line was full
//!   ([`World::is_held`]), and each answer of the store asks the reaction first. It begins after
//!   the writes that were on the line. This is a wait for the store and not for a reader (S3):
//!   it ends with the answers of the store, whatever the reaction does.

use std::collections::BTreeSet;

use drasi_contracts::Role;
use drasi_graph_flow::{ComponentId as Place, FlowError, Phase, Reason};
use tokio::sync::oneshot;

use super::{
    flow,
    on_the_line::{Rest, With},
    Node, World,
};
use crate::{Observed, RunnerError, Start};

/// L3: the store has the write of the push, or has failed.
pub(crate) type Answer = oneshot::Receiver<Result<(), RunnerError>>;

/// A push of a source or a notice, whose write is on the line.
pub(crate) struct Made {
    write: u64,
    /// None: the source was exchanged since, and begins anew.
    source: Option<Place>,
    /// Another component can have the place of the source when the store answers.
    number: u64,
    answer: oneshot::Sender<Result<(), RunnerError>>,
}

impl Made {
    /// The line does it at the end of the answer of the store, when it has woken everything
    /// else that waited: a source that pushes in a loop would take the free place on the line
    /// each time, and nobody else would ever have one.
    pub(crate) fn answers(self, stored: Result<(), RunnerError>) {
        // A push that was dropped, and a notice, have nobody who waits.
        let _ = self.answer.send(stored);
    }
}

/// Why a component that is Running, with its switch on, waits to take its place. It is no error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NotYet {
    /// G10: a sender has no object. The flow names this cause before the other.
    SenderHasNoObject,
    /// A15: the store does not have every step of its senders.
    SendersNotStored,
}

impl Node {
    /// A15: the store is all that it waits for.
    pub(super) fn waits_for_stored_senders(&self) -> bool {
        self.not_yet == Some(NotYet::SendersNotStored)
    }
}

impl World {
    // ---- What comes in

    /// L3: the flow has just taken what this source made. There were `before` writes on the line
    /// before it. A memory graph has no answer to wait for.
    #[inline]
    pub(super) fn is_made(
        &mut self,
        source: Place,
        before: usize,
    ) -> Result<Option<Answer>, FlowError> {
        if !self.is_logged() {
            return Ok(None);
        }
        let write = self.write_after(before)?;
        let number = self.node(source)?.number;
        let (answer, answered) = oneshot::channel();
        if let Some(line) = &mut self.line {
            line.made.push_back(Made {
                write,
                source: Some(source),
                number,
                answer,
            });
        }
        Ok(Some(answered))
    }

    /// L3: the store has this write. When a source made it, the flow counts it as accepted, and
    /// the source has its answer to get ([`Made::answers`]).
    pub(super) fn accepts(&mut self, write: u64) -> Result<Option<Made>, RunnerError> {
        let Some(line) = &mut self.line else {
            return Ok(None);
        };
        let Some(made) = line.made.pop_front_if(|made| made.write == write) else {
            return Ok(None);
        };
        // The flow has forgotten a source that was removed or exchanged, and the store has its record.
        let is_there = |at: &Place| self.node(*at).is_ok_and(|node| node.number == made.number);
        let source = made.source.filter(is_there);
        if let (Some(flow), Some(source)) = (self.flow.as_logged_mut(), source) {
            flow.accept(source)?;
            self.observe(|| Observed::Accepted(source));
        }
        Ok(Some(made))
    }

    /// L3: the flow counts anew what it has accepted of this source. A push of before that waits
    /// for the store has still its answer to get.
    pub(super) fn counts_its_pushes_anew(&mut self, source: Place) {
        let made = self.line.iter_mut().flat_map(|line| &mut line.made);
        for made in made.filter(|made| made.source == Some(source)) {
            made.source = None;
        }
    }

    /// How often each source was told "accepted", a sender of notices too.
    #[cfg(test)]
    pub(crate) fn accepted(&self) -> Vec<(String, Option<u64>)> {
        let log = self.flow.as_logged().map(|flow| flow.flow().log());
        let nodes = self.nodes.iter().enumerate();
        let sources = nodes.filter_map(|(at, node)| Some((at, node.as_ref()?)));
        let sources = sources.filter(|(_, node)| node.role == Role::Source);
        sources
            .map(|(at, node)| {
                (
                    node.name.to_string(),
                    log.and_then(|it| it.accepted(Place(at))),
                )
            })
            .collect()
    }

    // ---- What goes out

    /// L3: the component is a reaction that could take its next record, and the store does not
    /// have that record. The flow has just said that the component takes none.
    #[inline]
    pub(super) fn waits_for_its_record(&mut self, at: Place) -> bool {
        self.is_logged() && self.store_lacks_its_record(at)
    }

    fn store_lacks_its_record(&mut self, at: Place) -> bool {
        let is_reaction = self.node(at).is_ok_and(|node| node.role == Role::Reaction);
        let mut inputs = self.in_ports.keys().filter(|input| input.reader == at);
        let Some(input) = inputs.next().copied().filter(|_| is_reaction) else {
            return false;
        };
        // The cause is the same for each input, and a refusal changes nothing.
        let taken = self.flow.take(input);
        matches!(
            taken,
            Err(FlowError::Refused {
                reason: Reason::RecordNotStored,
                ..
            })
        )
    }

    // ---- The place of a component

    /// B1, B3, G10: a component that starts empty, or has read all of its starting data, takes
    /// its place on its inputs now, or notes what it waits for. Returns whether it took it.
    pub(super) fn takes_its_place(&mut self, at: Place) -> Result<bool, FlowError> {
        if !self.senders_with_only_data(at)?.is_empty() {
            self.node_mut(at)?.not_yet = Some(NotYet::SenderHasNoObject);
            return Ok(false);
        }
        let is_loaded = self.has_read_its_data(at)?;
        let before = self.on_the_line();
        let taken = match is_loaded {
            true => self.flow.finish_load(at),
            false => self.flow.begin(at),
        };
        match taken {
            Ok(()) => {}
            Err(FlowError::Refused {
                reason: Reason::SenderHasNoObject,
                ..
            }) => {
                self.node_mut(at)?.not_yet = Some(NotYet::SenderHasNoObject);
                return Ok(false);
            }
            // The flow names this cause only when there is no other but the room on the line.
            Err(FlowError::Refused {
                reason: Reason::SenderNotStored,
                ..
            }) => {
                self.node_mut(at)?.not_yet = Some(NotYet::SendersNotStored);
                return Ok(false);
            }
            Err(error) if flow::waits(&error) => {
                self.leaves_for_later(Rest::Settle);
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        match is_loaded {
            true => self.load_is_written(at, before)?,
            // From this write on the log keeps what comes for this place. So it has the record too: a
            // sender that is there again has another id, and the record of before does not name it.
            false => {
                let with = With::of(self.node(at)?.id.clone());
                self.goes_with(at, before, with)?;
            }
        }
        self.observe(|| match is_loaded {
            true => Observed::FinishLoad(at),
            false => Observed::Begin(at),
        });
        self.node_mut(at)?.has_begun = true;
        self.tells_ready(at)?;
        Ok(true)
    }

    /// G10: the senders that the component waits for before it takes its place, whose object is
    /// gone and whose data waits for the next one. The flow counts an object for each of them, so
    /// this is asked before the flow, with the same exceptions as its `senders_without_an_object`.
    pub(super) fn senders_with_only_data(&self, at: Place) -> Result<BTreeSet<Place>, FlowError> {
        let state = self.flow.world().components.get(at.0);
        let has_its_place = state.is_some_and(|state| state.phase == Phase::Ready);
        if has_its_place || self.node(at)?.start == Start::FromInputs {
            return Ok(BTreeSet::new());
        }
        let inputs = self.in_ports.keys().filter(|input| input.reader == at);
        let senders = inputs.map(|input| input.from.component);
        let waits = |sender: &Place| self.node(*sender).is_ok_and(|node| node.data_waits);
        Ok(senders.filter(waits).collect())
    }

    /// A15: a reader of this component waits to begin until the store has every step of it, and
    /// for nothing else.
    ///
    /// It is held only while the store has something to answer. When it has every write, what it
    /// does not know is that another sender of this reader has begun to load, which is no write
    /// (B2). The next write of anyone says it, so a sender that waited for the store then would
    /// wait for that load.
    pub(super) fn is_held(&self, sender: Place) -> bool {
        let readers = self.node(sender).map(|node| node.readers.as_slice());
        let mut readers = readers.unwrap_or_default().iter();
        let waits = readers.any(|reader| {
            let reader = self.node(*reader);
            reader.is_ok_and(Node::waits_for_stored_senders)
        });
        waits && self.on_the_line() > 0
    }

    /// The store has gone on. Who waits for it to begin is asked before anything else happens.
    pub(super) fn begins_first(&mut self) -> Result<(), RunnerError> {
        if self.flow.is_behind().is_some() {
            // The rest of a call comes first, and it ends with a look at all of them.
            return Ok(());
        }
        let mut began = false;
        for at in (0..self.nodes.len()).map(Place) {
            if self.node(at).is_ok_and(Node::waits_for_stored_senders) {
                began |= self.begins(at)?;
            }
        }
        match began {
            true => self.settle(),
            false => Ok(()),
        }
    }
}
