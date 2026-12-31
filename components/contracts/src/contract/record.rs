// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt, sync::Arc};

use drasi_core_types::ComponentId;

use super::{Change, Schema, SourceTime};

/// The id of a record: the port and the number of each record on the way back
/// to the change of the source (Rule C9). It is the same when the record comes
/// again. It is shown as its last link, which no other record has.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecordId(Arc<Link>);

#[derive(Debug, PartialEq, Eq, Hash)]
struct Link {
    component: ComponentId,
    port: String,
    position: Position,
    cause: Option<RecordId>,
}

impl RecordId {
    pub(super) fn new(
        component: ComponentId,
        port: String,
        position: Position,
        cause: Option<RecordId>,
    ) -> Self {
        Self(Arc::new(Link {
            component,
            port,
            position,
            cause,
        }))
    }

    /// The component that sent the record.
    pub fn component(&self) -> &ComponentId {
        &self.0.component
    }

    /// The OUT port that the record was pushed to.
    pub fn port(&self) -> &str {
        &self.0.port
    }

    /// The place of the record in the numbers of its port.
    pub fn position(&self) -> Position {
        self.0.position
    }

    /// The id of the record that caused this one. A record of a source has
    /// none.
    pub fn cause(&self) -> Option<&RecordId> {
        self.0.cause.as_ref()
    }
}

impl fmt::Display for RecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Link {
            component,
            port,
            position,
            ..
        } = &*self.0;
        write!(
            f,
            "{component}/{port}/{}/{}",
            position.epoch(),
            position.number()
        )
    }
}

/// A place in the buffer of an OUT port: the epoch, which begins anew when the
/// component begins its output again, and the number in it (Rules C9, A6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    pub(super) epoch: u64,
    pub(super) number: u64,
}

impl Position {
    /// The epoch.
    pub const fn epoch(self) -> u64 {
        self.epoch
    }

    /// The number in the epoch.
    pub const fn number(self) -> u64 {
        self.number
    }
}

/// One or more changes that have one cause, as a component reads them. A clone
/// shares the changes. Two records are equal when everything in them is, the
/// id too.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub(super) id: RecordId,
    pub(super) port: Arc<str>,
    pub(super) changes: Arc<[Change]>,
    pub(super) source_time: SourceTime,
    /// The schema of the OUT port that sent it, shared by all its records.
    pub(super) schema: Option<Arc<Vec<Schema>>>,
    pub(super) late: bool,
    pub(super) starting_data: bool,
    pub(super) notice: bool,
}

impl Record {
    /// The changes, in order. Each one has a time ([`Change::time`]).
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// The port that the record came through. A notice comes through a port of
    /// [`super::Ports::notice`], and an input of the definition can have the same name:
    /// [`Record::is_notice`] says which of the two it is.
    pub fn port(&self) -> &str {
        &self.port
    }

    /// What the OUT port carries that the record came from, as its sender says it
    /// (Rule C3): one form for each label. It is empty when the sender does not say,
    /// and for a notice.
    pub fn schema(&self) -> &[Schema] {
        self.schema.as_deref().map_or(&[], Vec::as_slice)
    }

    /// The label of the rows in the record, which their sender names in the schema
    /// of its OUT port. None when the sender names none.
    pub fn row_label(&self) -> Option<&str> {
        self.schema().iter().find_map(|schema| match schema {
            Schema::Row(row) => Some(row.label.as_str()),
            _ => None,
        })
    }

    /// The id, which is the same when the record comes again (Rule C9). It comes
    /// again when the graph did not take the result of its step, also when the step
    /// itself succeeded. An effect outside the graph that must not happen twice needs
    /// a key that the outside system checks, and this id is that key.
    ///
    /// The graph also makes the id of a record of starting data. It is made of the
    /// reader, its IN port, the number of the load and a count of the records in
    /// that load, and it has no cause. So another load gives other ids.
    pub fn id(&self) -> &RecordId {
        &self.id
    }

    /// The Source Time (Rule C8). All records of one step have one, on every port: the
    /// Source Time of the record that the step was for, also when a change names another
    /// time. A push of a source has the time of its first change. A notice has the time
    /// at which it was due.
    ///
    /// Each change has a time of its own too ([`Change::time`]): the one that its sender
    /// named. One that names none gets the Graph Time of the push from a source, the
    /// Source Time of the record from a step, and in starting data the time 0, so that a
    /// new record always updates it (Rule B2). It never gets the time of the change beside
    /// it.
    pub fn source_time(&self) -> SourceTime {
        self.source_time
    }

    /// Returns whether the record came after its place in the time order had
    /// passed (Rule C5).
    pub fn is_late(&self) -> bool {
        self.late
    }

    /// Returns whether the record is a part of what the component starts with
    /// (Rules B2, B3). What its step pushes is dropped.
    pub fn is_starting_data(&self) -> bool {
        self.starting_data
    }

    /// Returns whether the record is a notice that the component asked for with
    /// [`super::Step::notify_at`] (Rule C10).
    pub fn is_notice(&self) -> bool {
        self.notice
    }
}
