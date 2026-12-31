// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The stored form of a logged graph: a write of the flow as the bytes that the store takes,
//! and the rows of the store as the whole graph.
//!
//! The flow knows a component, a port and a connection by its place, which is a number of
//! one process. The store has the lasting id of a component and the name of a port. The
//! caller says which is which, with [`Names`].
//!
//! Everything here is a function from values to values: it calls no store.

mod component;
mod keys;
mod values;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use drasi_contracts::contract::{ComponentId, GraphTime};
use drasi_core_types::interface::{GraphWrite, LogChange, LogPart};
use drasi_graph_flow::{
    self as flow, Buffer, ComponentId as Place, Connection, PortId, Record, StoredComponent,
    StoredReading,
};

use crate::{
    world::{epochs::StoredEpochs, Stored},
    Input,
};
pub(crate) use component::{ComponentData, StoredData};
use keys::Key;
use values::{BufferRow, ComponentRow, EpochRow, GraphRow, PartRow, ReadingRow};

/// What the caller puts into the write of a step for its component. The form gives no meaning
/// to it.
pub(crate) type CallersPart = Vec<u8>;

/// A write of the flow with the caller's part.
pub(crate) type FlowWrite = flow::Write<Stored, CallersPart>;

/// Why rows cannot be written or read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FormError {
    #[error("{row} cannot be written: {error}")]
    NotWritten {
        row: &'static str,
        error: bincode::Error,
    },
    #[error(
        "the store has {row} in version {found} of the stored form, and this program knows only version {}",
        values::VERSION
    )]
    OtherVersion { row: &'static str, found: u8 },
    #[error("the store has {row} that cannot be read: {why}")]
    Damaged { row: &'static str, why: String },
    #[error("the store has a row with a key that this program does not know: {0:?}")]
    UnknownKey(Vec<u8>),
    #[error("a write has {0}, and nothing says its name")]
    NoName(String),
    #[error("the component {0:?} has two places")]
    TwoPlaces(Member),
}

/// A component of the flow, by its lasting id.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Member {
    pub(crate) component: ComponentId,
    /// C10: it is the sender of the notices of the component. The flow has it as a component
    /// of its own, with the same id.
    pub(crate) is_for_notices: bool,
}

/// The buffer of an OUT port, by its lasting names.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BufferOf {
    pub(crate) member: Member,
    pub(crate) port: String,
}

/// An input, by its lasting names. It has both ends: with another sender or another IN port it
/// is another input, and a position at the one means nothing at the other.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct InputOf {
    pub(crate) reader: Member,
    pub(crate) port: String,
    pub(crate) from: BufferOf,
}

/// The lasting names of the places of the flow, as they are at one moment. A place can get
/// another component later, so a change of the definition makes new names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// Each with the names of its OUT ports, in their order.
    components: BTreeMap<Place, (Member, Vec<String>)>,
    /// The IN port that each connection ends at.
    inputs: BTreeMap<Connection, String>,
    /// C9: the count after which the epochs of a component begin, when it is not 0
    /// ([`Epochs::given`](crate::world::epochs::Epochs::given)).
    epochs_after: BTreeMap<Place, u64>,
}

impl Names {
    pub(crate) fn name_component(&mut self, at: Place, member: Member, out_ports: Vec<String>) {
        self.components.insert(at, (member, out_ports));
    }

    pub(crate) fn name_input(&mut self, connection: Connection, in_port: String) {
        self.inputs.insert(connection, in_port);
    }

    pub(crate) fn epochs_after(&mut self, at: Place, count: u64) {
        if count > 0 {
            self.epochs_after.insert(at, count);
        }
    }

    /// Each place with its member and the names of its OUT ports.
    pub(crate) fn places(&self) -> impl Iterator<Item = (Place, &Member, &[String])> {
        let components = self.components.iter();
        components.map(|(at, (member, ports))| (*at, member, ports.as_slice()))
    }

    pub(crate) fn in_ports(&self) -> BTreeMap<Connection, String> {
        self.inputs.clone()
    }

    fn member(&self, at: Place) -> Option<&Member> {
        self.components.get(&at).map(|(member, _)| member)
    }

    fn buffer(&self, port: PortId) -> Option<BufferOf> {
        let (member, ports) = self.components.get(&port.component)?;
        Some(BufferOf {
            member: member.clone(),
            port: ports.get(port.port)?.clone(),
        })
    }

    fn input(&self, connection: Connection) -> Option<InputOf> {
        Some(InputOf {
            reader: self.member(connection.reader)?.clone(),
            port: self.inputs.get(&connection)?.clone(),
            from: self.buffer(connection.from)?,
        })
    }
}

fn no_name(what: impl std::fmt::Debug) -> FormError {
    FormError::NoName(format!("{what:?}"))
}

/// The records of one buffer that the store has: all from the first number to the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    epoch: u64,
    first: u64,
    last: u64,
}

/// Makes the writes of the store from the writes of the flow, in their order.
///
/// A write of the flow says only what is new. What it drops is known by what was there before
/// it, and this value has that: the names at the write before, and which records the store
/// has. A new one is for an empty store. [`StoredGraph::placed`] gives the one for a store with
/// data.
#[derive(Debug, Default)]
pub(crate) struct StoredForm {
    names: Arc<Names>,
    /// The buffers of which the store has a record.
    held: BTreeMap<BufferOf, Held>,
    /// The positions that a process before this one left in the store, of inputs that no name
    /// here leads to: the IN port has another name now, for example. The flow does not know
    /// them, so they go with the next write.
    strays: Vec<InputOf>,
}

impl StoredForm {
    /// The next write of the flow, as the write of the store with this number.
    ///
    /// C8: `told` is the Graph Time of the runner when the line takes the write. The flow has a
    /// count of its own, which moves only when a component ceases or a drain is asked for. The
    /// store gets the later of the two.
    ///
    /// `names` are those of the moment in which the flow put the write on its line, and not
    /// those of now: the definition may have changed since.
    ///
    /// The task of the line adds what the store gets with the step beside the rows of the flow
    /// ([`ComponentData::write`]): the session, and what the step changed in the state and the
    /// notices of its component. The log applies the session first. The changes of the
    /// component go after those that are here, because a component that left is erased first: one
    /// that is added again under its id keeps what its new object wrote.
    ///
    /// After an error, or when the store did not take the write, this value is of no use: read
    /// the store again.
    pub(crate) fn write(
        &mut self,
        number: u64,
        write: &FlowWrite,
        told: GraphTime,
        names: &Arc<Names>,
        epochs: StoredEpochs,
    ) -> Result<GraphWrite, FormError> {
        let before = std::mem::replace(&mut self.names, names.clone());
        // Every field is named, so a new one cannot be forgotten here.
        let flow::Write {
            number: _,
            graph_time,
            components,
            buffers,
            readings,
            removed_components,
            removed_readings,
            part,
        } = write;
        let strays = std::mem::take(&mut self.strays).into_iter();
        let mut changes: Vec<_> = strays.map(|it| delete(keys::of_input(&it))).collect();
        for (at, epoch) in removed_components {
            // One without a name came and went since the write before: the store has nothing
            // of it.
            if let Some(member) = before.member(*at) {
                self.drops(&mut changes, member, *epoch)?;
            }
        }
        for connection in removed_readings {
            if let Some(input) = before.input(*connection) {
                changes.push(delete(keys::of_input(&input)));
            }
        }
        let row = GraphRow {
            graph_time: told.as_millis().max(*graph_time),
            epochs,
        };
        changes.push(put(vec![keys::GRAPH], values::to_bytes("the graph", &row)?));
        for (at, row) in components {
            let member = names.member(*at).ok_or_else(|| no_name(at))?;
            let value = values::to_bytes("a component", &ComponentRow(*row))?;
            changes.push(put(keys::of_member(keys::COMPONENT, member), value));
            // C9: the epoch that a component with this id left with is not lost: what this one
            // counts after is at least that.
            let key = keys::of_member(keys::EPOCH, member);
            changes.push(match names.epochs_after.get(at) {
                Some(after) => put(key, values::to_bytes("an epoch", &EpochRow::After(*after))?),
                None => delete(key),
            });
        }
        for (connection, row) in readings {
            let input = names.input(*connection);
            let input = input.ok_or_else(|| no_name(connection))?;
            let value = values::to_bytes("a position", &ReadingRow(*row))?;
            changes.push(put(keys::of_input(&input), value));
        }
        for change in buffers {
            let buffer = names.buffer(change.port);
            let buffer = buffer.ok_or_else(|| no_name(change.port))?;
            self.changes_buffer(&mut changes, buffer, change)?;
        }
        if let Some(part) = part {
            let member = names.member(part.component);
            let member = member.ok_or_else(|| no_name(part.component))?;
            let row = PartRow {
                epoch: part.epoch,
                step: part.step,
                value: &part.value,
            };
            let value = values::to_bytes("the part of a component", &row)?;
            changes.push(put(keys::of_member(keys::PART, member), value));
        }
        Ok(GraphWrite {
            number,
            session: None,
            changes,
        })
    }

    /// LG3: a component left the definition, or begins again in the first write of a process with
    /// other ports. Of what was there only the epoch stays (C9).
    fn drops(
        &mut self,
        changes: &mut Vec<LogChange>,
        member: &Member,
        epoch: u64,
    ) -> Result<(), FormError> {
        self.held.retain(|buffer, _| buffer.member != *member);
        for row in [keys::BUFFER, keys::RECORD] {
            changes.push(delete_all(keys::of_member(row, member)));
        }
        for row in [keys::COMPONENT, keys::PART] {
            changes.push(delete(keys::of_member(row, member)));
        }
        let value = values::to_bytes("an epoch", &EpochRow::Last(epoch))?;
        changes.push(put(keys::of_member(keys::EPOCH, member), value));
        // The sender of its notices has no state and no index.
        if !member.is_for_notices {
            changes.push(LogChange::Erase(member.component.clone()));
        }
        Ok(())
    }

    fn changes_buffer(
        &mut self,
        changes: &mut Vec<LogChange>,
        buffer: BufferOf,
        change: &flow::BufferWrite<Stored>,
    ) -> Result<(), FormError> {
        let flow::BufferWrite {
            port: _,
            begins_again,
            size,
            base,
            records,
        } = change;
        let mut held = self.held.remove(&buffer);
        if *begins_again {
            held = None;
            changes.push(delete_all(keys::of_buffer(keys::RECORD, &buffer)));
        }
        if let Some(held) = &mut held {
            for number in held.first..=held.last.min(*base) {
                changes.push(delete(keys::of_record(&buffer, held.epoch, number)));
            }
            held.first = held.first.max(base.saturating_add(1));
        }
        let row = BufferRow {
            size: *size,
            base: *base,
        };
        let value = values::to_bytes("a buffer", &row)?;
        changes.push(put(keys::of_buffer(keys::BUFFER, &buffer), value));
        for record in records.iter().filter(|record| record.number > *base) {
            let key = keys::of_record(&buffer, record.epoch, record.number);
            changes.push(put(key, values::record_to_bytes(record)?));
            held = held_with(held, record);
        }
        if let Some(held) = held.filter(|held| held.first <= held.last) {
            self.held.insert(buffer, held);
        }
        Ok(())
    }
}

/// The store has one more record at the end of the buffer.
fn held_with(held: Option<Held>, record: &Record<Stored>) -> Option<Held> {
    let held = held.filter(|held| held.first <= held.last);
    Some(Held {
        epoch: record.epoch,
        first: held.map_or(record.number, |held| held.first),
        last: record.number,
    })
}

fn put(key: Vec<u8>, value: Vec<u8>) -> LogChange {
    let part = LogPart::Flow;
    LogChange::Put { part, key, value }
}

fn delete(key: Vec<u8>) -> LogChange {
    let part = LogPart::Flow;
    LogChange::Delete { part, key }
}

fn delete_all(prefix: Vec<u8>) -> LogChange {
    let part = LogPart::Flow;
    LogChange::DeletePrefix { part, prefix }
}

/// What the store has of one component.
#[derive(Clone, Default)]
pub(crate) struct ComponentRows {
    pub(crate) state: Option<StoredComponent>,
    /// C9: its epoch in the flow, when it left the definition.
    pub(crate) epoch: Option<u64>,
    /// C9: the count after which its epochs begin, while it is in the definition.
    pub(crate) epochs_after: u64,
    /// By the names of its OUT ports.
    pub(crate) buffers: BTreeMap<String, Buffer<Stored>>,
    /// The caller's part, with the epoch and the step that it is of.
    pub(crate) part: Option<(u64, u64, CallersPart)>,
}

/// All that the store has of the flow, by the lasting names (L4).
#[derive(Clone, Default)]
pub(crate) struct StoredGraph {
    /// The Graph Time and the epochs. None: the store has no write.
    graph: Option<(u64, StoredEpochs)>,
    pub(crate) components: BTreeMap<Member, ComponentRows>,
    pub(crate) inputs: BTreeMap<InputOf, StoredReading>,
}

/// The graph as the store has it, in the places of this process.
pub(crate) struct Placed {
    /// What the flow begins with.
    pub(crate) stored: flow::Stored<Stored, CallersPart>,
    /// None: the store has no write.
    pub(crate) epochs: Option<StoredEpochs>,
    /// C9: the count after which the epochs of a component begin, when it is not 0.
    pub(crate) epochs_after: BTreeMap<Place, u64>,
    /// What the names lack: after [`StoredGraph::names_the_rest`] only an epoch of a component
    /// that is in no graph.
    #[cfg(test)]
    left_components: BTreeMap<Member, ComponentRows>,
    /// Makes the writes that come after those that the store has.
    pub(crate) form: StoredForm,
}

impl StoredGraph {
    /// Reads all rows of [`LogPart::Flow`], in the order of their keys, as a scan gives them.
    pub(crate) fn read(
        rows: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<Self, FormError> {
        let mut graph = Self::default();
        for (key, value) in rows {
            graph.reads(key, &value)?;
        }
        let is_empty = graph.components.is_empty() && graph.inputs.is_empty();
        if graph.graph.is_none() && !is_empty {
            return Err(FormError::Damaged {
                row: "a graph",
                why: "it has rows and no Graph Time".to_owned(),
            });
        }
        Ok(graph)
    }

    fn reads(&mut self, key: Vec<u8>, value: &[u8]) -> Result<(), FormError> {
        let Some(parts) = keys::read(&key) else {
            return Err(FormError::UnknownKey(key));
        };
        match parts {
            Key::Graph => {
                let row: GraphRow = values::from_bytes("the graph", value)?;
                self.graph = Some((row.graph_time, row.epochs));
            }
            Key::Component(member) => {
                let ComponentRow(row) = values::from_bytes("a component", value)?;
                self.of(member).state = Some(row);
            }
            Key::Epoch(member) => {
                let rows = self.of(member);
                match values::from_bytes("an epoch", value)? {
                    EpochRow::Last(epoch) => rows.epoch = Some(epoch),
                    EpochRow::After(count) => rows.epochs_after = count,
                }
            }
            Key::Buffer(BufferOf { member, port }) => {
                let BufferRow { size, base } = values::from_bytes("a buffer", value)?;
                let records = VecDeque::new();
                let buffer = Buffer {
                    records,
                    size,
                    base,
                };
                self.of(member).buffers.insert(port, buffer);
            }
            Key::Record(BufferOf { member, port }, epoch, number) => {
                let record = values::record_from_bytes((epoch, number), value)?;
                let buffer = self.of(member).buffers.get_mut(&port);
                let records = buffer.map(|buffer| (buffer.base, &mut buffer.records));
                match records {
                    Some((base, records)) if comes_next(base, records.back(), &record) => {
                        records.push_back(record);
                    }
                    _ => {
                        let why =
                            format!("the record {epoch}/{number} of `{port}` is not the next");
                        return Err(FormError::Damaged {
                            row: "a buffer",
                            why,
                        });
                    }
                }
            }
            Key::Reading(input) => {
                let ReadingRow(row) = values::from_bytes("a position", value)?;
                self.inputs.insert(input, row);
            }
            Key::Part(member) => {
                let row: PartRow<'_> = values::from_bytes("the part of a component", value)?;
                self.of(member).part = Some((row.epoch, row.step, row.value.to_vec()));
            }
        }
        Ok(())
    }

    /// C8: the Graph Time that the store has: the latest one that the runner had told when the
    /// line took the last write, or the count of the flow when that was ahead of the clock. A
    /// time that was told after that write is not here.
    pub(crate) fn graph_time(&self) -> GraphTime {
        let graph_time = self.graph.map_or(0, |(graph_time, _)| graph_time);
        GraphTime::from_millis(graph_time)
    }

    /// Names what the store has and `names` lack, so that the first write of the flow can take
    /// it away (LG3, LG5): a component that left, at the next free places; an OUT port that
    /// went, after those that the component has now; and the inputs of both. A component of
    /// which only the epoch is left needs no name.
    pub(crate) fn names_the_rest(&self, names: &mut Names) {
        let places = names.components.iter();
        let places = places.map(|(at, (member, _))| (member.clone(), *at));
        let mut places: BTreeMap<_, _> = places.collect();
        let mut next = names.components.keys().next_back().map_or(0, |at| at.0 + 1);
        for (member, rows) in &self.components {
            let at = match places.get(member) {
                Some(at) => *at,
                None if rows.state.is_some() => {
                    let at = Place(next);
                    next += 1;
                    places.insert(member.clone(), at);
                    names.name_component(at, member.clone(), Vec::new());
                    at
                }
                None => continue,
            };
            if let Some((_, ports)) = names.components.get_mut(&at) {
                let gone = rows.buffers.keys().filter(|port| !ports.contains(port));
                let gone: Vec<_> = gone.cloned().collect();
                ports.extend(gone);
            }
        }
        for input in self.inputs.keys() {
            let reader = places.get(&input.reader);
            let sender = places.get(&input.from.member);
            let (Some(reader), Some(sender)) = (reader, sender) else {
                continue;
            };
            let ports = names.components.get(sender);
            let port = ports.and_then(|(_, it)| it.iter().position(|it| *it == input.from.port));
            let Some(port) = port else {
                continue;
            };
            let component = *sender;
            let connection = Connection {
                from: PortId { component, port },
                reader: *reader,
            };
            // With another IN port it is another input.
            let named = names.inputs.entry(connection);
            named.or_insert_with(|| input.port.clone());
        }
    }

    /// What the store has of a component of the graph, or of the sender of its notices. None:
    /// nothing, or only the epoch that it left with.
    pub(crate) fn of_a_component(
        &self,
        component: &ComponentId,
        is_for_notices: bool,
    ) -> Option<&ComponentRows> {
        let member = Member {
            component: component.clone(),
            is_for_notices,
        };
        let rows = self.components.get(&member);
        rows.filter(|rows| rows.state.is_some())
    }

    /// The store has a position for this input, with the same four names.
    pub(crate) fn has_input(&self, input: &Input) -> bool {
        let member = |component: &ComponentId| Member {
            component: component.clone(),
            is_for_notices: false,
        };
        self.inputs.contains_key(&InputOf {
            reader: member(&input.reader),
            port: input.in_port.clone(),
            from: BufferOf {
                member: member(&input.sender),
                port: input.out_port.clone(),
            },
        })
    }

    fn of(&mut self, member: Member) -> &mut ComponentRows {
        self.components.entry(member).or_default()
    }

    /// Gives each row the place that its component, its port or its input has in `names`.
    pub(crate) fn placed(mut self, names: &Arc<Names>) -> Result<Placed, FormError> {
        let held = self.held();
        let mut stored = flow::Stored::default();
        let mut has_a_place = BTreeSet::new();
        let mut epochs_after = BTreeMap::new();
        for (at, (member, ports)) in &names.components {
            if !has_a_place.insert(member) {
                return Err(FormError::TwoPlaces(member.clone()));
            }
            let Some(mut rows) = self.components.remove(member) else {
                continue;
            };
            let component = *at;
            if rows.epochs_after > 0 {
                epochs_after.insert(component, rows.epochs_after);
            }
            stored
                .components
                .extend(rows.state.map(|row| (component, row)));
            stored.epochs.extend(rows.epoch.map(|row| (component, row)));
            let part = rows.part.take().map(|(epoch, step, value)| flow::Part {
                component,
                epoch,
                step,
                value,
            });
            stored.parts.extend(part.map(|part| (component, part)));
            for (port, name) in ports.iter().enumerate() {
                let buffer = rows.buffers.remove(name);
                let port = PortId { component, port };
                stored.buffers.extend(buffer.map(|buffer| (port, buffer)));
            }
            if !rows.buffers.is_empty() {
                let buffers = rows.buffers;
                let left = ComponentRows {
                    buffers,
                    ..ComponentRows::default()
                };
                self.components.insert(member.clone(), left);
            }
        }
        for connection in names.inputs.keys() {
            let input = names.input(*connection);
            let input = input.ok_or_else(|| no_name(connection))?;
            let row = self.inputs.remove(&input);
            stored.readings.extend(row.map(|row| (*connection, row)));
        }
        let epochs = self.graph.map(|(graph_time, epochs)| {
            (stored.begun, stored.graph_time) = (true, graph_time);
            epochs
        });
        Ok(Placed {
            stored,
            epochs,
            epochs_after,
            #[cfg(test)]
            left_components: self.components,
            form: StoredForm {
                names: names.clone(),
                held,
                strays: self.inputs.into_keys().collect(),
            },
        })
    }

    fn held(&self) -> BTreeMap<BufferOf, Held> {
        let buffers = self.components.iter().flat_map(|(member, rows)| {
            let buffers = rows.buffers.iter();
            buffers.map(move |(port, buffer)| (member, port, &buffer.records))
        });
        let held = buffers.filter_map(|(member, port, records)| {
            let buffer = BufferOf {
                member: member.clone(),
                port: port.clone(),
            };
            let (first, last) = (records.front()?, records.back()?);
            Some((
                buffer,
                Held {
                    epoch: first.epoch,
                    first: first.number,
                    last: last.number,
                },
            ))
        });
        held.collect()
    }
}

/// A buffer has every record after its base, and all are of one epoch.
fn comes_next(base: u64, last: Option<&Record<Stored>>, record: &Record<Stored>) -> bool {
    let before = last.map_or(base, |last| last.number);
    before.checked_add(1) == Some(record.number)
        && last.is_none_or(|last| last.epoch == record.epoch)
}

#[cfg(test)]
mod tests;
