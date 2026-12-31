// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A session over the in-memory indexes of one query.
//!
//! The indexes write in place. While a session is open each write also notes
//! what it replaced; a rollback replays the notes backwards, and a commit
//! throws them away. The notes stay beside the maps that they describe, one
//! list for each index, so a rollback costs time in proportion to what the
//! session wrote and not to what the indexes hold.

use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc, Mutex, MutexGuard, PoisonError,
};

use async_trait::async_trait;

use super::{
    in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
    in_memory_result_index::InMemoryResultIndex,
};
use crate::interface::{IndexError, IndexSet, SessionControl};

/// Creates the in-memory indexes of one query together with their session.
///
/// `archive_enabled` keeps the earlier versions of each element, which the
/// functions over the past read. The archive only grows.
pub fn in_memory_index_set(archive_enabled: bool) -> IndexSet {
    let mut elements = InMemoryElementIndex::new();
    if archive_enabled {
        elements.enable_archive();
    }
    let elements = Arc::new(elements);
    let results = Arc::new(InMemoryResultIndex::new());
    let futures = Arc::new(InMemoryFutureQueue::new());
    IndexSet {
        element_index: elements.clone(),
        archive_index: elements.clone(),
        result_index: results.clone(),
        future_queue: futures.clone(),
        session_control: Arc::new(InMemorySessionControl::new(elements, results, futures)),
    }
}

/// The session of the in-memory indexes of one query: all of them go back
/// together, or keep their writes together.
///
/// - `begin` on an open session nests, as in the persistent stores: only the
///   outermost `commit` keeps the writes, and a `rollback` at any depth undoes
///   everything since the outermost `begin`.
/// - `commit` of an open session cannot fail. With no session open it is an
///   error, because the writes that it should keep may be undone already.
/// - `rollback` with no session open does nothing.
/// - A write outside a session stays, as with
///   [`NoOpSessionControl`](crate::interface::NoOpSessionControl). In the log of a
///   graph ([`super::in_memory_graph_log`]) it is an error.
///
/// A session belongs to one step at a time. A write that another task makes
/// while the session is open is part of the session. Reads by other tasks are
/// allowed at any time and see the writes of the open session.
///
/// Give each index to one session only.
pub struct InMemorySessionControl {
    elements: Arc<InMemoryElementIndex>,
    results: Arc<InMemoryResultIndex>,
    futures: Arc<InMemoryFutureQueue>,
    /// How many `begin` calls are open.
    depth: Mutex<usize>,
}

#[derive(Debug, thiserror::Error)]
#[error("commit() called with no open session")]
struct NoOpenSession;

#[derive(Debug, thiserror::Error)]
#[error("the index changes only in an open session")]
struct OutsideASession;

impl InMemorySessionControl {
    /// Makes one session of three indexes that a query is built with.
    pub fn new(
        elements: Arc<InMemoryElementIndex>,
        results: Arc<InMemoryResultIndex>,
        futures: Arc<InMemoryFutureQueue>,
    ) -> Self {
        Self {
            elements,
            results,
            futures,
            depth: Mutex::new(0),
        }
    }

    /// Makes a write outside a session an error, for good.
    pub(super) fn refuse_writes_outside_a_session(&self) {
        self.elements.undo_notes().refuse_outside_a_session();
        self.results.undo_notes().refuse_outside_a_session();
        self.futures.undo_notes().refuse_outside_a_session();
    }

    /// [`SessionControl::commit`], in one moment.
    pub(super) fn commit_now(&self) -> Result<(), IndexError> {
        let mut depth = lock(&self.depth);
        match *depth {
            0 => return Err(IndexError::other(NoOpenSession)),
            1 => {
                self.elements.undo_notes().discard();
                self.results.undo_notes().discard();
                self.futures.undo_notes().discard();
            }
            _ => {}
        }
        *depth -= 1;
        Ok(())
    }

    fn roll_back(&self) {
        let mut depth = lock(&self.depth);
        if *depth == 0 {
            return;
        }
        *depth = 0;
        self.elements.undo_session();
        self.results.undo_session();
        self.futures.undo_session();
    }
}

#[async_trait]
impl SessionControl for InMemorySessionControl {
    async fn begin(&self) -> Result<(), IndexError> {
        self.elements.finish_undo().await;
        self.results.finish_undo().await;
        self.futures.finish_undo().await;
        // Nothing below suspends: a dropped `begin` leaves no session open.
        let mut depth = lock(&self.depth);
        if *depth == 0 {
            self.elements.undo_notes().open();
            self.results.undo_notes().open();
            self.futures.undo_notes().open();
        }
        *depth += 1;
        Ok(())
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.commit_now()
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.roll_back();
        Ok(())
    }
}

impl Drop for InMemorySessionControl {
    fn drop(&mut self) {
        self.roll_back();
    }
}

/// No code that can panic runs under these locks, so what they guard is whole
/// even when the lock is poisoned.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

const CLOSED: u8 = 0;
const OPEN: u8 = 1;
const UNDO_PENDING: u8 = 2;

/// The room for notes that stays allocated between sessions.
const KEPT_NOTES: usize = 1024;

/// What the writes of one index replaced since its session began.
///
/// A rollback is synchronous, because it runs in a `Drop`, and the maps are
/// behind asynchronous locks that a reader of another task may hold. Then the
/// undo stays pending, and the next call that enters the index finishes it
/// before it reads or writes. So no call that starts after a rollback sees an
/// undone write.
pub(super) struct UndoNotes<N> {
    state: AtomicU8,
    notes: Mutex<Vec<N>>,
    /// A write needs an open session.
    needs_session: AtomicBool,
}

impl<N> UndoNotes<N> {
    pub(super) fn new() -> Self {
        Self {
            state: AtomicU8::new(CLOSED),
            notes: Mutex::new(Vec::new()),
            needs_session: AtomicBool::new(false),
        }
    }

    fn refuse_outside_a_session(&self) {
        self.needs_session.store(true, Ordering::Release);
    }

    /// Each write of data asks this before it changes anything.
    pub(super) fn may_write(&self) -> Result<(), IndexError> {
        if self.needs_session.load(Ordering::Acquire) && !self.is_open() {
            return Err(IndexError::other(OutsideASession));
        }
        Ok(())
    }

    pub(super) fn is_open(&self) -> bool {
        self.state.load(Ordering::Acquire) == OPEN
    }

    /// Notes a write, if a session is open.
    ///
    /// The caller holds the lock of the map that it wrote and does not suspend
    /// between the write and this call: a step may be dropped at any `await`.
    pub(super) fn record(&self, note: impl FnOnce() -> N) {
        if self.is_open() {
            lock(&self.notes).push(note());
        }
    }

    fn open(&self) {
        self.state.store(OPEN, Ordering::Release);
    }

    fn discard(&self) {
        self.state.store(CLOSED, Ordering::Release);
        let mut notes = lock(&self.notes);
        notes.clear();
        notes.shrink_to(KEPT_NOTES);
    }

    /// Ends the session; its notes wait for [`Self::take_pending`].
    pub(super) fn request_undo(&self) {
        self.state.store(UNDO_PENDING, Ordering::Release);
    }

    pub(super) fn undo_is_pending(&self) -> bool {
        self.state.load(Ordering::Acquire) == UNDO_PENDING
    }

    /// Takes the notes of a pending undo, the last write first. The caller
    /// holds every lock of the index and applies them before it lets go.
    pub(super) fn take_pending(&self) -> Vec<N> {
        if !self.undo_is_pending() {
            return Vec::new();
        }
        let mut notes = std::mem::take(&mut *lock(&self.notes));
        self.state.store(CLOSED, Ordering::Release);
        notes.reverse();
        notes
    }
}

#[cfg(test)]
pub(super) mod tests;
