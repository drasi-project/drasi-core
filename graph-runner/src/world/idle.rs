// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Whether the graph has work, for who waits until it has none ([`Runner::idle`]).
//!
//! [`Runner::idle`]: crate::Runner::idle

use drasi_graph_flow::{ComponentId as Place, Doing, FlowError, Switch};

use super::{load, World};
use crate::Start;

impl World {
    /// Some component does something, or can. The task of one that waits for a time looks at
    /// the clock again when that time comes, and at least once in a second. The clock can
    /// have passed it already, so each that can go on is woken here.
    pub(crate) fn has_work(&self) -> Result<bool, FlowError> {
        // A logged graph has done its work when the store has it.
        let mut works = !self.is_stored();
        for at in (0..self.nodes.len()).map(Place) {
            let Some(node) = self.nodes[at.0].as_ref().filter(|it| it.work.is_some()) else {
                continue;
            };
            let flow = &self.flow;
            let processes = flow.doing(at)? == Doing::Processes;
            let goes_on = processes
                && flow.next_record(at).is_none()
                && (flow.next_to_take(at).is_some() || self.due_notice(at, self.now())?.is_some());
            if goes_on {
                node.turn.send_replace(());
            }
            works |= goes_on
                || (processes && flow.next_record(at).is_some())
                || node.leaving
                || (node.in_a_call && !self.is_in_its_load(at)?)
                || node.commits
                || !node.settings.is_empty()
                || self.index_to_clear(at)?.is_some()
                || self.ends_a_drain(at)?
                || self.gets_starting_data(at)?;
        }
        Ok(works)
    }

    /// The drain has nothing more to wait for but the turn of the component. A record can
    /// still wait its window (C5).
    fn ends_a_drain(&self, at: Place) -> Result<bool, FlowError> {
        let drains = self.flow.switch(at)? == Switch::Draining;
        Ok(drains && self.flow.window_left(at)?.is_none())
    }

    /// The component loads, and its work is in that load. [`Self::gets_starting_data`] says
    /// whether it waits there. The work can still be in a call from before the load.
    fn is_in_its_load(&self, at: Place) -> Result<bool, FlowError> {
        let loading = self.node(at)?.loading.as_ref();
        let has_begun = loading.is_some_and(load::Loading::has_begun);
        Ok(has_begun && self.flow.doing(at)? == Doing::Loads)
    }

    /// The component loads. One that has read all of its data waits for the object of a sender
    /// (G10), as one that starts empty does, and that is no work. A bootstrap provider that
    /// does not work, or whose switch is off, keeps what was asked of it until it works again (A10).
    fn gets_starting_data(&self, at: Place) -> Result<bool, FlowError> {
        if self.flow.doing(at)? != Doing::Loads || self.has_read_its_data(at)? {
            return Ok(false);
        }
        let Start::FromProvider(provider) = &self.node(at)?.start else {
            return Ok(true);
        };
        let Some(provider) = self.places.get(provider).copied() else {
            return Ok(false);
        };
        let node = self.node(provider)?;
        let gives = node.work.is_some() && self.flow.switch(provider)? != Switch::Off;
        let mut asks = node.asks.iter();
        let waits = asks.any(|ask| ask.reader == at && !ask.answer.is_closed());
        Ok(gives || !waits)
    }
}
