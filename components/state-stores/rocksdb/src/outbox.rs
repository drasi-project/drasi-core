// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! RocksDB implementation of [`OutboxWriter`].
//!
//! Uses a dedicated `outbox` column family with keys formatted as:
//! `{storage_key}:{sequence_u64_be}` (8-byte big-endian suffix for ordered iteration).
//!
//! When a session is active, `append` stages into that transaction so outbox
//! entries commit atomically with index writes, source checkpoints, live
//! results, and the result sequence. Outside a session (tests, wipe/trim)
//! writes go directly to the DB.

use drasi_core_types::OutputPartition;
use std::sync::Arc;

use crate::{IndexDb, RocksDbSessionState};
use async_trait::async_trait;
use drasi_core::interface::{IndexError, OutboxPageLimits, OutboxWriter};
use rocksdb::{ColumnFamilyDescriptor, IteratorMode};
use tokio::task;

/// Column family name for outbox data.
pub(crate) const OUTBOX_CF: &str = "outbox";

/// Returns the column family descriptor for the outbox CF.
pub(crate) fn outbox_cf_descriptor(options: &crate::RocksIndexOptions) -> ColumnFamilyDescriptor {
    let block_cache = options.memory_budget().block_cache();
    let opts = crate::cf_options::base_cf_options(block_cache);
    crate::sizing::descriptor(OUTBOX_CF, opts, options)
}

/// Builds the outbox key: `{storage_key}\x00{sequence_be_bytes}`.
///
/// The null separator ensures correct prefix scanning even with variable-length query IDs.
fn make_key(storage_key: &str, sequence: u64) -> Vec<u8> {
    let mut key = Vec::with_capacity(storage_key.len() + 1 + 8);
    key.extend_from_slice(storage_key.as_bytes());
    key.push(0x00);
    key.extend_from_slice(&sequence.to_be_bytes());
    key
}

/// Extracts the sequence number from an outbox key.
fn sequence_from_key(key: &[u8], prefix_len: usize) -> Option<u64> {
    if key.len() < prefix_len + 8 {
        return None;
    }
    let seq_bytes: [u8; 8] = key[prefix_len..prefix_len + 8].try_into().ok()?;
    Some(u64::from_be_bytes(seq_bytes))
}

/// Builds the prefix for scanning all entries of a query: `{storage_key}\x00`.
fn make_prefix(storage_key: &str) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(storage_key.len() + 1);
    prefix.extend_from_slice(storage_key.as_bytes());
    prefix.push(0x00);
    prefix
}

pub(crate) fn read_page(
    db: &IndexDb,
    storage_key: &str,
    after: u64,
    limits: OutboxPageLimits,
) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
    read_keyed_page(db, OUTBOX_CF, storage_key, Some(after), limits)
}

pub(crate) fn read_keyed_page(
    db: &IndexDb,
    family: &str,
    storage_key: &str,
    after: Option<u64>,
    limits: OutboxPageLimits,
) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
    let cf = db.cf_handle(family).ok_or(IndexError::CorruptedData)?;
    let prefix = make_prefix(storage_key);
    let mut iterator = db.raw_iterator_cf(&cf);
    // Seek to the last exact key, not the next integer: malformed suffixes
    // between consecutive sequence keys must not disappear at a page boundary.
    match after {
        Some(after) => iterator.seek(make_key(storage_key, after)),
        None => iterator.seek(&prefix),
    }
    let mut entries = Vec::new();
    let mut bytes = 0;
    while iterator.valid() {
        let key = iterator.key().ok_or(IndexError::CorruptedData)?;
        if !key.starts_with(&prefix) {
            break;
        }
        if key.len() != prefix.len() + 8 {
            return Err(IndexError::CorruptedData);
        }
        let sequence = sequence_from_key(key, prefix.len()).ok_or(IndexError::CorruptedData)?;
        if after.is_none_or(|after| sequence > after) {
            let value = iterator.value().ok_or(IndexError::CorruptedData)?;
            if !limits.admits(entries.len(), bytes, value.len()) {
                break;
            }
            bytes += value.len();
            entries.push((sequence, value.to_vec()));
        }
        iterator.next();
    }
    iterator.status().map_err(IndexError::other)?;
    Ok(entries)
}

/// RocksDB-backed outbox writer.
///
/// Stores serialized query results in a column family with ordered keys
/// for efficient range reads and trimming. Shares `RocksDbSessionState`
/// with the rest of the query so `append` can join the outer transaction.
pub struct RocksDbOutboxWriter {
    db: Arc<IndexDb>,
    session_state: Arc<RocksDbSessionState>,
}

impl RocksDbOutboxWriter {
    /// Creates the store over `db`, writing through the session's transaction
    /// when one is open.
    pub fn new(db: Arc<IndexDb>, session_state: Arc<RocksDbSessionState>) -> Self {
        Self { db, session_state }
    }
}

fn delete_keys(
    db: &IndexDb,
    session_state: &RocksDbSessionState,
    require_session: bool,
    cf: &impl rocksdb::AsColumnFamilyRef,
    keys: &[Vec<u8>],
) -> Result<(), IndexError> {
    if keys.is_empty() {
        return Ok(());
    }
    if require_session {
        session_state.with_txn(|txn| {
            for key in keys {
                txn.delete_cf(cf, key).map_err(IndexError::other)?;
            }
            Ok(())
        })
    } else {
        for key in keys {
            db.delete_cf(cf, key).map_err(IndexError::other)?;
        }
        Ok(())
    }
}

fn collect_prefix_keys(
    iter: impl Iterator<Item = Result<(Box<[u8]>, Box<[u8]>), rocksdb::Error>>,
    prefix: &[u8],
    retain_from: Option<u64>,
) -> Result<Vec<Vec<u8>>, IndexError> {
    let mut keys = Vec::new();
    for item in iter {
        match item {
            Ok((key, _)) => {
                if !key.starts_with(prefix) {
                    break;
                }
                match retain_from {
                    Some(retain_from) => match sequence_from_key(&key, prefix.len()) {
                        Some(seq) if seq < retain_from => keys.push(key.to_vec()),
                        Some(_) => break,
                        None => {}
                    },
                    None => keys.push(key.to_vec()),
                }
            }
            Err(e) => return Err(IndexError::other(e)),
        }
    }
    Ok(keys)
}

fn collect_keys_for_trim(
    db: &IndexDb,
    session_state: &RocksDbSessionState,
    require_session: bool,
    cf: &impl rocksdb::AsColumnFamilyRef,
    prefix: &[u8],
    retain_from: Option<u64>,
) -> Result<Vec<Vec<u8>>, IndexError> {
    if require_session {
        session_state.with_txn(|txn| {
            collect_prefix_keys(
                txn.iterator_cf(cf, IteratorMode::From(prefix, rocksdb::Direction::Forward)),
                prefix,
                retain_from,
            )
        })
    } else {
        collect_prefix_keys(
            db.iterator_cf(cf, IteratorMode::From(prefix, rocksdb::Direction::Forward)),
            prefix,
            retain_from,
        )
    }
}

#[async_trait]
impl OutboxWriter for RocksDbOutboxWriter {
    async fn read_page(
        &self,
        query_id: &OutputPartition,
        after_sequence: u64,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        query_id.validate()?;
        let db = self.db.clone();
        let query = query_id.storage_key();
        task::spawn_blocking(move || read_page(&db, &query, after_sequence, limits))
            .await
            .map_err(IndexError::other)?
    }

    async fn append(
        &self,
        query_id: &OutputPartition,
        sequence: u64,
        data: &[u8],
    ) -> Result<(), IndexError> {
        query_id.validate()?;
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let key = make_key(&query_id.storage_key(), sequence);
        let data = data.to_vec();
        // Capture intent before spawn_blocking: if this append was scheduled
        // inside a session, cancellation/rollback must not fall back to a
        // standalone write after the txn is gone.
        let require_session = session_state.has_active_session()?;

        task::spawn_blocking(move || {
            let cf = crate::column_family(&db, OUTBOX_CF)?;
            if require_session {
                session_state
                    .with_txn(|txn| txn.put_cf(&cf, &key, &data).map_err(IndexError::other))
            } else {
                db.put_cf(&cf, &key, &data).map_err(IndexError::other)
            }
        })
        .await
        .map_err(IndexError::other)?
    }

    async fn read_from(
        &self,
        query_id: &OutputPartition,
        after_sequence: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        query_id.validate()?;
        let Some(first_sequence) = after_sequence.checked_add(1) else {
            return Ok(Vec::new());
        };
        let db = self.db.clone();
        let prefix = make_prefix(&query_id.storage_key());
        let start_key = make_key(&query_id.storage_key(), first_sequence);

        task::spawn_blocking(move || {
            let cf = crate::column_family(&db, OUTBOX_CF)?;
            let iter = db.iterator_cf(
                &cf,
                IteratorMode::From(&start_key, rocksdb::Direction::Forward),
            );

            let mut entries = Vec::new();
            for item in iter {
                match item {
                    Ok((key, value)) => {
                        if !key.starts_with(&prefix) {
                            break;
                        }
                        if let Some(seq) = sequence_from_key(&key, prefix.len()) {
                            entries.push((seq, value.to_vec()));
                        }
                    }
                    Err(e) => return Err(IndexError::other(e)),
                }
            }
            Ok(entries)
        })
        .await
        .map_err(IndexError::other)?
    }

    async fn read_latest_sequence(
        &self,
        query_id: &OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        query_id.validate()?;
        let db = self.db.clone();
        let prefix = make_prefix(&query_id.storage_key());
        // Seek to the end of this prefix range by appending the maximum possible
        // sequence suffix (8 bytes of 0xFF). This ensures we land within the
        // exact prefix even when other query IDs share the same prefix string
        // (e.g., "q1" vs "q10").
        let mut end_seek = prefix.clone();
        end_seek.extend_from_slice(&[0xFF; 8]);

        task::spawn_blocking(move || {
            let cf = crate::column_family(&db, OUTBOX_CF)?;
            // Use reverse iterator from end of prefix range
            let mut iter = db.iterator_cf(
                &cf,
                IteratorMode::From(&end_seek, rocksdb::Direction::Reverse),
            );

            // Only need the first item (highest sequence in this prefix)
            if let Some(item) = iter.next() {
                match item {
                    Ok((key, _)) => {
                        if key.starts_with(&prefix) {
                            return Ok(sequence_from_key(&key, prefix.len()));
                        }
                    }
                    Err(e) => return Err(IndexError::other(e)),
                }
            }
            Ok(None)
        })
        .await
        .map_err(IndexError::other)?
    }

    async fn clear(&self, query_id: &OutputPartition) -> Result<(), IndexError> {
        query_id.validate()?;
        self.trim_to_capacity(query_id, 0).await?;
        Ok(())
    }

    async fn trim_before(
        &self,
        query_id: &OutputPartition,
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        query_id.validate()?;
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let prefix = make_prefix(&query_id.storage_key());
        let require_session = session_state.has_active_session()?;

        task::spawn_blocking(move || {
            let cf = crate::column_family(&db, OUTBOX_CF)?;
            let keys = collect_keys_for_trim(
                &db,
                &session_state,
                require_session,
                &cf,
                &prefix,
                Some(retain_from),
            )?;
            let removed = keys.len();
            delete_keys(&db, &session_state, require_session, &cf, &keys)?;
            Ok(removed)
        })
        .await
        .map_err(IndexError::other)?
    }

    async fn trim_to_capacity(
        &self,
        query_id: &OutputPartition,
        capacity: usize,
    ) -> Result<usize, IndexError> {
        query_id.validate()?;
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let prefix = make_prefix(&query_id.storage_key());
        let require_session = session_state.has_active_session()?;

        task::spawn_blocking(move || {
            let cf = crate::column_family(&db, OUTBOX_CF)?;
            let keys =
                collect_keys_for_trim(&db, &session_state, require_session, &cf, &prefix, None)?;
            let total = keys.len();
            if total <= capacity {
                return Ok(0);
            }
            let to_remove = total - capacity;
            delete_keys(
                &db,
                &session_state,
                require_session,
                &cf,
                &keys[..to_remove],
            )?;
            Ok(to_remove)
        })
        .await
        .map_err(IndexError::other)?
    }
}
