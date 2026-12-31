// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use async_trait::async_trait;

use super::{IndexError, IndexSet, StorageDurability};
use crate::ComponentId;

/// A state store that can keep a logged graph: all of its data, in one line of
/// writes.
///
/// The shared conformance tests (`shared_tests::graph_log`) check the contract of
/// this trait and of [`GraphLog`] for every store.
#[async_trait]
pub trait GraphLogStore: Send + Sync {
    /// Opens the log of one graph. A graph that the store does not know has an
    /// empty log.
    ///
    /// A log has one owner. It is open until the [`GraphLog`] and every
    /// [`IndexSet`] that it gave are dropped, and until the store has ended each
    /// call whose future was dropped. So a log that is dropped without
    /// [`GraphLog::close`] can be opened again at once when no such call is left. A
    /// caller that dropped the future of a call waits for `close` first.
    ///
    /// # Errors
    ///
    /// Returns [`GraphLogError::AlreadyOpen`] while the log is open in this
    /// process, and in another process where the store can know that.
    async fn open_log(&self, graph_id: &str) -> Result<Arc<dyn GraphLog>, GraphLogError>;
}

/// The open log of one logged graph.
///
/// It has a part for the flow of the graph, and for each component a part for its
/// bytes and its indexes. It knows nothing of what the keys and the values mean.
///
/// # The writes
///
/// Each step of the graph is one [`GraphWrite`] with a number. The first one has
/// the number 1, and the numbers go on when the log is opened again. The log has
/// the first n writes, for some n, and each of them whole.
///
/// A write has two moments:
///
/// 1. It is applied when [`write`](Self::write) returns. Every later read sees it,
///    and the next write can be given.
/// 2. The store has it when [`stored_through`](Self::stored_through) has reached
///    its number. In a store that syncs each write both are one moment. In another
///    store one sync can cover several writes.
///
/// The store only tells how far it is. The caller counts how far the graph is
/// ahead of it.
///
/// What a write survives that the store has is the word of the store
/// ([`durability`](Self::durability)), and no rule of the graph.
///
/// # When a write fails
///
/// After [`GraphLogError::NotApplied`] and [`GraphLogError::Unknown`] the log takes
/// no more writes, and [`GraphLogError::Closed`] says why. The caller drops the log
/// and opens it again to learn what the store has.
///
/// # When the caller stops waiting
///
/// The future of each call can be dropped at any time. A write whose future is
/// dropped is applied whole or not at all. Every later call waits until it is
/// decided. When the write is given again, it is applied, or
/// [`GraphLogError::OutOfOrder`] says that the log has it. Until then its session
/// can only be rolled back or given with the same write again.
///
/// No call blocks the thread of the runtime, and none needs a runtime with more
/// than one thread.
#[async_trait]
pub trait GraphLog: Send + Sync {
    /// Which failures a write survives when the store has it. The store states it.
    fn durability(&self) -> StorageDurability;

    /// The number of the last write that the store has: it has this one and every
    /// one before it. It never goes back. Just after the opening it is the number
    /// of the last write in the log, and 0 for an empty log.
    fn stored_through(&self) -> u64;

    /// Waits until the store has the write with this number, and returns
    /// [`stored_through`](Self::stored_through), which can be higher.
    ///
    /// A store may do its sync in this call. So a write that nobody waits for can
    /// stay applied and not stored.
    ///
    /// # Errors
    ///
    /// Returns [`GraphLogError::NotWritten`] for a write that is not applied, and
    /// [`GraphLogError::Unknown`] when the sync fails. A write that the store has
    /// is never an error, also after a failure.
    async fn stored(&self, number: u64) -> Result<u64, GraphLogError>;

    /// Applies all of one step, or nothing of it: what the open session of
    /// [`GraphWrite::session`] wrote to the indexes, and then
    /// [`GraphWrite::changes`] in their order. It ends that session.
    ///
    /// Two components can have open sessions at once. Their writes are applied in
    /// the order of the numbers.
    ///
    /// # Errors
    ///
    /// Returns a refusal ([`GraphLogError::is_refusal`]) for a write that the log
    /// did not try. The log and every session stay as they were. Returns
    /// [`GraphLogError::NotApplied`] or [`GraphLogError::Unknown`] when the store
    /// failed.
    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError>;

    /// Reads one value, with every applied write in it. The bytes that a step
    /// writes come with its write, so no read sees them before that.
    ///
    /// Two calls promise no single moment: a write can be applied between them.
    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError>;

    /// Reads a page of the keys that begin with `prefix`, in the order of their
    /// bytes, from the first key after `after`.
    ///
    /// A page has `limit` entries at most and can have fewer. Only an empty page is
    /// the end. A `limit` of 0 is read as 1.
    ///
    /// A page has every applied write in it. Two calls promise no single moment: a
    /// write can be applied between two pages.
    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, GraphLogError>;

    /// The indexes of one component, with its archive. Each call for a component
    /// gives the same indexes and the same session.
    ///
    /// # The session
    ///
    /// A step is an open session of
    /// [`session_control`](IndexSet::session_control):
    ///
    /// - During the step every read of every index sees what the step wrote.
    /// - An index changes only in a session. A change outside one is an error,
    ///   because no write would have it. The joins
    ///   ([`ElementIndex::set_joins`](super::ElementIndex::set_joins)) are a setting
    ///   and no data, so they need no session.
    /// - Only [`write`](Self::write) commits a session. `commit` closes a nested
    ///   `begin`, and is an error for the outermost one.
    /// - `rollback` undoes the whole step. It does nothing after the write that
    ///   ended the session, so a [`SessionGuard`](super::SessionGuard) can be
    ///   dropped after the write.
    /// - `begin` waits for what a step that was cut still does in the store. That
    ///   has no effect on the new session.
    ///   The caller does not drop the future of `begin` itself: nobody would end the
    ///   session that it can leave open.
    async fn indexes(&self, component: &ComponentId) -> Result<IndexSet, GraphLogError>;

    /// Ends the use of the log: waits for each call whose future was dropped, and
    /// rolls back every open session. Every later read, write and session is
    /// refused with [`GraphLogError::Closed`]. It can be called again.
    async fn close(&self) -> Result<(), GraphLogError>;
}

/// One of the parts of a log that have keys and values. No two parts share a key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogPart {
    /// The flow of the graph.
    Flow,
    /// The bytes of one component.
    Component(ComponentId),
}

/// One step of a logged graph, as the store gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphWrite {
    /// Its place in the line: one more than the write before it.
    pub number: u64,
    /// The component whose open session is a part of the step.
    pub session: Option<ComponentId>,
    /// The other changes. A later one sees what an earlier one did.
    pub changes: Vec<LogChange>,
}

/// One change in a [`GraphWrite`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogChange {
    /// Sets the value of a key.
    Put {
        /// Where the key is.
        part: LogPart,
        /// The key.
        key: Vec<u8>,
        /// The value.
        value: Vec<u8>,
    },
    /// Removes a key. A key that is not there is no error.
    Delete {
        /// Where the key is.
        part: LogPart,
        /// The key.
        key: Vec<u8>,
    },
    /// Removes every key that begins with these bytes. No bytes: every key of the
    /// part.
    DeletePrefix {
        /// Where the keys are.
        part: LogPart,
        /// The first bytes of the keys.
        prefix: Vec<u8>,
    },
    /// Removes all that the log has of a component: its bytes, its indexes and its
    /// archive. The indexes that [`GraphLog::indexes`] gave stay in use and are
    /// empty.
    ///
    /// Only the session of the write itself may be open for this component. What
    /// that session wrote is removed too.
    Erase(ComponentId),
}

/// Why a log did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum GraphLogError {
    /// The log of this graph has an owner.
    #[error("the log of the graph '{0}' is open already")]
    AlreadyOpen(String),
    /// A refusal: it is not the turn of this write.
    #[error("write {given} is not the next write of the log: that is write {next}")]
    OutOfOrder {
        /// The number of the write that was given.
        given: u64,
        /// The number of the write that the log takes next.
        next: u64,
    },
    /// A refusal: the write names the session of a component that has none open.
    #[error("the component {0} has no open session for the write")]
    NoSession(ComponentId),
    /// A refusal: the write erases a component whose session is not its own.
    #[error("the component {0} cannot be erased while its session is open")]
    SessionIsOpen(ComponentId),
    /// Nobody can wait for a write that is not applied.
    #[error("the log has not got write {0}")]
    NotWritten(u64),
    /// The store failed, and nothing of the write is there.
    #[error("the store did not take the write: {0}")]
    NotApplied(#[source] IndexError),
    /// The store failed, and nobody knows whether it has the write.
    #[error("it is not known whether the store has the write: {0}")]
    Unknown(#[source] IndexError),
    /// The log takes nothing more. The text says why.
    #[error("the log is closed: {0}")]
    Closed(String),
    /// The store failed in a call that writes nothing.
    #[error("the state store failed: {0}")]
    Store(#[from] IndexError),
}

impl GraphLogError {
    /// Whether the log did not try the write. It is as it was before the call, and
    /// goes on.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::OutOfOrder { .. } | Self::NoSession(_) | Self::SessionIsOpen(_)
        )
    }
}
