// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The rows of a component beside those of the flow: its state, its notices, what a source said
//! of the log that it reads, what a reader knows of the logs of its senders, and the record that
//! the controller keeps with all that. They are in [`LogPart::Component`], under the id of the
//! component.
//!
//! | The first byte | The parts after it | The value |
//! |---|---|---|
//! | 0 | map, key | the bytes that the component wrote |
//! | 1 | port for notices, key | when the notice is due (C10) |
//! | 2 | OUT port | the positions in the log of the source (B4) |
//! | 3 | IN port | the position in the log of the sender that the starting data has (B4) |
//! | 4 | IN port | nothing: the component is in error for this input, and the flow has no row that says so (G9) |
//! | 5 | no name | the record of the controller ([`Runner::built`](crate::Runner::built)), as it gave it |
//!
//! A map and a port are the length of the name in 4 bytes, and the name. A key is the rest.
//!
//! **Why the notices are here** and not in the part that the caller has in a write of the flow
//! ([`CallersPart`](super::CallersPart)): that part belongs to the component whose action the
//! write is, and a notice is sent by an action of the hidden sender. It is one value too, so
//! each step would write the whole list. Here a notice is one row, and it comes and goes alone.
//!
//! **No row of an earlier epoch comes back.** The write in which a component begins again or
//! leaves has [`LogChange::Erase`], which takes away every row here and every index. So all that
//! the store has here belongs to the epoch that the flow has there.
//!
//! **The record says whose data this is**, so it is in the write in which the component begins,
//! and never in one that only erases: after a crash between the two the component has no data, and
//! its next object must not take that for data of its own.

use std::{collections::BTreeMap, sync::Arc};

use drasi_contracts::contract::{ComponentId, GraphTime};
use drasi_core_types::interface::{GraphWrite, LogChange, LogPart};

use super::{
    keys::{self, Parts},
    values, FormError,
};
use crate::{world::PortLog, StateWrites};

const STATE: u8 = 0;
const NOTICE: u8 = 1;
const PORT_LOG: u8 = 2;
const HAS_UP_TO: u8 = 3;
const IN_ERROR: u8 = 4;
const MADE_WITH: u8 = 5;

/// The notices that steps ask for and withdraw.
type Notices = BTreeMap<(String, String), Option<GraphTime>>;

fn adds<T>(
    all: &mut BTreeMap<(String, String), Option<T>>,
    new: BTreeMap<(String, String), Option<T>>,
) {
    for (place, value) in new {
        match value {
            Some(_) => all.insert(place, value),
            None => all.remove(&place),
        };
    }
}

/// What one action changed in the data of one component.
pub(crate) struct ComponentData {
    component: ComponentId,
    /// All that the store had of it goes first.
    pub(crate) is_erased: bool,
    pub(crate) state: StateWrites,
    /// By port and key, with the time at which each is due. None: it is not in the list any more.
    pub(crate) notices: Notices,
    /// By OUT port.
    pub(crate) logs: Vec<(String, PortLog)>,
    /// By IN port.
    pub(crate) has_up_to: Vec<(Arc<str>, u64)>,
    /// By IN port, and whether the component is in error for it.
    pub(crate) in_error: Vec<(Arc<str>, bool)>,
    pub(crate) record: Option<Arc<[u8]>>,
    /// The only rows here of **another** component: the end of a load says what the log of a
    /// sender has, for an OUT port, because the sender said it with the data of this load (B4).
    /// It is true from the moment in which the load counts, so both are in one write.
    pub(crate) logs_of_senders: Vec<(ComponentId, String, PortLog)>,
}

impl ComponentData {
    pub(crate) fn of(component: ComponentId) -> Self {
        Self {
            component,
            is_erased: false,
            state: BTreeMap::new(),
            notices: BTreeMap::new(),
            logs: Vec::new(),
            has_up_to: Vec::new(),
            in_error: Vec::new(),
            record: None,
            logs_of_senders: Vec::new(),
        }
    }

    /// A step of a load, which begins with nothing: a value that is removed leaves no row.
    pub(crate) fn adds_a_step(&mut self, state: StateWrites, notices: Notices) {
        adds(&mut self.state, state);
        adds(&mut self.notices, notices);
    }

    pub(crate) fn is_empty(&self) -> bool {
        let Self {
            component: _,
            is_erased,
            state,
            notices,
            logs,
            has_up_to,
            in_error,
            record,
            logs_of_senders,
        } = self;
        !is_erased
            && state.is_empty()
            && notices.is_empty()
            && logs.is_empty()
            && has_up_to.is_empty()
            && in_error.is_empty()
            && record.is_none()
            && logs_of_senders.is_empty()
    }

    /// Puts all of it into the write, after what is there. `has_a_session`: the component has an
    /// open session, and the write ends it.
    pub(crate) fn write(
        self,
        has_a_session: bool,
        write: &mut GraphWrite,
    ) -> Result<(), FormError> {
        let changes = &mut write.changes;
        if self.is_erased {
            changes.push(LogChange::Erase(self.component.clone()));
        }
        let part = LogPart::Component(self.component.clone());
        let mut puts = |key, value| {
            let part = part.clone();
            changes.push(match value {
                Some(value) => LogChange::Put { part, key, value },
                None => LogChange::Delete { part, key },
            });
        };
        for ((map, key), value) in self.state {
            puts(key_of(STATE, &map, &key), value);
        }
        for ((port, key), due) in self.notices {
            let value = due.map(|due| values::to_bytes("a notice", &due.as_millis()));
            puts(key_of(NOTICE, &port, &key), value.transpose()?);
        }
        for (port, log) in self.logs {
            let value = values::to_bytes("the log of a source", &log)?;
            puts(key_of(PORT_LOG, &port, ""), Some(value));
        }
        for (port, position) in self.has_up_to {
            let value = values::to_bytes("the position of starting data", &position)?;
            puts(key_of(HAS_UP_TO, &port, ""), Some(value));
        }
        for (port, is_in_error) in self.in_error {
            puts(key_of(IN_ERROR, &port, ""), is_in_error.then(Vec::new));
        }
        if let Some(record) = self.record {
            puts(key_of(MADE_WITH, "", ""), Some(record.to_vec()));
        }
        for (sender, port, log) in self.logs_of_senders {
            let value = values::to_bytes("the log of a source", &log)?;
            changes.push(LogChange::Put {
                part: LogPart::Component(sender),
                key: key_of(PORT_LOG, &port, ""),
                value,
            });
        }
        write.session = has_a_session.then_some(self.component);
        Ok(())
    }
}

/// All that the store has of one component beside the rows of the flow (L4). All of it is of the
/// epoch that the flow has there.
#[derive(Default)]
pub(crate) struct StoredData {
    pub(crate) state: StateWrites,
    /// By port and key.
    pub(crate) notices: BTreeMap<(String, String), GraphTime>,
    /// By OUT port.
    pub(crate) logs: BTreeMap<String, PortLog>,
    /// By IN port.
    pub(crate) has_up_to: BTreeMap<String, u64>,
    /// By IN port.
    pub(crate) in_error: Vec<String>,
    pub(crate) record: Option<Arc<[u8]>>,
}

impl StoredData {
    /// Reads all rows of [`LogPart::Component`].
    pub(crate) fn read(
        rows: impl IntoIterator<Item = (Vec<u8>, Vec<u8>)>,
    ) -> Result<Self, FormError> {
        let mut data = Self::default();
        for (key, value) in rows {
            let Some((row, name, rest)) = read_key(&key) else {
                return Err(FormError::UnknownKey(key));
            };
            match (row, rest.is_empty()) {
                (STATE, _) => {
                    data.state.insert((name, rest), Some(value));
                }
                (NOTICE, _) => {
                    let due = values::from_bytes("a notice", &value)?;
                    let due = GraphTime::from_millis(due);
                    data.notices.insert((name, rest), due);
                }
                (PORT_LOG, true) => {
                    let log = values::from_bytes("the log of a source", &value)?;
                    data.logs.insert(name, log);
                }
                (HAS_UP_TO, true) => {
                    let position = values::from_bytes("the position of starting data", &value)?;
                    data.has_up_to.insert(name, position);
                }
                (IN_ERROR, true) => data.in_error.push(name),
                (MADE_WITH, true) if name.is_empty() => data.record = Some(value.into()),
                _ => return Err(FormError::UnknownKey(key)),
            }
        }
        Ok(data)
    }
}

/// The other way of [`key_of`].
fn read_key(key: &[u8]) -> Option<(u8, String, String)> {
    let mut parts = Parts(key);
    let [row] = parts.take()?;
    let name = parts.port()?;
    let rest = std::str::from_utf8(parts.0).ok()?;
    Some((row, name, rest.to_owned()))
}

fn key_of(row: u8, name: &str, key: &str) -> Vec<u8> {
    let mut bytes = vec![row];
    keys::put_port(&mut bytes, name);
    bytes.extend_from_slice(key.as_bytes());
    bytes
}
