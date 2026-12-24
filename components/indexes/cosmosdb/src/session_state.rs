// Copyright 2026 The Drasi Authors.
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

//! Session-scoped transactional write buffer and Cosmos DB execution helpers.
//!
//! All index structures for a query share a single `Arc<CosmosSessionState>`
//! targeting the same container and logical partition key (`pk = query_id`).
//! Writes made inside a `SessionControl::begin()` / `commit()` block are
//! buffered in memory with full read-your-own-writes semantics and flushed
//! atomically via Cosmos DB `TransactionalBatch` on outermost commit.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::{PartitionKey, Query};
use drasi_core::interface::{IndexError, SessionControl};
use drasi_cosmosdb_common::{
    delete_item_ignore_missing, execute_atomic_batch_ops, execute_batch_ops,
    execute_batch_ops_lenient_deletes, query_partition, read_item_opt, BatchOp,
};
use serde::de::DeserializeOwned;

use crate::document::{CosmosDoc, DocBody, IdOnly};

/// Default per-query committed-document LRU cache capacity.
pub const DEFAULT_CACHE_CAPACITY: usize = 4096;

/// Three-state result of looking up a document ID in the session write buffer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BufferReadResult<T> {
    /// Document was upserted in this session.
    Found(T),
    /// Document was explicitly deleted in this session.
    KeyDeleted,
    /// Document has not been touched in this session — fall through to Cosmos DB.
    NotInBuffer,
}

/// Persistence knowledge for a buffered delete, preventing Cosmos DB 404 errors
/// from aborting an entire `TransactionalBatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeletePersistence {
    /// Document is confirmed to exist in Cosmos DB; always emit `delete_item`.
    ConfirmedPersisted,
    /// Document was created in this session and never committed; skip on commit.
    NeverPersisted,
    /// Persistence state is unknown; probe Cosmos DB right before building the batch.
    CheckBeforeCommit,
}

/// A pending mutation recorded inside [`WriteBuffer`].
#[derive(Debug, Clone)]
pub(crate) enum BufferedOp {
    Upsert(CosmosDoc),
    Delete(DeletePersistence),
}

/// A resolved mutation ready for Cosmos DB `TransactionalBatch` execution.
#[derive(Debug, Clone)]
pub(crate) struct CommitOp(BatchOp);

impl CommitOp {
    pub(crate) fn upsert(doc: CosmosDoc) -> Result<Self, IndexError> {
        BatchOp::upsert_with_id(doc.id.clone(), &doc)
            .map(Self)
            .map_err(|e| IndexError::other(SessionStateError(e)))
    }

    pub(crate) fn delete(id: String) -> Self {
        Self(BatchOp::delete(id))
    }
}

/// In-memory session write buffer providing read-your-own-writes and atomic batch staging.
#[derive(Debug, Default)]
pub(crate) struct WriteBuffer {
    ops: HashMap<String, BufferedOp>,
    pending_outbox_floor: Option<u64>,
}

impl WriteBuffer {
    pub(crate) fn new() -> Self {
        Self {
            ops: HashMap::new(),
            pending_outbox_floor: None,
        }
    }

    /// Record that all committed outbox entries strictly below `retain_from`
    /// have been scheduled for deletion in this session. Applied to the
    /// committed cache only if `commit()` succeeds.
    pub(crate) fn record_outbox_floor(&mut self, retain_from: u64) {
        self.pending_outbox_floor = Some(
            self.pending_outbox_floor
                .map_or(retain_from, |prev| prev.max(retain_from)),
        );
    }

    pub(crate) fn take_pending_outbox_floor(&mut self) -> Option<u64> {
        self.pending_outbox_floor.take()
    }

    /// Stage a document upsert.
    pub(crate) fn upsert(&mut self, doc: CosmosDoc) {
        self.ops.insert(doc.id.clone(), BufferedOp::Upsert(doc));
    }

    /// Stage a document deletion with 404-safe persistence tracking.
    pub(crate) fn delete(&mut self, id: String, persistence: DeletePersistence) {
        let merged = match self.ops.get(&id) {
            Some(BufferedOp::Delete(DeletePersistence::ConfirmedPersisted)) => {
                DeletePersistence::ConfirmedPersisted
            }
            Some(BufferedOp::Delete(DeletePersistence::NeverPersisted)) => {
                DeletePersistence::NeverPersisted
            }
            Some(BufferedOp::Upsert(_)) if persistence == DeletePersistence::ConfirmedPersisted => {
                DeletePersistence::ConfirmedPersisted
            }
            Some(BufferedOp::Upsert(_)) => DeletePersistence::CheckBeforeCommit,
            _ => persistence,
        };
        self.ops.insert(id, BufferedOp::Delete(merged));
    }

    /// Look up a single document by ID in the buffer.
    pub(crate) fn get(&self, id: &str) -> BufferReadResult<CosmosDoc> {
        match self.ops.get(id) {
            Some(BufferedOp::Upsert(doc)) => BufferReadResult::Found(doc.clone()),
            Some(BufferedOp::Delete(_)) => BufferReadResult::KeyDeleted,
            None => BufferReadResult::NotInBuffer,
        }
    }

    /// Merge committed Cosmos DB query results with buffered upserts and deletes.
    ///
    /// - Any committed document whose ID is deleted or replaced in this session is dropped.
    /// - Any buffered upsert matching `predicate` is included in the result.
    pub(crate) fn overlay_docs(
        &self,
        committed: Vec<CosmosDoc>,
        predicate: impl Fn(&CosmosDoc) -> bool,
    ) -> Vec<CosmosDoc> {
        let mut result: Vec<CosmosDoc> = committed
            .into_iter()
            .filter(|doc| !self.ops.contains_key(&doc.id))
            .collect();

        for op in self.ops.values() {
            if let BufferedOp::Upsert(doc) = op {
                if predicate(doc) {
                    result.push(doc.clone());
                }
            }
        }

        result
    }

    /// Merge projected committed query results `(doc_id, value)` with buffered mutations.
    ///
    /// - Any committed item whose ID was deleted or replaced in this session is dropped.
    /// - Any buffered upsert mapped to `Some(value)` by `extract` is included.
    pub(crate) fn overlay_projected<T>(
        &self,
        committed: Vec<(String, T)>,
        extract: impl Fn(&CosmosDoc) -> Option<T>,
    ) -> Vec<T> {
        let mut result: Vec<T> = committed
            .into_iter()
            .filter(|(id, _)| !self.ops.contains_key(id))
            .map(|(_, value)| value)
            .collect();

        for op in self.ops.values() {
            if let BufferedOp::Upsert(doc) = op {
                if let Some(value) = extract(doc) {
                    result.push(value);
                }
            }
        }

        result
    }

    /// Return whether the buffer has any buffered mutations matching `predicate`.
    pub(crate) fn any_matching(&self, predicate: impl Fn(&str, &BufferedOp) -> bool) -> bool {
        self.ops.iter().any(|(id, op)| predicate(id, op))
    }

    /// Drain all buffered operations in deterministic commit-phase order:
    /// index data first, then output rows/outbox, then checkpoints/metadata last.
    pub(crate) fn drain_ops(&mut self) -> Vec<(String, BufferedOp)> {
        let mut entries: Vec<(String, BufferedOp)> = self.ops.drain().collect();
        entries.sort_by(|a, b| {
            commit_phase(&a.0)
                .cmp(&commit_phase(&b.0))
                .then_with(|| a.0.cmp(&b.0))
        });
        entries
    }
}

fn commit_phase(doc_id: &str) -> u8 {
    if doc_id.starts_with("cp:") || doc_id.starts_with("meta:") {
        2
    } else if doc_id.starts_with("lr:") || doc_id.starts_with("ob:") {
        1
    } else {
        0
    }
}

/// Groups the active write buffer and nesting depth under a single mutex.
///
/// Invariants:
/// - `depth == 0` ↔ `buffer.is_none()`
/// - `depth > 0`  ↔ `buffer.is_some()`
pub(crate) struct SessionInner {
    buffer: Option<WriteBuffer>,
    depth: u32,
}

impl SessionInner {
    pub(crate) fn as_ref(&self) -> Option<&WriteBuffer> {
        self.buffer.as_ref()
    }

    pub(crate) fn as_mut(&mut self) -> Option<&mut WriteBuffer> {
        self.buffer.as_mut()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HydrationState {
    /// Caching disabled (`capacity == 0`).
    Disabled,
    /// Caching enabled, partition has not yet been hydrated from Cosmos DB.
    NotHydrated,
    /// Entire partition fits within `capacity` and every committed doc is resident in memory.
    Complete,
    /// Partition exceeded `capacity` or had an eviction; serves LRU point hits and queries Cosmos DB.
    Partial,
}

/// Bounded LRU cache of **committed** Cosmos DB documents for a single query partition.
///
/// Rollback safety invariant:
/// - Uncommitted session writes live strictly in [`WriteBuffer`] and NEVER touch this cache.
/// - Entries are populated only from committed Cosmos DB reads or **after** a commit succeeds.
/// - `rollback()` discards `WriteBuffer` without ever poisoning this cache.
/// - When `hydration == HydrationState::Complete`, every committed document in the partition
///   is in `entries`, so misses are guaranteed 404s and single-partition queries run in memory
///   with zero Cosmos DB round-trips. If an insertion ever exceeds `capacity`, LRU eviction
///   flips `hydration` to `Partial` and seamlessly falls back to Cosmos DB queries.
struct CommittedDocCache {
    capacity: usize,
    hydration: HydrationState,
    /// Monotonically incremented on every committed mutation or invalidation so an
    /// in-flight hydration snapshot cannot overwrite newer committed writes.
    write_epoch: u64,
    tick: u64,
    entries: HashMap<String, (Option<CosmosDoc>, u64)>,
    order: BTreeMap<u64, String>,
    /// Guaranteed lower bound: no committed outbox doc exists with `sequence < outbox_floor`.
    outbox_floor: Option<u64>,
}

impl CommittedDocCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            hydration: if capacity > 0 {
                HydrationState::NotHydrated
            } else {
                HydrationState::Disabled
            },
            write_epoch: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
            outbox_floor: None,
        }
    }

    fn bump_write_epoch(&mut self) {
        self.write_epoch = self.write_epoch.wrapping_add(1);
    }

    fn is_enabled(&self) -> bool {
        self.capacity > 0
    }

    fn needs_hydration(&self) -> bool {
        self.hydration == HydrationState::NotHydrated
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn finish_hydration(&mut self, docs: Vec<CosmosDoc>, complete: bool) {
        if !self.is_enabled() {
            return;
        }
        self.entries.clear();
        self.order.clear();
        for doc in docs.into_iter().take(self.capacity) {
            let t = self.next_tick();
            let id = doc.id.clone();
            self.order.insert(t, id.clone());
            self.entries.insert(id, (Some(doc), t));
        }
        self.hydration = if complete {
            HydrationState::Complete
        } else {
            HydrationState::Partial
        };
    }

    /// Merge hydrated docs without overwriting entries written concurrently during
    /// hydration, and transition to `Partial` so subsequent misses query Cosmos DB.
    fn finish_hydration_partial_merge(&mut self, docs: Vec<CosmosDoc>) {
        if !self.is_enabled() {
            return;
        }
        self.hydration = HydrationState::Partial;
        for doc in docs {
            if self.entries.len() >= self.capacity {
                break;
            }
            if self.entries.contains_key(&doc.id) {
                continue;
            }
            let t = self.next_tick();
            let id = doc.id.clone();
            self.order.insert(t, id.clone());
            self.entries.insert(id, (Some(doc), t));
        }
    }

    /// Look up `id` in the committed cache.
    /// Returns `None` on cache miss, `Some(None)` on cached/guaranteed 404, `Some(Some(doc))` on hit.
    fn get(&mut self, id: &str) -> Option<Option<CosmosDoc>> {
        if !self.is_enabled() {
            return None;
        }
        if let Some(old_tick) = self.entries.get(id).map(|e| e.1) {
            let new_tick = self.next_tick();
            self.order.remove(&old_tick);
            self.order.insert(new_tick, id.to_string());
            let entry = self.entries.get_mut(id)?;
            entry.1 = new_tick;
            return Some(entry.0.clone());
        }
        if self.hydration == HydrationState::Complete {
            return Some(None);
        }
        None
    }

    fn put(&mut self, id: String, value: Option<CosmosDoc>) {
        if !self.is_enabled() {
            return;
        }
        if self.hydration == HydrationState::Complete && value.is_none() {
            if let Some((_, old_tick)) = self.entries.remove(&id) {
                self.order.remove(&old_tick);
            }
            return;
        }

        let new_tick = self.next_tick();
        if let Some((old_val, old_tick)) = self.entries.get_mut(&id) {
            let prev_tick = *old_tick;
            *old_val = value;
            *old_tick = new_tick;
            self.order.remove(&prev_tick);
            self.order.insert(new_tick, id);
            return;
        }

        if self.entries.len() >= self.capacity {
            if let Some((&oldest_tick, _)) = self.order.iter().next() {
                if let Some(evicted_id) = self.order.remove(&oldest_tick) {
                    self.entries.remove(&evicted_id);
                }
            }
            if self.hydration == HydrationState::Complete {
                self.hydration = HydrationState::Partial;
            }
        }

        self.order.insert(new_tick, id.clone());
        self.entries.insert(id, (value, new_tick));
    }

    fn filter_complete(&self, predicate: impl Fn(&CosmosDoc) -> bool) -> Option<Vec<CosmosDoc>> {
        if self.hydration != HydrationState::Complete {
            return None;
        }
        let docs = self
            .entries
            .values()
            .filter_map(|(doc_opt, _)| doc_opt.as_ref())
            .filter(|doc| predicate(doc))
            .cloned()
            .collect();
        Some(docs)
    }

    fn ids_matching_doc_types_if_complete(&self, doc_types: &[&str]) -> Option<Vec<String>> {
        if self.hydration != HydrationState::Complete {
            return None;
        }
        let ids = self
            .entries
            .values()
            .filter_map(|(doc_opt, _)| doc_opt.as_ref())
            .filter(|doc| doc_types.contains(&doc_body_type(&doc.body)))
            .map(|doc| doc.id.clone())
            .collect();
        Some(ids)
    }

    fn remove_ids(&mut self, ids: &[String]) {
        self.bump_write_epoch();
        for id in ids {
            if let Some((_, old_tick)) = self.entries.remove(id) {
                self.order.remove(&old_tick);
            }
        }
    }

    fn clear(&mut self) {
        self.bump_write_epoch();
        self.entries.clear();
        self.order.clear();
        self.outbox_floor = None;
        if self.is_enabled() {
            self.hydration = HydrationState::Partial;
        }
    }

    fn outbox_floor(&self) -> Option<u64> {
        if self.is_enabled() {
            self.outbox_floor
        } else {
            None
        }
    }

    fn advance_outbox_floor(&mut self, retain_from: u64) {
        if self.is_enabled() {
            self.outbox_floor = Some(
                self.outbox_floor
                    .map_or(retain_from, |f| f.max(retain_from)),
            );
        }
    }

    fn note_outbox_committed_upsert(&mut self, sequence: u64) {
        if self.is_enabled() {
            if let Some(floor) = self.outbox_floor {
                if sequence < floor {
                    self.outbox_floor = Some(sequence);
                }
            }
        }
    }
}

fn doc_body_type(body: &DocBody) -> &'static str {
    use crate::document::doc_type;
    match body {
        DocBody::Element { .. } => doc_type::ELEMENT,
        DocBody::SlotIn { .. } => doc_type::SLOT_IN,
        DocBody::SlotOut { .. } => doc_type::SLOT_OUT,
        DocBody::PartialJoin { .. } => doc_type::PARTIAL_JOIN,
        DocBody::Archive { .. } => doc_type::ARCHIVE,
        DocBody::Accumulator { .. } => doc_type::ACCUMULATOR,
        DocBody::AccumulatorGroup { .. } => doc_type::ACCUMULATOR_GROUP,
        DocBody::Lss { .. } => doc_type::LSS,
        DocBody::LssBucket { .. } => doc_type::LSS_BUCKET,
        DocBody::ResultSeq { .. } => doc_type::RESULT_SEQ,
        DocBody::Future { .. } => doc_type::FUTURE,
        DocBody::Checkpoint { .. } => doc_type::CHECKPOINT,
        DocBody::CheckpointMeta { .. } => doc_type::CHECKPOINT_META,
        DocBody::QueryMeta { .. } => doc_type::QUERY_META,
        DocBody::Outbox { .. } => doc_type::OUTBOX,
        DocBody::LiveResult { .. } => doc_type::LIVE_RESULT,
    }
}

/// Shared session state for Cosmos DB session-scoped transactions.
///
/// Supports nested `begin()` / `commit()` calls via a depth counter so `drasi-lib`
/// can wrap `drasi-core`'s inner session in a single outer transaction.
pub struct CosmosSessionState {
    query_id: Arc<str>,
    partition_key: PartitionKey,
    container: ContainerClient,
    allow_chunked_commits: bool,
    hydrate_lock: tokio::sync::Mutex<()>,
    cache: Mutex<CommittedDocCache>,
    inner: Mutex<SessionInner>,
}

impl CosmosSessionState {
    pub fn new(query_id: &str, container: ContainerClient) -> Self {
        Self {
            query_id: Arc::from(query_id),
            partition_key: PartitionKey::from(query_id.to_string()),
            container,
            allow_chunked_commits: false,
            hydrate_lock: tokio::sync::Mutex::new(()),
            cache: Mutex::new(CommittedDocCache::new(0)),
            inner: Mutex::new(SessionInner {
                buffer: None,
                depth: 0,
            }),
        }
    }

    /// Enable the rollback-safe committed-document LRU cache with `capacity` entries
    /// (`0` disables caching).
    pub fn with_cache_capacity(mut self, capacity: usize) -> Self {
        self.cache = Mutex::new(CommittedDocCache::new(capacity));
        self
    }

    /// Opt in to sequential chunked commits when a session exceeds Cosmos DB's
    /// single `TransactionalBatch` limit (100 ops / ~1.8 MB). Defaults to `false`
    /// (strict single-batch atomicity: oversized commits fail before writing).
    pub fn with_allow_chunked_commits(mut self, allow: bool) -> Self {
        self.allow_chunked_commits = allow;
        self
    }

    pub(crate) fn query_id(&self) -> &str {
        self.query_id.as_ref()
    }

    pub(crate) fn container(&self) -> &ContainerClient {
        &self.container
    }

    /// Begin a new session-scoped transaction, or nest into an existing one.
    pub(crate) fn begin(&self) -> Result<(), IndexError> {
        let mut guard = self.lock()?;

        if guard.depth > 0 {
            guard.depth += 1;
            log::trace!("cosmos session begin: depth {} (nested no-op)", guard.depth);
            return Ok(());
        }

        debug_assert!(
            guard.buffer.is_none(),
            "depth==0 but buffer is Some — invariant violated"
        );
        guard.buffer = Some(WriteBuffer::new());
        guard.depth = 1;
        log::trace!("cosmos session begin: depth 1 (real buffer)");
        Ok(())
    }

    /// Commit the session-scoped transaction, or decrement nesting depth.
    pub(crate) async fn commit(&self) -> Result<(), IndexError> {
        let mut buffer = {
            let mut guard = self.lock()?;

            match guard.depth {
                0 => {
                    return Err(IndexError::other(SessionStateError(
                        "commit() called with no active session".to_string(),
                    )));
                }
                1 => {
                    let buf = guard.buffer.take().ok_or_else(|| {
                        IndexError::other(SessionStateError(
                            "commit() at depth 1 but no buffer present — invariant violated"
                                .to_string(),
                        ))
                    })?;
                    guard.depth = 0;
                    log::trace!("cosmos session commit: depth 1→0 (real commit)");
                    buf
                }
                n => {
                    guard.depth = n - 1;
                    log::trace!("cosmos session commit: depth {n}→{} (nested no-op)", n - 1);
                    return Ok(());
                }
            }
        };

        let pending_outbox_floor = buffer.take_pending_outbox_floor();
        let raw_ops = buffer.drain_ops();
        if raw_ops.is_empty() {
            if let Some(floor) = pending_outbox_floor {
                self.advance_outbox_floor(floor)?;
            }
            return Ok(());
        }

        let mut commit_ops = Vec::with_capacity(raw_ops.len());
        let mut cache_updates: Vec<(String, Option<CosmosDoc>)> = Vec::with_capacity(raw_ops.len());

        for (id, op) in raw_ops {
            match op {
                BufferedOp::Upsert(doc) => {
                    if self.is_identical_committed(&id, &doc)? {
                        continue;
                    }
                    commit_ops.push(CommitOp::upsert(doc.clone())?);
                    cache_updates.push((id, Some(doc)));
                }
                BufferedOp::Delete(DeletePersistence::ConfirmedPersisted) => {
                    commit_ops.push(CommitOp::delete(id.clone()));
                    cache_updates.push((id, None));
                }
                BufferedOp::Delete(DeletePersistence::NeverPersisted) => {
                    // Never existed in Cosmos DB — skip.
                }
                BufferedOp::Delete(DeletePersistence::CheckBeforeCommit) => {
                    if self.exists_committed(&id).await? {
                        commit_ops.push(CommitOp::delete(id.clone()));
                        cache_updates.push((id, None));
                    }
                }
            }
        }

        if let Err(err) = self.execute_commit_ops(commit_ops).await {
            // In chunked mode a later chunk may have failed after earlier chunks committed;
            // clear the cache so subsequent reads re-fetch authoritative state from Cosmos DB.
            if self.allow_chunked_commits {
                let _ = self.clear_cache();
            }
            return Err(err);
        }

        self.apply_committed_cache_updates(cache_updates, pending_outbox_floor)?;
        Ok(())
    }

    /// Roll back the session-scoped transaction synchronously.
    pub(crate) fn rollback(&self) -> Result<(), IndexError> {
        let mut guard = self.lock()?;

        if guard.depth == 0 {
            return Ok(());
        }

        let prev_depth = guard.depth;
        guard.depth = 0;
        let _ = guard.buffer.take();
        log::trace!("cosmos session rollback: depth {prev_depth}→0");
        Ok(())
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, SessionInner>, IndexError> {
        self.inner
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))
    }

    pub(crate) fn with_active_buffer<R>(
        &self,
        f: impl FnOnce(&mut WriteBuffer) -> R,
    ) -> Result<Option<R>, IndexError> {
        let mut guard = self.lock()?;
        Ok(guard.as_mut().map(f))
    }

    pub(crate) fn with_active_buffer_required<R>(
        &self,
        f: impl FnOnce(&mut WriteBuffer) -> R,
    ) -> Result<R, IndexError> {
        self.with_active_buffer(f)?.ok_or_else(|| {
            IndexError::other(std::io::Error::other(
                "operation requires an active session",
            ))
        })
    }

    pub(crate) fn with_active_buffer_ref_required<R>(
        &self,
        f: impl FnOnce(&WriteBuffer) -> R,
    ) -> Result<R, IndexError> {
        let guard = self.lock()?;
        let buffer = guard.as_ref().ok_or_else(|| {
            IndexError::other(std::io::Error::other(
                "read operation requires an active session",
            ))
        })?;
        Ok(f(buffer))
    }

    /// Apply an in-place mutation to an already-buffered `Upsert(doc)` if a session
    /// is active and holds an uncommitted upsert for `id`.
    pub(crate) fn mutate_buffered_upsert_if_present(
        &self,
        id: &str,
        f: impl FnOnce(&mut CosmosDoc) -> Result<(), IndexError>,
    ) -> Result<(), IndexError> {
        let mut guard = self.lock()?;
        if let Some(buf) = guard.as_mut() {
            if let Some(BufferedOp::Upsert(doc)) = buf.ops.get_mut(id) {
                f(doc)?;
            }
        }
        Ok(())
    }

    // --- Committed-document cache helpers ---

    /// Lazily hydrate the query's partition into [`CommittedDocCache`] once when caching is enabled.
    /// If the partition holds `<= capacity` documents (including 0 on fresh queries), marks the cache
    /// `Complete` so all subsequent point reads, 404 probes, and single-partition queries run in memory
    /// with zero Cosmos DB round-trips until an eviction occurs.
    ///
    /// Uses `write_epoch` to detect concurrent commits that raced with the hydration query so
    /// newly committed documents are never cleared or hidden by a stale `Complete` snapshot.
    pub(crate) async fn ensure_hydrated(&self) -> Result<(), IndexError> {
        {
            let cache = self
                .cache
                .lock()
                .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
            if !cache.needs_hydration() {
                return Ok(());
            }
        }

        let _hydrate_guard = self.hydrate_lock.lock().await;
        const MAX_HYDRATE_ATTEMPTS: usize = 3;

        for attempt in 0..MAX_HYDRATE_ATTEMPTS {
            let (capacity, start_epoch) = {
                let cache = self
                    .cache
                    .lock()
                    .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
                if !cache.needs_hydration() {
                    return Ok(());
                }
                (cache.capacity, cache.write_epoch)
            };

            let limit = capacity.saturating_add(1);
            let query = Query::from(format!("SELECT TOP {limit} * FROM c"));
            let docs: Vec<CosmosDoc> = self.query_committed(query).await?;
            let complete = docs.len() <= capacity;

            let mut cache = self
                .cache
                .lock()
                .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
            if !cache.needs_hydration() {
                return Ok(());
            }
            if cache.write_epoch == start_epoch {
                cache.finish_hydration(docs, complete);
                return Ok(());
            }
            if attempt + 1 == MAX_HYDRATE_ATTEMPTS {
                // Continuous concurrent writes raced with hydration: keep newer entries
                // intact and fall back to Partial mode instead of marking Complete.
                cache.finish_hydration_partial_merge(docs);
                return Ok(());
            }
        }
        Ok(())
    }

    pub(crate) fn clear_cache(&self) -> Result<(), IndexError> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
        cache.clear();
        Ok(())
    }

    pub(crate) fn outbox_floor(&self) -> Result<Option<u64>, IndexError> {
        let cache = self
            .cache
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
        Ok(cache.outbox_floor())
    }

    pub(crate) fn advance_outbox_floor(&self, retain_from: u64) -> Result<(), IndexError> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
        cache.advance_outbox_floor(retain_from);
        Ok(())
    }

    pub(crate) fn apply_committed_cache_updates(
        &self,
        updates: Vec<(String, Option<CosmosDoc>)>,
        outbox_floor: Option<u64>,
    ) -> Result<(), IndexError> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
        if !updates.is_empty() {
            cache.bump_write_epoch();
        }
        if let Some(floor) = outbox_floor {
            cache.advance_outbox_floor(floor);
        }
        for (id, doc_opt) in updates {
            if let Some(CosmosDoc {
                body: DocBody::Outbox { sequence, .. },
                ..
            }) = &doc_opt
            {
                if let Ok(seq) = sequence.parse::<u64>() {
                    cache.note_outbox_committed_upsert(seq);
                }
            }
            cache.put(id, doc_opt);
        }
        Ok(())
    }

    /// Returns true if `CommittedDocCache` already holds an identical committed document
    /// for `id`, allowing `commit()` to skip redundant Cosmos DB upserts.
    fn is_identical_committed(&self, id: &str, doc: &CosmosDoc) -> Result<bool, IndexError> {
        let cache = self
            .cache
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
        if !cache.is_enabled() {
            return Ok(false);
        }
        Ok(matches!(
            cache.entries.get(id),
            Some((Some(existing), _)) if existing == doc
        ))
    }

    /// Filter committed documents directly from memory when the partition is completely hydrated.
    /// Returns `Ok(None)` if the cache is disabled or only partially hydrated.
    pub(crate) async fn try_filter_complete_committed(
        &self,
        predicate: impl Fn(&CosmosDoc) -> bool,
    ) -> Result<Option<Vec<CosmosDoc>>, IndexError> {
        self.ensure_hydrated().await?;
        let cache = self
            .cache
            .lock()
            .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
        Ok(cache.filter_complete(predicate))
    }

    // --- Cosmos DB single-partition data helpers ---

    /// Point-read a committed document (checking the committed LRU cache first), returning `Ok(None)` on 404.
    pub(crate) async fn read_committed(&self, id: &str) -> Result<Option<CosmosDoc>, IndexError> {
        self.ensure_hydrated().await?;
        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
            if let Some(hit) = cache.get(id) {
                return Ok(hit);
            }
        }

        let doc = read_item_opt::<CosmosDoc>(&self.container, &self.partition_key, id)
            .await
            .map_err(|e| IndexError::other(SessionStateError(e)))?;

        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
            cache.put(id.to_string(), doc.clone());
        }

        Ok(doc)
    }

    /// Check whether a document ID currently exists in committed Cosmos DB state.
    pub(crate) async fn exists_committed(&self, id: &str) -> Result<bool, IndexError> {
        Ok(self.read_committed(id).await?.is_some())
    }

    /// Point-read with read-your-own-writes against the required active session buffer.
    pub(crate) async fn read_with_buffer(&self, id: &str) -> Result<Option<CosmosDoc>, IndexError> {
        match self.with_active_buffer_ref_required(|buf| buf.get(id))? {
            BufferReadResult::Found(doc) => Ok(Some(doc)),
            BufferReadResult::KeyDeleted => Ok(None),
            BufferReadResult::NotInBuffer => self.read_committed(id).await,
        }
    }

    /// Point-read checking the session buffer if active, otherwise reading committed state directly.
    pub(crate) async fn read_maybe_buffered(
        &self,
        id: &str,
    ) -> Result<Option<CosmosDoc>, IndexError> {
        let buf_result = {
            let guard = self.lock()?;
            match guard.as_ref() {
                Some(buf) => buf.get(id),
                None => BufferReadResult::NotInBuffer,
            }
        };
        match buf_result {
            BufferReadResult::Found(doc) => Ok(Some(doc)),
            BufferReadResult::KeyDeleted => Ok(None),
            BufferReadResult::NotInBuffer => self.read_committed(id).await,
        }
    }

    /// Execute a single-partition SQL query against this query's partition (`pk = query_id`).
    pub(crate) async fn query_committed<T: DeserializeOwned + Send + 'static>(
        &self,
        query: Query,
    ) -> Result<Vec<T>, IndexError> {
        query_partition(&self.container, &self.partition_key, query)
            .await
            .map_err(|e| IndexError::other(SessionStateError(e)))
    }

    /// Query committed documents, serving from memory when the partition is completely hydrated,
    /// and merge with the required active session buffer.
    pub(crate) async fn query_docs_with_buffer(
        &self,
        query: Query,
        predicate: impl Fn(&CosmosDoc) -> bool,
    ) -> Result<Vec<CosmosDoc>, IndexError> {
        let committed = match self.try_filter_complete_committed(&predicate).await? {
            Some(docs) => docs,
            None => self.query_committed::<CosmosDoc>(query).await?,
        };
        self.with_active_buffer_ref_required(|buf| buf.overlay_docs(committed, predicate))
    }

    /// Query committed documents, serving from memory when completely hydrated,
    /// and merge with the session buffer if one is active.
    pub(crate) async fn query_docs_maybe_buffered(
        &self,
        query: Query,
        predicate: impl Fn(&CosmosDoc) -> bool,
    ) -> Result<Vec<CosmosDoc>, IndexError> {
        let committed = match self.try_filter_complete_committed(&predicate).await? {
            Some(docs) => docs,
            None => self.query_committed::<CosmosDoc>(query).await?,
        };
        let guard = self.lock()?;
        match guard.as_ref() {
            Some(buf) => Ok(buf.overlay_docs(committed, predicate)),
            None => Ok(committed),
        }
    }

    /// Standalone upsert of a single document outside a session.
    pub(crate) async fn upsert_committed(&self, doc: &CosmosDoc) -> Result<(), IndexError> {
        self.ensure_hydrated().await?;
        self.container
            .upsert_item(self.partition_key.clone(), &doc.id, doc, None)
            .await
            .map_err(IndexError::other)?;
        self.apply_committed_cache_updates(vec![(doc.id.clone(), Some(doc.clone()))], None)?;
        Ok(())
    }

    /// Standalone delete of a single document outside a session (ignores 404).
    pub(crate) async fn delete_committed_ignore_missing(&self, id: &str) -> Result<(), IndexError> {
        self.ensure_hydrated().await?;
        delete_item_ignore_missing(&self.container, &self.partition_key, id)
            .await
            .map(|_| ())
            .map_err(|e| IndexError::other(SessionStateError(e)))?;
        self.apply_committed_cache_updates(vec![(id.to_string(), None)], None)?;
        Ok(())
    }

    /// Delete all documents in this query's partition whose `docType` is in `doc_types`.
    pub(crate) async fn clear_doc_types(&self, doc_types: &[&str]) -> Result<(), IndexError> {
        if doc_types.is_empty() {
            return Ok(());
        }

        self.ensure_hydrated().await?;

        let complete_ids = {
            let cache = self
                .cache
                .lock()
                .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
            cache.ids_matching_doc_types_if_complete(doc_types)
        };

        if let Some(ids) = complete_ids {
            if ids.is_empty() {
                return Ok(());
            }
            let ops: Vec<CommitOp> = ids.iter().map(|id| CommitOp::delete(id.clone())).collect();
            if let Err(err) = self.execute_commit_ops_lenient_deletes(ops).await {
                let _ = self.clear_cache();
                return Err(err);
            }
            let mut cache = self
                .cache
                .lock()
                .map_err(|e| IndexError::other(PoisonError(e.to_string())))?;
            cache.remove_ids(&ids);
            if doc_types.contains(&crate::document::doc_type::OUTBOX) {
                cache.outbox_floor = None;
            }
            return Ok(());
        }

        let placeholders: Vec<String> = (0..doc_types.len()).map(|i| format!("@t{i}")).collect();
        let sql = format!(
            "SELECT c.id FROM c WHERE c.docType IN ({})",
            placeholders.join(", ")
        );
        let mut query = Query::from(sql);
        for (i, dt) in doc_types.iter().enumerate() {
            query = query
                .with_parameter(format!("@t{i}"), *dt)
                .map_err(IndexError::other)?;
        }

        let ids: Vec<IdOnly> = self.query_committed(query).await?;
        let _ = self.clear_cache();
        if ids.is_empty() {
            return Ok(());
        }

        let ops: Vec<CommitOp> = ids
            .into_iter()
            .map(|row| CommitOp::delete(row.id))
            .collect();
        self.execute_commit_ops_lenient_deletes(ops).await
    }

    /// Execute a list of resolved operations using single-partition `TransactionalBatch`.
    ///
    /// By default (`allow_chunked_commits == false`), rejects commits exceeding
    /// 100 ops or ~1.8 MB before issuing any writes to preserve strict atomicity.
    /// When `allow_chunked_commits == true`, splits into sequential batches with
    /// a warning log (checkpoints/metadata are ordered in the final chunk).
    pub(crate) async fn execute_commit_ops(&self, ops: Vec<CommitOp>) -> Result<(), IndexError> {
        let batch_ops: Vec<BatchOp> = ops.into_iter().map(|op| op.0).collect();
        let result = if self.allow_chunked_commits {
            execute_batch_ops(
                &self.container,
                &self.partition_key,
                batch_ops,
                self.query_id.as_ref(),
            )
            .await
        } else {
            execute_atomic_batch_ops(
                &self.container,
                &self.partition_key,
                batch_ops,
                self.query_id.as_ref(),
            )
            .await
        };
        result.map_err(|e| IndexError::other(SessionStateError(e)))
    }

    /// Execute delete/clear batches where concurrent/missing 404 items are tolerated.
    pub(crate) async fn execute_commit_ops_lenient_deletes(
        &self,
        ops: Vec<CommitOp>,
    ) -> Result<(), IndexError> {
        let batch_ops: Vec<BatchOp> = ops.into_iter().map(|op| op.0).collect();
        execute_batch_ops_lenient_deletes(
            &self.container,
            &self.partition_key,
            batch_ops,
            self.query_id.as_ref(),
        )
        .await
        .map(|_| ())
        .map_err(|e| IndexError::other(SessionStateError(e)))
    }
}

impl Drop for CosmosSessionState {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            if inner.depth > 0 {
                log::warn!(
                    "CosmosSessionState dropped with depth {} — rolling back",
                    inner.depth
                );
                inner.depth = 0;
            }
            if inner.buffer.is_some() {
                log::warn!("CosmosSessionState dropped with active session — rolling back");
            }
            let _ = inner.buffer.take();
        }
    }
}

/// `SessionControl` implementation backed by [`CosmosSessionState`].
pub struct CosmosSessionControl {
    state: Arc<CosmosSessionState>,
}

impl CosmosSessionControl {
    pub fn new(state: Arc<CosmosSessionState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl SessionControl for CosmosSessionControl {
    async fn begin(&self) -> Result<(), IndexError> {
        self.state.begin()
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.state.commit().await
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.state.rollback()
    }
}

#[derive(Debug)]
struct PoisonError(String);

impl std::fmt::Display for PoisonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mutex poisoned: {}", self.0)
    }
}

impl std::error::Error for PoisonError {}

#[derive(Debug)]
struct SessionStateError(String);

impl std::fmt::Display for SessionStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SessionStateError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::DocBody;

    fn sample_doc(id: &str, val: &str) -> CosmosDoc {
        CosmosDoc::new(
            id,
            "q1",
            DocBody::CheckpointMeta {
                value: val.to_string(),
            },
        )
    }

    #[test]
    fn write_buffer_read_your_own_writes_and_deletes() {
        let mut buf = WriteBuffer::new();
        assert_eq!(buf.get("a"), BufferReadResult::NotInBuffer);

        let doc_a = sample_doc("a", "1");
        buf.upsert(doc_a.clone());
        assert_eq!(buf.get("a"), BufferReadResult::Found(doc_a));

        buf.delete("a".to_string(), DeletePersistence::CheckBeforeCommit);
        assert_eq!(buf.get("a"), BufferReadResult::KeyDeleted);

        // Re-upserting after delete returns Found
        let doc_a2 = sample_doc("a", "2");
        buf.upsert(doc_a2.clone());
        assert_eq!(buf.get("a"), BufferReadResult::Found(doc_a2));
    }

    #[test]
    fn write_buffer_overlay_replaces_removes_and_appends() {
        let committed = vec![sample_doc("a", "old_a"), sample_doc("b", "old_b")];
        let mut buf = WriteBuffer::new();
        buf.upsert(sample_doc("a", "new_a"));
        buf.delete("b".to_string(), DeletePersistence::ConfirmedPersisted);
        buf.upsert(sample_doc("c", "new_c"));

        let mut merged = buf.overlay_docs(committed, |d| {
            matches!(d.body, DocBody::CheckpointMeta { .. })
        });
        merged.sort_by(|x, y| x.id.cmp(&y.id));

        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0], sample_doc("a", "new_a"));
        assert_eq!(merged[1], sample_doc("c", "new_c"));
    }

    #[test]
    fn write_buffer_delete_persistence_merges_safely() {
        let mut buf = WriteBuffer::new();
        // Upsert followed by delete without prior knowledge -> CheckBeforeCommit
        buf.upsert(sample_doc("x", "1"));
        buf.delete("x".to_string(), DeletePersistence::NeverPersisted);
        let ops = buf.drain_ops();
        assert!(matches!(
            ops[0].1,
            BufferedOp::Delete(DeletePersistence::CheckBeforeCommit)
        ));

        // Direct NeverPersisted delete stays NeverPersisted
        buf.delete("y".to_string(), DeletePersistence::NeverPersisted);
        let ops = buf.drain_ops();
        assert!(matches!(
            ops[0].1,
            BufferedOp::Delete(DeletePersistence::NeverPersisted)
        ));

        // ConfirmedPersisted delete stays ConfirmedPersisted
        buf.delete("z".to_string(), DeletePersistence::ConfirmedPersisted);
        let ops = buf.drain_ops();
        assert!(matches!(
            ops[0].1,
            BufferedOp::Delete(DeletePersistence::ConfirmedPersisted)
        ));
    }

    #[test]
    fn drain_ops_orders_checkpoints_after_index_and_output_writes() {
        let mut buf = WriteBuffer::new();
        buf.upsert(sample_doc("cp:src:abc", "1"));
        buf.upsert(sample_doc("meta:result_seq", "2"));
        buf.upsert(sample_doc("ob:00000000000000000001", "3"));
        buf.upsert(sample_doc("lr:42", "4"));
        buf.upsert(sample_doc("el:xyz", "5"));
        buf.upsert(sample_doc("acc:1", "6"));

        let ids: Vec<String> = buf.drain_ops().into_iter().map(|(id, _)| id).collect();
        assert_eq!(
            ids,
            vec![
                "acc:1",
                "el:xyz",
                "lr:42",
                "ob:00000000000000000001",
                "cp:src:abc",
                "meta:result_seq",
            ]
        );
    }

    #[test]
    fn committed_doc_cache_lru_eviction_negative_hits_and_outbox_floor() {
        let mut cache = CommittedDocCache::new(2);
        assert_eq!(cache.get("a"), None);

        cache.put("a".into(), Some(sample_doc("a", "1")));
        cache.put("b".into(), None); // cached 404
        assert_eq!(cache.get("a"), Some(Some(sample_doc("a", "1"))));
        assert_eq!(cache.get("b"), Some(None));

        // Touching "a" makes "b" the LRU entry; inserting "c" evicts "b".
        assert_eq!(cache.get("a"), Some(Some(sample_doc("a", "1"))));
        cache.put("c".into(), Some(sample_doc("c", "3")));
        assert_eq!(cache.get("b"), None);
        assert_eq!(cache.get("a"), Some(Some(sample_doc("a", "1"))));
        assert_eq!(cache.get("c"), Some(Some(sample_doc("c", "3"))));

        // Outbox floor advances monotonically and lowers if an older seq is committed.
        assert_eq!(cache.outbox_floor(), None);
        cache.advance_outbox_floor(10);
        assert_eq!(cache.outbox_floor(), Some(10));
        cache.advance_outbox_floor(5);
        assert_eq!(cache.outbox_floor(), Some(10));
        cache.note_outbox_committed_upsert(7);
        assert_eq!(cache.outbox_floor(), Some(7));

        cache.clear();
        assert_eq!(cache.get("a"), None);
        assert_eq!(cache.outbox_floor(), None);
    }

    #[test]
    fn committed_doc_cache_partial_merge_preserves_concurrent_commits_and_avoids_false_404() {
        let mut cache = CommittedDocCache::new(8);
        assert!(cache.needs_hydration());
        let start_epoch = cache.write_epoch;

        // Simulate a concurrent commit landing while hydration query was in flight.
        cache.bump_write_epoch();
        cache.put("newer".into(), Some(sample_doc("newer", "v2")));
        assert_ne!(cache.write_epoch, start_epoch);

        // Stale hydration snapshot has an older version of "newer" and an existing doc "old".
        cache.finish_hydration_partial_merge(vec![
            sample_doc("newer", "v1-stale"),
            sample_doc("old", "v1"),
        ]);

        // Must be Partial (NOT Complete), preserve "newer" v2, merge "old", and return None
        // (cache miss -> query Cosmos) for unknown keys instead of false Some(None) 404.
        assert_eq!(cache.hydration, HydrationState::Partial);
        assert_eq!(cache.get("newer"), Some(Some(sample_doc("newer", "v2"))));
        assert_eq!(cache.get("old"), Some(Some(sample_doc("old", "v1"))));
        assert_eq!(cache.get("unknown-committed"), None);
    }
}
