// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P5, G6: what a component that has run waited for is in the graph again, as another
//! component of the flow.
//!
//! In the flow a sender that is in the graph again is the same component, and its reader
//! starts again from the beginning (B6). A controller that adds the sender anew has another
//! one, and the flow gives no other connection to a reader that holds a place at the old
//! one. So the reader gives up its places and begins again, by the reports that the flow has
//! for it, and between the two it holds nothing. Its object is the same all the time.
//!
//! In a logged graph the data of a reader does not go with its object, so the reader leaves the
//! graph and comes back (LG3): a write that erases it, the connection that moves, and a write
//! with which it begins again. The whole is one call: nothing else happens between the two, also
//! when the line has no room for the second ([`Rest`]). A crash between them leaves a reader
//! that has nothing, and that is one that begins.

use std::sync::Arc;

use drasi_graph_flow::{
    ComponentId as Place, Connection, FlowError, GraphError, Lifecycle, Object, Report,
};

use super::{flow, flow::Flow, named, EndsAt, Rest, World};
use crate::{Input, Observed, RunnerError, Start};

/// A connection that moves to the sender that is there again.
pub(super) struct Moved {
    old: Connection,
    new: Connection,
    port: Arc<str>,
    /// The reader held a place, and gave it up for this.
    again: Option<Again>,
}

/// With what a reader begins again.
pub(super) struct Again {
    object: Option<Object>,
    /// G9: the inputs that it was in error for, and whether the controller has heard it.
    in_error: Vec<Connection>,
    was_told: bool,
}

impl Again {
    /// The same after a change of the connections. An error goes with its connection.
    pub(super) fn with_inputs(self, now: impl Fn(Connection) -> Option<Connection>) -> Self {
        let in_error = self.in_error.into_iter();
        Self {
            in_error: in_error.filter_map(now).collect(),
            ..self
        }
    }
}

impl World {
    pub(crate) fn sender_is_back(&mut self, gone: &Input, back: &Input) -> Result<(), RunnerError> {
        self.takes_a_call()?;
        let (old, new) = self.may_come_back(gone, back)?;
        let at = old.reader;
        let port = back.in_port.as_str().into();
        let holds = self.tries(old, new).map_err(|error| named(error, back))?;
        if !holds {
            let again = None;
            return self.follows(Rest::Moved(Moved {
                old,
                new,
                port,
                again,
            }));
        }
        self.must_empty(at)?;
        // Nothing after this is refused: a copy of the flow has done it.
        let again = self.gives_up(at)?;
        let again = Some(again.with_inputs(|k| Some(if k == old { new } else { k })));
        self.follows(Rest::Moved(Moved {
            old,
            new,
            port,
            again,
        }))
    }

    /// A reader at rest, whose state is empty, holds nothing in the flow from now on.
    pub(super) fn gives_up(&mut self, at: Place) -> Result<Again, RunnerError> {
        let mut in_error = self.flow.inputs_in_error(at)?;
        in_error.extend(self.node(at)?.lost_at_the_load.iter());
        let was_told = self.flow.joint(at)?.failed_for_its_error || !self.flow.is_in_error(at)?;
        let again = Again {
            object: self.node_mut(at)?.object.take(),
            in_error,
            was_told,
        };
        self.moves(at, self.holds_nothing_as(), false)?;
        Ok(again)
    }

    /// The same reader has its object again, and begins with nothing.
    pub(super) fn begins_again(&mut self, at: Place, again: Again) -> Result<(), RunnerError> {
        self.begins_with_nothing(at)?;
        self.numbers_anew(at)?;
        let node = self.node_mut(at)?;
        node.object = again.object;
        // Without an object it has the error no more: its next object begins again.
        if node.object.is_some() {
            // G9: the error that it had ends with a start of a person, as before. The write
            // of its return has it.
            node.owes_its_error = !again.was_told && !again.in_error.is_empty();
            node.lost_at_the_load = again.in_error;
        }
        self.moves(at, Lifecycle::AtRest, true)
    }

    /// The report with which a component gives up all that the flow keeps for it. In a memory
    /// graph that goes with its object, and in a logged graph only with a removal (LG3).
    pub(super) fn holds_nothing_as(&self) -> Lifecycle {
        match self.is_logged() {
            true => Lifecycle::NotInGraph,
            false => Lifecycle::AtRest,
        }
    }

    /// The reader holds nothing. It reads from the new sender, and begins again when it held a
    /// place before.
    pub(super) fn moves_the_input(&mut self, moved: Moved) -> Result<(), RunnerError> {
        if !self.is_free() {
            self.leaves_for_later(Rest::Moved(moved));
            return Ok(());
        }
        let Moved {
            old,
            new,
            port,
            again,
        } = moved;
        let at = old.reader;
        self.definition_changes();
        self.flow.remove_connection(old)?;
        self.observe(|| Observed::Disconnected(old));
        self.flow.add_connection(new)?;
        self.observe(|| Observed::Connected(new, port.to_string()));
        // It is the same IN port.
        let of_the_old = self.in_ports.remove(&old);
        let port = of_the_old.unwrap_or(EndsAt {
            name: port,
            number: 0,
        });
        self.in_ports.insert(new, port);
        let mut others = self.in_ports.keys();
        let reads_on = others.any(|k| k.reader == at && k.from.component == old.from.component);
        if !reads_on {
            let readers = &mut self.node_mut(old.from.component)?.readers;
            readers.retain(|reader| *reader != at);
        }
        let readers = &mut self.node_mut(new.from.component)?.readers;
        if !readers.contains(&at) {
            readers.push(at);
        }
        let reader = self.node_mut(at)?;
        reader.has_up_to.remove(&old);
        // G9: an error that it has is for this input, whoever sends on it.
        for lost in reader.lost_at_the_load.iter_mut().filter(|k| **k == old) {
            *lost = new;
        }
        if let Some(again) = again {
            self.begins_again(at, again)?;
        }
        self.settle()
    }

    /// The two connections, when the first can become the second.
    fn may_come_back(
        &self,
        gone: &Input,
        back: &Input,
    ) -> Result<(Connection, Connection), RunnerError> {
        let (old, new) = (self.connection(gone)?, self.connection(back)?);
        if *self.in_port(old) != *gone.in_port {
            return Err(RunnerError::NotConnected(gone.clone()));
        }
        if (&gone.reader, &gone.in_port) != (&back.reader, &back.in_port) {
            return Err(RunnerError::OtherInput(back.clone()));
        }
        let at = old.reader;
        self.require_no_work(at)?;
        if self.lifecycle(old.from.component)? != Lifecycle::NotInGraph {
            return Err(RunnerError::SenderIsThere(gone.clone()));
        }
        if matches!(self.lifecycle(at)?, Lifecycle::Stopping { .. }) {
            return Err(RunnerError::NotAtRest(self.name(at)?));
        }
        Ok((old, new))
    }

    /// Does the change on a copy of the flow, so a refusal has changed nothing. Returns whether
    /// the reader has to give up what it holds first.
    fn tries(&self, old: Connection, new: Connection) -> Result<bool, GraphError> {
        let mut flow = self.flow.clone();
        let holds = match flow.remove_connection(old) {
            Err(GraphError::ReaderHasAnObject(_) | GraphError::ReaderKeepsItsData(_)) => true,
            removed => {
                removed?;
                false
            }
        };
        if holds {
            let report = Report {
                lifecycle: self.holds_nothing_as(),
                object: None,
            };
            // It is refused for no component at rest.
            if releases(&mut flow, old.reader, report).is_err() {
                return Err(GraphError::ReaderHasAnObject(old));
            }
            flow.remove_connection(old)?;
        }
        flow.add_connection(new)?;
        Ok(holds)
    }

    /// B3, P5: the component names this bootstrap provider from now on, or none while its
    /// provider is not in the graph. The flow knows nothing of a provider (A10), so the
    /// component keeps its object, its state and its place. When another plan waits for the store,
    /// that is the plan of the component.
    pub(crate) fn names_provider(&mut self, at: Place, start: Start) -> Result<(), RunnerError> {
        self.require_no_work(at)?;
        if let Start::FromProvider(provider) = &start {
            let place = self.place(provider)?;
            if place == at || self.is_on_its_way_out(place) {
                return Err(RunnerError::UnknownComponent(provider.clone()));
            }
        }
        let name = self.name(at)?;
        let its = match self.plan_that_waits(at) {
            Some(plan) => &mut plan.start,
            None => &mut self.node_mut(at)?.start,
        };
        if !matches!(its, Start::FromProvider(_) | Start::FromMissingProvider) {
            return Err(RunnerError::StartsWithoutProvider(name));
        }
        *its = start;
        Ok(())
    }
}

/// The flow of a trial follows this report to its end: its writes go nowhere.
pub(super) fn releases(flow: &mut Flow, at: Place, report: Report) -> Result<(), FlowError> {
    loop {
        let waits = match flow.changed(at, report) {
            Err(error) if flow::waits(&error) => Some(error),
            Err(error) => return Err(error),
            Ok(_) => None,
        };
        let written = flow.stores_all()?;
        match waits {
            None => return Ok(()),
            // Nothing is left to wait for.
            Some(error) if !written => return Err(error),
            Some(_) => {}
        }
    }
}
