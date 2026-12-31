// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the indexes of a component read and change: its rows, in the open session.
//!
//! A component of a memory graph has a database of its own, and its keys are as the
//! index makes them. In the database of a logged graph the components share the
//! column families, and there [`ComponentRows`] puts the id of the component before
//! each key. An index knows nothing of the difference.

use std::{borrow::Cow, sync::Arc};

use drasi_core::interface::IndexError;
use rocksdb::{
    AsColumnFamilyRef, Direction, Error, IteratorMode, ReadOptions, Transaction, TransactionDB,
};

use crate::{graph_log::LogSession, RocksDbSessionState};

/// A key and its value.
type Row = (Box<[u8]>, Box<[u8]>);

/// The first key after every key that begins with `prefix`. Empty: there is none.
pub(crate) fn end_of(mut prefix: Vec<u8>) -> Vec<u8> {
    while prefix.last() == Some(&u8::MAX) {
        prefix.pop();
    }
    if let Some(last) = prefix.last_mut() {
        *last += 1;
    }
    prefix
}

/// The options of an iterator that does not go past the keys that begin with
/// `prefix`. Without an end it would go over all that is deleted behind them.
pub(crate) fn up_to_the_end_of(prefix: &[u8]) -> ReadOptions {
    let mut options = ReadOptions::default();
    let end = end_of(prefix.to_vec());
    if !end.is_empty() {
        options.set_iterate_upper_bound(end);
    }
    options
}

/// The rows of one component in a transaction. Its functions are the ones of
/// [`Transaction`], with the keys as the index has them.
pub(crate) struct ComponentRows<'a> {
    transaction: &'a Transaction<'a, TransactionDB>,
    /// What each key in the database begins with. All have the same length.
    component: &'a [u8],
}

impl<'a> ComponentRows<'a> {
    pub(crate) fn new(
        transaction: &'a Transaction<'a, TransactionDB>,
        component: &'a [u8],
    ) -> Self {
        Self {
            transaction,
            component,
        }
    }

    fn key<'k>(&self, key: &'k [u8]) -> Cow<'k, [u8]> {
        if self.component.is_empty() {
            Cow::Borrowed(key)
        } else {
            Cow::Owned([self.component, key].concat())
        }
    }

    pub(crate) fn get_cf(
        &self,
        column: &impl AsColumnFamilyRef,
        key: impl AsRef<[u8]>,
    ) -> Result<Option<Vec<u8>>, Error> {
        self.transaction.get_cf(column, self.key(key.as_ref()))
    }

    pub(crate) fn put_cf(
        &self,
        column: &impl AsColumnFamilyRef,
        key: impl AsRef<[u8]>,
        value: impl AsRef<[u8]>,
    ) -> Result<(), Error> {
        let key = self.key(key.as_ref());
        self.transaction.put_cf(column, key, value)
    }

    pub(crate) fn delete_cf(
        &self,
        column: &impl AsColumnFamilyRef,
        key: impl AsRef<[u8]>,
    ) -> Result<(), Error> {
        self.transaction.delete_cf(column, self.key(key.as_ref()))
    }

    pub(crate) fn merge_cf(
        &self,
        column: &impl AsColumnFamilyRef,
        key: impl AsRef<[u8]>,
        value: impl AsRef<[u8]>,
    ) -> Result<(), Error> {
        let key = self.key(key.as_ref());
        self.transaction.merge_cf(column, key, value)
    }

    /// The rows from the first one of the component on.
    pub(crate) fn iterator_from_start(
        &self,
        column: &impl AsColumnFamilyRef,
    ) -> impl Iterator<Item = Result<Row, Error>> + 'a {
        self.iterator_cf(column, b"", Direction::Forward)
    }

    /// The rows of the component from `key` on, in one direction.
    pub(crate) fn iterator_cf(
        &self,
        column: &impl AsColumnFamilyRef,
        key: &[u8],
        direction: Direction,
    ) -> impl Iterator<Item = Result<Row, Error>> + 'a {
        let options = up_to_the_end_of(self.component);
        self.rows(column, options, key, direction)
    }

    /// The rows whose keys begin with `prefix`. It has the length of the prefixes
    /// of the column family.
    pub(crate) fn prefix_iterator_cf(
        &self,
        column: &impl AsColumnFamilyRef,
        prefix: impl AsRef<[u8]>,
    ) -> impl Iterator<Item = Result<Row, Error>> + 'a {
        let mut options = ReadOptions::default();
        options.set_prefix_same_as_start(true);
        self.rows(column, options, prefix.as_ref(), Direction::Forward)
    }

    fn rows(
        &self,
        column: &impl AsColumnFamilyRef,
        options: ReadOptions,
        key: &[u8],
        direction: Direction,
    ) -> impl Iterator<Item = Result<Row, Error>> + 'a {
        let component = self.component;
        let key = self.key(key);
        let from = IteratorMode::From(&key, direction);
        let rows = self.transaction.iterator_cf_opt(column, options, from);
        rows.map_while(move |row| {
            let (key, value) = match row {
                Ok(row) => row,
                Err(error) => return Some(Err(error)),
            };
            if component.is_empty() {
                return Some(Ok((key, value)));
            }
            // A row of another component is an end, in both directions.
            let key = key.strip_prefix(component)?;
            Some(Ok((key.into(), value)))
        })
    }
}

/// The session that the indexes of one component share.
#[derive(Clone)]
pub(crate) enum IndexSession {
    /// The component has a database of its own.
    OwnDatabase(Arc<RocksDbSessionState>),
    /// The component is a part of a logged graph.
    GraphLog(Arc<LogSession>),
}

impl IndexSession {
    /// Reads rows. In a log it can be outside a session and reads then what the
    /// writes left. In a database of its own the component reads in a session only.
    pub(crate) fn read<R>(
        &self,
        work: impl FnOnce(&ComponentRows<'_>) -> Result<R, IndexError>,
    ) -> Result<R, IndexError> {
        match self {
            Self::OwnDatabase(state) => {
                state.with_txn(|transaction| work(&ComponentRows::new(transaction, b"")))
            }
            Self::GraphLog(session) => session.read(work),
        }
    }

    /// Reads rows, in a session or outside one.
    pub(crate) fn read_at_any_time<R>(
        &self,
        work: impl Fn(&ComponentRows<'_>) -> Result<R, IndexError>,
    ) -> Result<R, IndexError> {
        match self {
            Self::OwnDatabase(state) => state.with_txn_or_db(
                |transaction| work(&ComponentRows::new(transaction, b"")),
                |database| work(&ComponentRows::new(&database.transaction(), b"")),
            ),
            Self::GraphLog(session) => session.read(work),
        }
    }

    /// Changes rows, in the open session only.
    pub(crate) fn change<R>(
        &self,
        work: impl FnOnce(&ComponentRows<'_>) -> Result<R, IndexError>,
    ) -> Result<R, IndexError> {
        match self {
            Self::OwnDatabase(state) => {
                state.with_txn(|transaction| work(&ComponentRows::new(transaction, b"")))
            }
            Self::GraphLog(session) => session.change(work),
        }
    }

    /// Whether a [`clear`](Self::clear) that is asked for now is a part of a session.
    pub(crate) fn clears_in_a_session(&self) -> Result<bool, IndexError> {
        match self {
            Self::OwnDatabase(state) => state.has_active_session(),
            Self::GraphLog(_) => Ok(true),
        }
    }

    /// Removes every row of the component from these column families.
    pub(crate) fn clear(&self, columns: &[&str], in_a_session: bool) -> Result<(), IndexError> {
        match self {
            Self::OwnDatabase(state) => state.clear_column_families(columns, in_a_session),
            Self::GraphLog(session) => session.clear(columns),
        }
    }
}
