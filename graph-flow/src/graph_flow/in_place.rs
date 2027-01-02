// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A component that gets another definition in its place. It is a change of the
//! graph, as [`GraphFlow::add_component`] is, and no step of the data: no model has
//! it. What it does is what the graph can do today for a component whose
//! readers hold nothing: remove it, add it with the other definition, and
//! connect everything again.
//!
//! In a logged graph the data of a component outlives its object, and no model says what of
//! it would be right for another definition (LG2). So the component is erased first (LG3).
//! For the store it is then another one in the same place (`Logged::changed_in_place`).

use std::collections::BTreeMap;

use crate::graph::{ComponentDefinition, ComponentId, Connection, Graph, GraphError, PortId};
use crate::log::Log;
use crate::world::{Arrivals, Buffer, ComponentState, Reading, World};

use super::{keeps_its_buffers, GraphFlow, Joint};

/// What [`GraphFlow::change_component`] makes of a component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Its ports and settings from now on. G3: the switch is the user's, so
    /// [`switched_on`](ComponentDefinition::switched_on) says nothing here.
    pub definition: ComponentDefinition,
    /// The OUT ports that stay: the number that each had, and the one that it
    /// has in `definition`. A reader of such a port stays connected to it. Every
    /// other port of `definition` is a new one.
    pub ports_that_stay: BTreeMap<usize, usize>,
    /// The OUT ports that it reads from now on. It has no other input.
    pub inputs: Vec<PortId>,
}

impl<P, L: Log<P>> GraphFlow<P, L> {
    /// Gives a component that is between two objects another definition and
    /// other inputs, in one step. Its id, its state and its switch (G3) stay, and
    /// so do the objects of its readers.
    ///
    /// It is then as one that was added now: it has no place at any sender, and
    /// its buffers are empty and have their first size. Its next object begins with a
    /// higher epoch (C9). B7: a reader of a port that stays has lost its place,
    /// so it restarts completely.
    ///
    /// A reader of a port that goes loses that connection, as when its sender leaves
    /// the graph: by the rule of [`remove_connection`](Self::remove_connection). So
    /// the change is refused while that reader has an object that has run or, in a logged
    /// graph, its data.
    ///
    /// LG5: a logged graph puts nothing on the line of writes for it. The next write says
    /// that what the component and its ports had is gone.
    ///
    /// # Errors
    ///
    /// Nothing changes when the change is refused:
    ///
    /// - [`GraphError::UnknownComponent`]: the graph has no such component;
    /// - [`GraphError::HasAnObject`]: report first that its object is gone;
    /// - [`GraphError::IsNotErased`]: a logged graph keeps something for the component. Report
    ///   it as [`Lifecycle::NotInGraph`](crate::Lifecycle::NotInGraph) first (LG3);
    /// - [`GraphError::PortCannotStay`]: a port that stays is not one port before
    ///   and after the change;
    /// - [`GraphError::ReaderHasAnObject`]: a reader of a port that goes has an
    ///   object that has run;
    /// - [`GraphError::ReaderKeepsItsData`]: in a logged graph it has no object, and its data;
    /// - what [`add_component`](GraphFlow::add_component) and
    ///   [`add_connection`](Self::add_connection) refuse:
    ///   [`GraphError::GrowsBeforePush`], [`GraphError::UnknownPort`],
    ///   [`GraphError::Repeated`], [`GraphError::Cycle`] and, in the middle of an action of a
    ///   logged graph, [`GraphError::WaitsForTheStore`].
    pub fn change_component(
        &mut self,
        component: ComponentId,
        change: Change,
    ) -> Result<(), GraphError> {
        let Change {
            definition,
            ports_that_stay: stay,
            inputs,
        } = change;
        let old = self.flow.graph();
        let Some(before) = old.definition(component.0) else {
            return Err(GraphError::UnknownComponent(component));
        };
        if self.has_object(component) {
            return Err(GraphError::HasAnObject(component));
        }
        if self.is_kept(component) || !self.is_off(component) {
            return Err(GraphError::IsNotErased(component));
        }
        let mut taken = vec![false; definition.ports.len()];
        for (was, is) in &stay {
            let free = taken.get_mut(*is).filter(|taken| !**taken);
            let there = *was < before.ports.len();
            let Some(free) = free.filter(|_| there) else {
                return Err(GraphError::PortCannotStay(PortId {
                    component,
                    port: *was,
                }));
            };
            *free = true;
        }
        let goes = |k: &Connection| k.after_change(component, &stay).is_none();
        let stops_it = |k: &Connection| goes(k) && self.has_run(k.reader);
        if let Some(read) = old.connections().filter(stops_it).last() {
            return Err(GraphError::ReaderHasAnObject(read));
        }
        let keeps_it = |k: &Connection| goes(k) && L::LOGGED && !self.holds_nothing(k.reader);
        if let Some(read) = old.connections().filter(keeps_it).last() {
            return Err(GraphError::ReaderKeepsItsData(read));
        }
        keeps_its_buffers(component, &definition)?;
        let graph = old.with_change(component, definition, &stay, &inputs)?;
        self.flow.may_move()?;
        self.flow.change_in_place(component, graph, &stay);
        let joint = self.joint(component).copied();
        if let Ok(Joint { lifecycle, on, .. }) = joint {
            let first = Joint::first(on);
            self.set(component, Joint { lifecycle, ..first });
        }
        Ok(())
    }
}

impl<P> World<P> {
    /// The graph has changed, and `component` is another one in the same place. LG5: in a logged
    /// graph that is no step, so its epoch stays the one that the store has.
    pub(crate) fn changed_in_place(
        &mut self,
        (old, new): (&Graph, &Graph),
        component: ComponentId,
        stay: &BTreeMap<usize, usize>,
        is_logged: bool,
    ) {
        let (c, before) = (component.0, self.now);
        let epoch = self.components.get(c).map_or(0, |state| state.epoch);
        // C2: no sender keeps a record for it. B7: its readers have lost their places.
        self.released(old, c);
        self.begun_again(old, c);
        let of_its_readers = old.connections().zip(&self.readings);
        let of_its_readers: Vec<(Connection, Reading)> = of_its_readers
            .filter(|(k, _)| k.from.component == component)
            .filter_map(|(k, reading)| Some((k.after_change(component, stay)?, *reading)))
            .collect();
        self.moved(old, new);
        // `moved` knows a port by its number, and that can be another one now.
        for (k, reading) in of_its_readers {
            let at = new.connection(k);
            if let Some(place) = at.and_then(|at| self.readings.get_mut(at)) {
                *place = reading;
            }
        }
        for p in new.outputs(c) {
            let (port, buffer) = (new.all_ports().get(*p), self.buffers.get_mut(*p));
            if let (Some(port), Some(buffer)) = (port, buffer) {
                *buffer = Buffer::empty(port.first_size.get());
            }
            if let Some(arrivals) = self.arrivals.get_mut(*p) {
                *arrivals = Arrivals::default();
            }
        }
        // `moved` can also have kept a place of its own at a sender that it still reads.
        for k in new.inputs(c) {
            if let Some(place) = self.readings.get_mut(*k) {
                *place = Reading::FIRST;
            }
        }
        if let Some(state) = self.components.get_mut(c) {
            *state = ComponentState {
                epoch: if is_logged { epoch } else { state.epoch },
                since: state.since,
                ..ComponentState::first(new.is_source(c), false)
            };
        }
        // S1: a reader that has lost its place ceases now.
        self.after(new, before);
    }
}
