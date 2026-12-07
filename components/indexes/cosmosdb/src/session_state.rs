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

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::{PartitionKey, Query};
use drasi_core::interface::{IndexError, SessionControl};
use drasi_cosmosdb_common::{
    delete_item_ignore_missing, execute_atomic_batch_ops, execute_batch_ops,
    execute_batch_ops_lenient_deletes, exists_item, query_partition, read_item_opt, BatchOp,
};
use serde::de::DeserializeOwned;

use crate::document::{CosmosDoc, IdOnly};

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
        BatchOp::upsert(&doc)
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
}

impl WriteBuffer {
    pub(crate) fn new() -> Self {
        Self {
            ops: HashMap::new(),
        }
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

/// Shared session state for Cosmos DB session-scoped transactions.
///
/// Supports nested `begin()` / `commit()` calls via a depth counter so `drasi-lib`
/// can wrap `drasi-core`'s inner session in a single outer transaction.
pub struct CosmosSessionState {
    query_id: Arc<str>,
    partition_key: PartitionKey,
    container: ContainerClient,
    allow_chunked_commits: bool,
    inner: Mutex<SessionInner>,
}

impl CosmosSessionState {
    pub fn new(query_id: &str, container: ContainerClient) -> Self {
        Self {
            query_id: Arc::from(query_id),
            partition_key: PartitionKey::from(query_id.to_string()),
            container,
            allow_chunked_commits: false,
            inner: Mutex::new(SessionInner {
                buffer: None,
                depth: 0,
            }),
        }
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

        let raw_ops = buffer.drain_ops();
        if raw_ops.is_empty() {
            return Ok(());
        }

        let mut commit_ops = Vec::with_capacity(raw_ops.len());
        for (id, op) in raw_ops {
            match op {
                BufferedOp::Upsert(doc) => {
                    commit_ops.push(CommitOp::upsert(doc)?);
                }
                BufferedOp::Delete(DeletePersistence::ConfirmedPersisted) => {
                    commit_ops.push(CommitOp::delete(id));
                }
                BufferedOp::Delete(DeletePersistence::NeverPersisted) => {
                    // Never existed in Cosmos DB — skip.
                }
                BufferedOp::Delete(DeletePersistence::CheckBeforeCommit) => {
                    if self.exists_committed(&id).await? {
                        commit_ops.push(CommitOp::delete(id));
                    }
                }
            }
        }

        self.execute_commit_ops(commit_ops).await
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

    // --- Cosmos DB single-partition data helpers ---

    /// Point-read a committed document from Cosmos DB, returning `Ok(None)` on 404.
    pub(crate) async fn read_committed(&self, id: &str) -> Result<Option<CosmosDoc>, IndexError> {
        read_item_opt(&self.container, &self.partition_key, id)
            .await
            .map_err(|e| IndexError::other(SessionStateError(e)))
    }

    /// Check whether a document ID currently exists in committed Cosmos DB state.
    pub(crate) async fn exists_committed(&self, id: &str) -> Result<bool, IndexError> {
        exists_item(&self.container, &self.partition_key, id)
            .await
            .map_err(|e| IndexError::other(SessionStateError(e)))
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

    /// Query committed documents and merge with the required active session buffer.
    pub(crate) async fn query_docs_with_buffer(
        &self,
        query: Query,
        predicate: impl Fn(&CosmosDoc) -> bool,
    ) -> Result<Vec<CosmosDoc>, IndexError> {
        let committed = self.query_committed::<CosmosDoc>(query).await?;
        self.with_active_buffer_ref_required(|buf| buf.overlay_docs(committed, predicate))
    }

    /// Query committed documents and merge with the session buffer if one is active.
    pub(crate) async fn query_docs_maybe_buffered(
        &self,
        query: Query,
        predicate: impl Fn(&CosmosDoc) -> bool,
    ) -> Result<Vec<CosmosDoc>, IndexError> {
        let committed = self.query_committed::<CosmosDoc>(query).await?;
        let guard = self.lock()?;
        match guard.as_ref() {
            Some(buf) => Ok(buf.overlay_docs(committed, predicate)),
            None => Ok(committed),
        }
    }

    /// Standalone upsert of a single document outside a session.
    pub(crate) async fn upsert_committed(&self, doc: &CosmosDoc) -> Result<(), IndexError> {
        self.container
            .upsert_item(self.partition_key.clone(), &doc.id, doc, None)
            .await
            .map_err(IndexError::other)?;
        Ok(())
    }

    /// Standalone delete of a single document outside a session (ignores 404).
    pub(crate) async fn delete_committed_ignore_missing(&self, id: &str) -> Result<(), IndexError> {
        delete_item_ignore_missing(&self.container, &self.partition_key, id)
            .await
            .map(|_| ())
            .map_err(|e| IndexError::other(SessionStateError(e)))
    }

    /// Delete all documents in this query's partition whose `docType` is in `doc_types`.
    pub(crate) async fn clear_doc_types(&self, doc_types: &[&str]) -> Result<(), IndexError> {
        if doc_types.is_empty() {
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
}
