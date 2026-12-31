// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    fmt,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::{stream::BoxStream, Stream, StreamExt};

use super::{Change, Result};

/// A stream of changes that an author gives to the graph. The graph may drop
/// it before its end.
pub struct ChangeStream(BoxStream<'static, Result<Change>>);

impl ChangeStream {
    /// The changes of `stream`, in order.
    pub fn from(stream: impl Stream<Item = Result<Change>> + Send + 'static) -> Self {
        Self(stream.boxed())
    }

    /// The changes of a list, in order.
    pub fn of(changes: impl IntoIterator<Item = Change, IntoIter: Send + 'static>) -> Self {
        Self::from(futures_util::stream::iter(changes).map(Ok))
    }

    /// No changes.
    pub fn empty() -> Self {
        Self::of([])
    }
}

impl Stream for ChangeStream {
    type Item = Result<Change>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_next_unpin(context)
    }
}

impl fmt::Debug for ChangeStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChangeStream")
    }
}

/// The present state of a component, for a reader that starts from it
/// (Rule B2).
#[derive(Debug)]
pub struct Present {
    changes: ChangeStream,
    log_position: Option<u64>,
}

impl Present {
    /// The state at the moment when `present_state` was called, for a state
    /// that the graph keeps for the component. The graph knows the place in the
    /// buffer that goes with it (Rule B4).
    ///
    /// A source that reads an outside system must use [`Present::as_of`]:
    /// without it a change can arrive twice or not at all.
    pub fn from(stream: impl Stream<Item = Result<Change>> + Send + 'static) -> Self {
        Self {
            changes: ChangeStream::from(stream),
            log_position: None,
        }
    }

    /// As [`Present::from`], from a list. It is for a state that the graph keeps
    /// for the component. A source that reads an outside system must use
    /// [`Present::as_of`]: without it a change can arrive twice or not at all.
    pub fn of(changes: impl IntoIterator<Item = Change, IntoIter: Send + 'static>) -> Self {
        Self::from(ChangeStream::of(changes))
    }

    /// The state of an outside system as it is at `position` in the log of that
    /// system (Rule B4): `Present::from(rows).as_of(position)`.
    ///
    /// The position is one number that never goes down. The source says it here, and
    /// on every push with [`super::Push::as_of`]. The graph does the rest:
    ///
    /// - When it calls `present_state`, it first puts the reader at the end of the
    ///   buffer. From then on no record leaves because the other readers have
    ///   passed it. A push at a full buffer still drops the oldest record (Rule
    ///   S3).
    /// - When it has the position, it lets the reader skip every record of this
    ///   source at or before it, also a record that is pushed later. The reader
    ///   gets the state, and then exactly the changes after it.
    /// - If a record after the position has already left the buffer, the start ends
    ///   in error, and a person starts the reader again.
    #[must_use]
    pub fn as_of(mut self, position: u64) -> Self {
        self.log_position = Some(position);
        self
    }

    /// No state: the reader starts empty.
    pub fn empty() -> Self {
        Self::of([])
    }

    pub(super) fn into_parts(self) -> (Option<u64>, ChangeStream) {
        (self.log_position, self.changes)
    }
}

/// What the graph asks a bootstrap provider for (Rule B3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRequest {
    /// The IN port of the reader that the changes are for.
    pub port: String,
    /// The labels that the port asked for. None means every label.
    pub labels: Vec<String>,
}

impl StartRequest {
    /// Returns whether the port wants items with this label.
    pub fn wants(&self, label: &str) -> bool {
        self.labels.is_empty() || self.labels.iter().any(|wanted| wanted == label)
    }
}
