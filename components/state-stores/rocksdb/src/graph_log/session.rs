// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The session of one component in the log of a logged graph.
//!
//! An open session is a transaction on the database of the graph. The indexes of the
//! component read and change their rows in it. The write that names the session takes
//! the transaction, adds the other changes and its number, and commits it.
//!
//! One call at a time has the session: a call of an index, or a write. It takes the
//! transaction out and puts it back, so no lock is held while the database works, and
//! a rollback never waits. A call that ends after the rollback finds that its session
//! is over, and drops the transaction.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_core::{
    graph::{BlockingScope, ScopedIndex},
    interface::{IndexError, IndexSet, SessionControl},
};
use drasi_core_types::ComponentId;
use rocksdb::{Transaction, TransactionDB};
use tokio::sync::RwLock;

use super::{component_rows, Database, COMPONENT_BYTES};
use crate::{
    element_index::RocksDbElementIndex,
    future_queue::RocksDbFutureQueue,
    index_session::{ComponentRows, IndexSession},
    result_index::RocksDbResultIndex,
    session_state::delete_transaction_prefix,
    IndexDb, RocksIndexOptions,
};

#[derive(Debug)]
enum SessionError {
    CommitsWithAWrite,
    NotOpen,
    OutsideASession,
    HasHalfAChange,
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::CommitsWithAWrite => "only a write of the log commits the session of a step",
            Self::NotOpen => "commit() called with no open session",
            Self::OutsideASession => "the index changes only in an open session",
            Self::HasHalfAChange => "a change of the step failed before it was whole",
        })
    }
}

impl std::error::Error for SessionError {}

/// A transaction that keeps its database open.
struct StepTransaction {
    /// Before `database`, because fields are dropped in this order.
    transaction: Transaction<'static, TransactionDB>,
    database: Arc<IndexDb>,
}

impl StepTransaction {
    fn begin(database: &Arc<IndexDb>) -> Self {
        let transaction = database.transaction();
        // SAFETY: the transaction borrows the database behind the `Arc`, which does
        // not move. This value keeps that `Arc`, drops it after the transaction, and
        // gives the transaction out only as a borrow of itself or together with it.
        let transaction = unsafe {
            std::mem::transmute::<Transaction<'_, TransactionDB>, Transaction<'static, TransactionDB>>(
                transaction,
            )
        };
        Self {
            transaction,
            database: database.clone(),
        }
    }
}

#[derive(Default)]
struct State {
    /// How many `begin` calls are open. 0: there is no session.
    depth: usize,
    /// The transaction of the open session, unless a call has it.
    transaction: Option<StepTransaction>,
    /// Which session it is: another one after each beginning and each rollback.
    session: u64,
    /// A call has the session, or reads outside one.
    is_taken: bool,
    /// A change of this session failed, and it can have done a half.
    has_half: bool,
}

pub(crate) struct LogSession {
    state: Mutex<State>,
    given_back: Condvar,
    /// What each key of the component begins with in the column families of the
    /// indexes.
    rows: [u8; COMPONENT_BYTES],
    database: Arc<Database>,
    /// The turn of the log.
    turn: Arc<RwLock<()>>,
    /// The calls of the indexes. They go on when their callers are gone.
    calls: Arc<BlockingScope>,
}

impl LogSession {
    fn new(component: &ComponentId, database: Arc<Database>, turn: Arc<RwLock<()>>) -> Self {
        Self {
            state: Mutex::default(),
            given_back: Condvar::new(),
            rows: component_rows(component),
            database,
            turn,
            calls: Arc::default(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.state.lock_recover().depth > 0
    }

    /// Waits for each call of an index whose caller is gone. A failure of such a call
    /// has nobody to tell; a change that failed stays noted in its session.
    pub(super) async fn finish_calls(&self) {
        if let Err(error) = self.calls.quiesce().await {
            log::debug!("A call of an index failed after its caller was gone: {error}");
        }
    }

    pub(super) fn roll_back(&self) {
        let mut state = self.state.lock_recover();
        if state.depth > 0 {
            state.depth = 0;
            state.session += 1;
            state.transaction = None;
        }
    }

    /// Waits until no other call has the session, and takes it. It blocks.
    pub(super) fn take(&self) -> Taken<'_> {
        let mut state = self.state.lock_recover();
        while state.is_taken {
            let given_back = self.given_back.wait(state);
            state = given_back.unwrap_or_else(PoisonError::into_inner);
        }
        state.is_taken = true;
        Taken {
            transaction: state.transaction.take(),
            session: (state.depth > 0).then_some(state.session),
            has_half: state.has_half,
            owner: self,
        }
    }

    pub(crate) fn read<R>(
        &self,
        work: impl FnOnce(&ComponentRows<'_>) -> Result<R, IndexError>,
    ) -> Result<R, IndexError> {
        let taken = self.take();
        self.database.is_in_use().map_err(IndexError::other)?;
        match &taken.transaction {
            Some(step) => work(&ComponentRows::new(&step.transaction, &self.rows)),
            None => work(&ComponentRows::new(
                &self.database.db.transaction(),
                &self.rows,
            )),
        }
    }

    pub(crate) fn change<R>(
        &self,
        work: impl FnOnce(&ComponentRows<'_>) -> Result<R, IndexError>,
    ) -> Result<R, IndexError> {
        self.change_transaction(|transaction| work(&ComponentRows::new(transaction, &self.rows)))
    }

    pub(crate) fn clear(&self, columns: &[&str]) -> Result<(), IndexError> {
        self.change_transaction(|transaction| {
            for column in columns {
                let column = crate::column_family(&self.database.db, column)?;
                delete_transaction_prefix(transaction, &column, &self.rows)?;
            }
            Ok(())
        })
    }

    fn change_transaction<R>(
        &self,
        work: impl FnOnce(&Transaction<'_, TransactionDB>) -> Result<R, IndexError>,
    ) -> Result<R, IndexError> {
        let mut taken = self.take();
        self.database.is_in_use().map_err(IndexError::other)?;
        let had_half = std::mem::replace(&mut taken.has_half, true);
        let Some(step) = &taken.transaction else {
            return Err(IndexError::other(SessionError::OutsideASession));
        };
        let changed = work(&step.transaction)?;
        taken.has_half = had_half;
        Ok(changed)
    }
}

/// The session of a component while one call has it. The drop gives it back.
pub(super) struct Taken<'a> {
    owner: &'a LogSession,
    transaction: Option<StepTransaction>,
    /// The session that was open.
    session: Option<u64>,
    has_half: bool,
}

impl Taken<'_> {
    /// Commits the transaction of the session with `commit`, and ends the session.
    /// `None`: no session is open.
    pub(super) fn commit<R>(
        &mut self,
        commit: impl FnOnce(Result<Transaction<'_, TransactionDB>, IndexError>) -> R,
    ) -> Option<R> {
        // The database stays until the transaction is over.
        let StepTransaction {
            transaction,
            database: _database,
        } = self.transaction.take()?;
        Some(commit(if self.has_half {
            Err(IndexError::other(SessionError::HasHalfAChange))
        } else {
            Ok(transaction)
        }))
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        let mut state = self.owner.state.lock_recover();
        if self.session == Some(state.session) && state.depth > 0 {
            state.transaction = self.transaction.take();
            state.has_half = self.has_half;
            if state.transaction.is_none() {
                state.depth = 0;
            }
        }
        // A session that was rolled back meanwhile ends here, before the next call.
        self.transaction = None;
        state.is_taken = false;
        drop(state);
        self.owner.given_back.notify_all();
    }
}

#[async_trait]
impl SessionControl for LogSession {
    async fn begin(&self) -> Result<(), IndexError> {
        let _turn = self.turn.read().await;
        self.database.is_in_use().map_err(IndexError::other)?;
        if !self.is_open() {
            // What is left of the step before must not get into this session.
            self.finish_calls().await;
        }
        // Nothing below suspends: a dropped `begin` leaves no session open.
        let mut state = self.state.lock_recover();
        if state.depth == 0 {
            state.transaction = Some(StepTransaction::begin(&self.database.db));
            state.session += 1;
            state.has_half = false;
        }
        state.depth += 1;
        Ok(())
    }

    async fn commit(&self) -> Result<(), IndexError> {
        let mut state = self.state.lock_recover();
        match state.depth {
            0 => Err(IndexError::other(SessionError::NotOpen)),
            1 => Err(IndexError::other(SessionError::CommitsWithAWrite)),
            _ => {
                state.depth -= 1;
                Ok(())
            }
        }
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.roll_back();
        Ok(())
    }
}

/// The indexes of one component, and their session.
pub(super) struct ComponentIndexes {
    pub(super) session: Arc<LogSession>,
    elements: Arc<ScopedIndex<RocksDbElementIndex>>,
    results: Arc<ScopedIndex<RocksDbResultIndex>>,
    futures: Arc<ScopedIndex<RocksDbFutureQueue>>,
}

impl ComponentIndexes {
    pub(super) fn new(
        component: &ComponentId,
        database: &Arc<Database>,
        turn: &Arc<RwLock<()>>,
        options: &RocksIndexOptions,
    ) -> Self {
        let session = LogSession::new(component, database.clone(), turn.clone());
        let session = Arc::new(session);
        let of_indexes = || IndexSession::GraphLog(session.clone());
        let (db, calls) = (&database.db, &session.calls);
        let elements = RocksDbElementIndex::in_session(db.clone(), options.clone(), of_indexes());
        let results = RocksDbResultIndex::in_session(db.clone(), of_indexes(), options.clone());
        let futures = RocksDbFutureQueue::in_session(db.clone(), of_indexes(), options.clone());
        Self {
            elements: Arc::new(ScopedIndex::new(elements, calls.clone())),
            results: Arc::new(ScopedIndex::new(results, calls.clone())),
            futures: Arc::new(ScopedIndex::new(futures, calls.clone())),
            session,
        }
    }

    pub(super) fn set(&self) -> IndexSet {
        IndexSet {
            element_index: self.elements.clone(),
            archive_index: self.elements.clone(),
            result_index: self.results.clone(),
            future_queue: self.futures.clone(),
            session_control: self.session.clone(),
        }
    }
}
