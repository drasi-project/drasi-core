// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What goes to the store and comes back from it: one step of the graph as a
//! [`Write`], and the whole graph as it was after a step as a [`Stored`].
//!
//! A14: what a component has read and not processed, its waiting and its
//! failure are not stored, so no type here has them. Nor is how long a record has been
//! in its buffer (C5): one that comes back from the store has been there for no tick.

use std::collections::BTreeMap;

use crate::graph::{ComponentId, Connection, Graph, PortId};
use crate::world::{Buffer, ComponentState, Phase, Place, Reading, Record, Switch};

/// What the store has of the state of one component.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredComponent {
    /// F1: its switch.
    pub switch: Switch,
    /// F2: the Graph Time at which its last drain was asked for.
    pub drain_at: u64,
    /// B1 to B3: where it is in its start.
    pub phase: Phase,
    /// S1: the Graph Time at which it ceased processing.
    pub since: Option<u64>,
    /// A6: its epoch.
    pub epoch: u64,
    /// The steps that it has taken in this epoch.
    pub steps: u64,
    /// The changes that a source has taken from the outside.
    pub made: u64,
    /// C5: the latest Source Time that it has processed.
    pub passed: u64,
    /// C5: the count of late records.
    pub lates: u64,
}

impl StoredComponent {
    pub(crate) fn of(state: &ComponentState) -> Self {
        // Every field is named, so a new one cannot be forgotten here.
        let ComponentState {
            switch,
            drain_at,
            failed: _,
            phase,
            held: _,
            since,
            leaves: _,
            epoch,
            steps,
            made,
            inside: _,
            waited: _,
            worked: _,
            passed,
            lates,
        } = *state;
        Self {
            switch,
            drain_at,
            phase,
            since,
            epoch,
            steps,
            made,
            passed,
            lates,
        }
    }
}

/// What the store has of what a reader has done with one IN port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredReading {
    /// Its position.
    pub place: Place,
    /// S3: a push or a reduce took its place.
    pub in_error: bool,
    /// How many records of the port it has processed, or has in its starting data.
    pub done: u64,
}

impl StoredReading {
    pub(crate) fn of(reading: &Reading) -> Self {
        let Reading {
            place,
            in_error,
            done,
            read: _,
        } = *reading;
        Self {
            place,
            in_error,
            done,
        }
    }
}

/// What a step did to the buffer of one OUT port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferWrite<P> {
    /// The OUT port.
    pub port: PortId,
    /// B7, A6: the buffer began again, so no record that the store has of it is left.
    pub begins_again: bool,
    /// S8: its size now.
    pub size: usize,
    /// How many records have left it in this epoch. The store drops each record
    /// with this number or a smaller one.
    pub base: u64,
    /// The records that the store does not have, the oldest first.
    pub records: Vec<Record<P>>,
}

/// L1: one step of the graph, whole. It has the new value of everything that
/// is not as it was after the step before it. A store keeps all of it or none.
///
/// [`Flow::next_write`](crate::Flow::next_write) gives it out, and
/// [`Flow::store`](crate::Flow::store) is the answer when the store has it.
///
/// A record that was sent and that every reader has processed in the same
/// step is not in it: it has left its buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Write<P, T = ()> {
    /// Names the write in the answer of the store. Each write of one flow has
    /// a higher number than the one before it, also after a crash. A new flow
    /// counts from 1 again, also one that goes on from a store with data, so it
    /// is nothing that a store has to keep.
    pub number: u64,
    /// C8: the Graph Time after the step.
    pub graph_time: u64,
    /// The components whose state changed.
    pub components: Vec<(ComponentId, StoredComponent)>,
    /// The buffers that changed.
    pub buffers: Vec<BufferWrite<P>>,
    /// The IN ports whose position changed.
    pub readings: Vec<(Connection, StoredReading)>,
    /// The components that left the definition since the write before, each
    /// with its epoch. The store drops the state of the component, the buffers
    /// of its OUT ports and its part, before it takes the rest of the write. It
    /// keeps the epoch ([`Stored::epochs`]).
    ///
    /// In the first write of a process also each component that begins again
    /// there, because its ports are not those of its stored data (G6). Its new
    /// state and buffers are in the rest of the same write.
    pub removed_components: Vec<(ComponentId, u64)>,
    /// The connections that left the definition since the write before. The
    /// store drops the position of each, before it takes the rest of the write.
    pub removed_readings: Vec<Connection>,
    /// L1: what the caller put in with the step. See [`Part`].
    pub part: Option<Part<T>>,
}

/// L1: the part of a step that belongs to the caller, such as the state of the
/// component, its index or its position in the log of the outside. The flow
/// carries it from [`Flow::with_part`](crate::Flow::with_part) to the write of
/// that step. It never looks into it and gives no meaning to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part<T> {
    /// The component whose step or other change it was.
    pub component: ComponentId,
    /// A6: the epoch of the component after it.
    pub epoch: u64,
    /// The steps that the component had taken in that epoch after it.
    pub step: u64,
    /// What the caller put in.
    pub value: T,
}

/// L4: the whole graph as the store has it: as it was after an earlier step.
///
/// A component that was added is here from its first stored step on, and a
/// connection that was added from the first step that gives its reader a
/// position. Before that nothing of them is here: they are as at first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored<P, T = ()> {
    /// The store has a write. A graph of no components has one too.
    pub begun: bool,
    /// C8: the Graph Time after that step.
    pub graph_time: u64,
    /// Every component that has a stored step.
    pub components: BTreeMap<ComponentId, StoredComponent>,
    /// C9: the epoch of each component that left the definition. A component
    /// that gets its [`ComponentId`] later goes on from it, so no id of a record comes twice.
    pub epochs: BTreeMap<ComponentId, u64>,
    /// The buffer of every OUT port of those components.
    pub buffers: BTreeMap<PortId, Buffer<P>>,
    /// The IN ports.
    pub readings: BTreeMap<Connection, StoredReading>,
    /// The last part that the caller put in for each component. The flow does
    /// not look at it: the caller reads it after a crash. A part of an earlier
    /// epoch than the one that the component has is of data that is gone.
    pub parts: BTreeMap<ComponentId, Part<T>>,
}

impl<P, T> Default for Stored<P, T> {
    fn default() -> Self {
        Self {
            begun: false,
            graph_time: 0,
            components: BTreeMap::new(),
            epochs: BTreeMap::new(),
            buffers: BTreeMap::new(),
            readings: BTreeMap::new(),
            parts: BTreeMap::new(),
        }
    }
}

impl<P: Clone, T: Clone> Stored<P, T> {
    /// The graph as it is after one more step.
    pub fn apply(&mut self, write: &Write<P, T>) {
        self.begun = true;
        for (component, epoch) in &write.removed_components {
            self.components.remove(component);
            self.buffers.retain(|port, _| port.component != *component);
            self.parts.remove(component);
            self.epochs.insert(*component, *epoch);
        }
        for connection in &write.removed_readings {
            self.readings.remove(connection);
        }
        if let Some(part) = &write.part {
            self.parts.insert(part.component, part.clone());
        }
        self.graph_time = write.graph_time;
        for (component, row) in &write.components {
            self.epochs.remove(component);
            self.components.insert(*component, *row);
        }
        self.readings.extend(write.readings.iter().copied());
        for change in &write.buffers {
            let buffer = self
                .buffers
                .entry(change.port)
                .or_insert_with(|| Buffer::empty(change.size));
            if change.begins_again {
                buffer.records.clear();
            }
            buffer.records.extend(change.records.iter().cloned());
            buffer.records.retain(|record| record.number > change.base);
            buffer.size = change.size;
            buffer.base = change.base;
        }
    }
}

impl<P, T> Stored<P, T> {
    /// Nothing was ever written.
    pub fn is_empty(&self) -> bool {
        !self.begun
    }

    /// How many places the graph needs to have one for every component of which the store has something.
    pub(crate) fn places(&self) -> usize {
        let last = [self.components.keys().last(), self.epochs.keys().last()];
        let places = last.into_iter().flatten().map(|c| c.0.saturating_add(1));
        places.max().unwrap_or_default()
    }

    /// The buffers that the store has of the component are not those of its OUT ports in the graph.
    pub(crate) fn has_other_outputs(&self, graph: &Graph, component: ComponentId) -> bool {
        let first = PortId { component, port: 0 };
        let buffers = self.buffers.range(first..).map(|(port, _)| *port);
        let buffers = buffers.take_while(|port| port.component == component);
        let ports = graph.definition(component.0).map_or(0, |d| d.ports.len());
        !buffers.map(|port| port.port).eq(0..ports)
    }

    /// What the store has of the IN ports of each reader, in the order of the
    /// senders and their ports, which is the order of the inputs of a [`Graph`](crate::Graph).
    pub(crate) fn inputs(&self) -> BTreeMap<ComponentId, StoredInputs> {
        let mut inputs: BTreeMap<ComponentId, StoredInputs> = BTreeMap::new();
        for (connection, row) in &self.readings {
            let of_the_reader = inputs.entry(connection.reader).or_default();
            of_the_reader.connections.push(*connection);
            of_the_reader.hold_a_place |= row.place != Place::None || row.in_error;
        }
        inputs
    }
}

/// What the store has of the IN ports of one reader.
#[derive(Clone, Debug, Default)]
pub(crate) struct StoredInputs {
    pub(crate) connections: Vec<Connection>,
    /// The reader has a position there, has lost one, or is in error.
    hold_a_place: bool,
}

impl StoredInputs {
    /// The component took a step, had a position, or is a reader that had its
    /// starting data. Only then can it, or a reader of it, hold data that was
    /// made from these inputs.
    pub(crate) fn have_run(&self, row: &StoredComponent) -> bool {
        let is_loaded = row.phase == Phase::Ready && !self.connections.is_empty();
        row.steps > 0 || is_loaded || self.hold_a_place
    }

    /// LG3: the component is a reader that was erased: it had its starting
    /// data, and has no position. Every other reader with its data has one, or has lost it.
    pub(crate) fn were_released(&self, row: &StoredComponent) -> bool {
        !self.connections.is_empty() && row.phase == Phase::Ready && !self.hold_a_place
    }
}
