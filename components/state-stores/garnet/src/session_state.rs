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

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
};

use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_core::interface::{IndexError, SessionControl};
use redis::{aio::MultiplexedConnection, Pipeline, ToRedisArgs};

/// Result of checking the write buffer for a key/field.
///
/// Three-state enum to distinguish between "buffer has the value",
/// "key was explicitly deleted in buffer", and "buffer has no info".
#[derive(Debug)]
pub(crate) enum BufferReadResult<T> {
    /// Buffer has the value — use it directly.
    Found(T),
    /// Key was explicitly deleted in this session — return None to caller.
    KeyDeleted,
    /// Buffer has no info for this key — fall through to Redis.
    NotInBuffer,
}

/// State of a single key in the write buffer.
enum KeyState {
    /// Key was DEL'd in this session.
    Deleted,
    /// GET/SET string — always absolute values, never deltas.
    StringValue(Vec<u8>),
    /// HGET/HSET hash — `None` field value means field was deleted.
    Hash {
        fields: HashMap<String, Option<Vec<u8>>>,
    },
    /// SADD/SREM set — delta-based tracking.
    Set {
        added: HashSet<Vec<u8>>,
        removed: HashSet<Vec<u8>>,
    },
    /// ZADD/ZREM sorted set — delta-based tracking.
    SortedSet {
        added: HashMap<Vec<u8>, f64>,
        removed: HashSet<Vec<u8>>,
    },
}

/// Deltas for a buffered set, used by callers that need to merge with Redis.
#[derive(Debug)]
pub(crate) struct SetDeltas {
    pub added: HashSet<Vec<u8>>,
    pub removed: HashSet<Vec<u8>>,
    /// When true, the key was DEL'd then re-added within this session.
    /// Callers must not fall through to Redis for members not in `added`/`removed`.
    pub full_replace: bool,
}

/// Deltas for a buffered sorted set, used by callers that need to merge with Redis.
#[derive(Debug)]
pub(crate) struct SortedSetDeltas {
    pub added: HashMap<Vec<u8>, f64>,
    pub removed: HashSet<Vec<u8>>,
    /// When true, the key was DEL'd then re-added within this session.
    /// Callers must not fall through to Redis for members not in `added`/`removed`.
    pub full_replace: bool,
}

/// In-memory write buffer that intercepts all reads and writes during a session.
///
/// Models Redis data types with delta-based tracking. On commit, the buffer
/// is drained into a single atomic Redis pipeline (MULTI/EXEC).
pub(crate) struct WriteBuffer {
    keys: HashMap<String, KeyState>,
    /// Keys that were DEL'd at some point during this session. A subsequent
    /// write (set_add, hash_set, …) overwrites `KeyState::Deleted` in `keys`,
    /// but we still need to emit `DEL key` on commit so stale Redis members
    /// are removed before the new state is applied.
    cleared_keys: HashSet<String>,
}

impl WriteBuffer {
    pub(crate) fn hash_keys_with_field(&self, prefix: &str, field: &str) -> Vec<String> {
        self.keys
            .iter()
            .filter_map(|(key, state)| match state {
                KeyState::Hash { fields }
                    if key.starts_with(prefix) && fields.contains_key(field) =>
                {
                    Some(key.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn new() -> Self {
        Self {
            keys: HashMap::new(),
            cleared_keys: HashSet::new(),
        }
    }

    // --- String operations ---

    pub(crate) fn string_set(&mut self, key: String, value: Vec<u8>) {
        self.keys.insert(key, KeyState::StringValue(value));
    }

    pub(crate) fn string_get(&self, key: &str) -> BufferReadResult<Vec<u8>> {
        match self.keys.get(key) {
            Some(KeyState::StringValue(v)) => BufferReadResult::Found(v.clone()),
            Some(KeyState::Deleted) => BufferReadResult::KeyDeleted,
            _ => BufferReadResult::NotInBuffer,
        }
    }

    // --- Hash operations ---

    pub(crate) fn hash_set(&mut self, key: String, field: &str, value: Vec<u8>) {
        match self.keys.get_mut(&key) {
            Some(KeyState::Hash { fields }) => {
                fields.insert(field.to_string(), Some(value));
            }
            _ => {
                let mut fields = HashMap::new();
                fields.insert(field.to_string(), Some(value));
                self.keys.insert(key, KeyState::Hash { fields });
            }
        }
    }

    pub(crate) fn hash_get(&self, key: &str, field: &str) -> BufferReadResult<Vec<u8>> {
        match self.keys.get(key) {
            Some(KeyState::Hash { fields }) => match fields.get(field) {
                Some(Some(v)) => BufferReadResult::Found(v.clone()),
                Some(None) => BufferReadResult::KeyDeleted, // field was deleted
                None => {
                    if self.cleared_keys.contains(key) {
                        // Key was DEL'd then re-added as hash — field not in the
                        // new hash means it doesn't exist.
                        BufferReadResult::KeyDeleted
                    } else {
                        BufferReadResult::NotInBuffer // field not in buffer
                    }
                }
            },
            Some(KeyState::Deleted) => BufferReadResult::KeyDeleted,
            _ => BufferReadResult::NotInBuffer,
        }
    }

    pub(crate) fn hash_del(&mut self, key: String, field: &str) {
        match self.keys.get_mut(&key) {
            Some(KeyState::Hash { fields }) => {
                fields.insert(field.to_string(), None);
            }
            _ => {
                let mut fields = HashMap::new();
                fields.insert(field.to_string(), None);
                self.keys.insert(key, KeyState::Hash { fields });
            }
        }
    }

    // --- Set operations ---

    pub(crate) fn set_add(&mut self, key: String, member: Vec<u8>) {
        match self.keys.get_mut(&key) {
            Some(KeyState::Set { added, removed }) => {
                removed.remove(&member);
                added.insert(member);
            }
            _ => {
                let mut added = HashSet::new();
                added.insert(member);
                self.keys.insert(
                    key,
                    KeyState::Set {
                        added,
                        removed: HashSet::new(),
                    },
                );
            }
        }
    }

    pub(crate) fn set_remove(&mut self, key: String, member: Vec<u8>) {
        match self.keys.get_mut(&key) {
            Some(KeyState::Set { added, removed }) => {
                // Redis can have the member too: a session can add what it removed.
                added.remove(&member);
                removed.insert(member);
            }
            Some(KeyState::Deleted) => {
                // Key was deleted — nothing to remove
            }
            _ => {
                let mut removed = HashSet::new();
                removed.insert(member);
                self.keys.insert(
                    key,
                    KeyState::Set {
                        added: HashSet::new(),
                        removed,
                    },
                );
            }
        }
    }

    /// Checks if a member is in the buffer's added set.
    /// Returns `Found(true)` if added, `Found(false)` if removed or key deleted,
    /// `NotInBuffer` if the buffer has no info.
    pub(crate) fn set_is_member(&self, key: &str, member: &[u8]) -> BufferReadResult<bool> {
        match self.keys.get(key) {
            Some(KeyState::Set { added, removed }) => {
                if added.contains(member) {
                    BufferReadResult::Found(true)
                } else if removed.contains(member) {
                    BufferReadResult::Found(false)
                } else if self.cleared_keys.contains(key) {
                    // Key was DEL'd then re-added as a set — member not in
                    // added/removed means it doesn't exist in the new set.
                    BufferReadResult::Found(false)
                } else {
                    BufferReadResult::NotInBuffer
                }
            }
            Some(KeyState::Deleted) => BufferReadResult::KeyDeleted,
            _ => BufferReadResult::NotInBuffer,
        }
    }

    /// Returns set deltas for merging with Redis results.
    /// Returns `None` if the key is not tracked as a set in the buffer.
    pub(crate) fn set_get_deltas(&self, key: &str) -> BufferReadResult<SetDeltas> {
        match self.keys.get(key) {
            Some(KeyState::Set { added, removed }) => BufferReadResult::Found(SetDeltas {
                added: added.clone(),
                removed: removed.clone(),
                full_replace: self.cleared_keys.contains(key),
            }),
            Some(KeyState::Deleted) => BufferReadResult::KeyDeleted,
            _ => BufferReadResult::NotInBuffer,
        }
    }

    // --- Sorted set operations ---

    pub(crate) fn zset_add(&mut self, key: String, member: Vec<u8>, score: f64) {
        match self.keys.get_mut(&key) {
            Some(KeyState::SortedSet { added, removed }) => {
                removed.remove(&member);
                added.insert(member, score);
            }
            _ => {
                let mut added = HashMap::new();
                added.insert(member, score);
                self.keys.insert(
                    key,
                    KeyState::SortedSet {
                        added,
                        removed: HashSet::new(),
                    },
                );
            }
        }
    }

    pub(crate) fn zset_remove(&mut self, key: String, member: Vec<u8>) {
        match self.keys.get_mut(&key) {
            Some(KeyState::SortedSet { added, removed }) => {
                // Redis can have the member too: a session can add what it removed.
                added.remove(&member);
                removed.insert(member);
            }
            Some(KeyState::Deleted) => {
                // Key was deleted — nothing to remove
            }
            _ => {
                let mut removed = HashSet::new();
                removed.insert(member);
                self.keys.insert(
                    key,
                    KeyState::SortedSet {
                        added: HashMap::new(),
                        removed,
                    },
                );
            }
        }
    }

    /// Returns sorted set deltas for merging with Redis results.
    pub(crate) fn zset_get_deltas(&self, key: &str) -> BufferReadResult<SortedSetDeltas> {
        match self.keys.get(key) {
            Some(KeyState::SortedSet { added, removed }) => {
                BufferReadResult::Found(SortedSetDeltas {
                    added: added.clone(),
                    removed: removed.clone(),
                    full_replace: self.cleared_keys.contains(key),
                })
            }
            Some(KeyState::Deleted) => BufferReadResult::KeyDeleted,
            _ => BufferReadResult::NotInBuffer,
        }
    }

    // --- Key-level operations ---

    pub(crate) fn del(&mut self, key: String) {
        self.cleared_keys.insert(key.clone());
        self.keys.insert(key, KeyState::Deleted);
    }

    /// Deletes every key that begins with `prefix`: the `committed` ones, and those
    /// that this session has written.
    fn clear(&mut self, prefix: &str, committed: Vec<String>) {
        let written = self.keys.keys().filter(|key| key.starts_with(prefix));
        let written: Vec<_> = written.cloned().collect();
        for key in committed.into_iter().chain(written) {
            self.del(key);
        }
    }

    /// Drains the buffer into a Redis pipeline for atomic execution.
    ///
    /// For keys that went through `Deleted` → new state within a single session,
    /// the `Deleted` variant was overwritten by the subsequent write. We track
    /// these in `cleared_keys` so we can emit `DEL key` before applying the new
    /// state, ensuring stale Redis members/fields are removed.
    pub(crate) fn drain_into_pipeline(&mut self, pipeline: &mut Pipeline) {
        let cleared = std::mem::take(&mut self.cleared_keys);

        for (key, state) in self.keys.drain() {
            match state {
                KeyState::Deleted => {
                    pipeline.del(&key).ignore();
                }
                KeyState::StringValue(v) => {
                    // SET is a full overwrite — no DEL needed even for cleared keys.
                    pipeline.cmd("SET").arg(&key).arg(v).ignore();
                }
                KeyState::Hash { fields } => {
                    // If this key was DEL'd then rewritten, clear stale fields first.
                    if cleared.contains(&key) {
                        pipeline.del(&key).ignore();
                    }

                    let mut set_fields: Vec<(String, Vec<u8>)> = Vec::new();
                    let mut del_fields: Vec<String> = Vec::new();

                    for (field, value) in fields {
                        match value {
                            Some(v) => set_fields.push((field, v)),
                            None => del_fields.push(field),
                        }
                    }

                    if !set_fields.is_empty() {
                        let mut cmd = redis::cmd("HSET");
                        cmd.arg(&key);
                        for (field, value) in set_fields {
                            cmd.arg(field).arg(value);
                        }
                        pipeline.add_command(cmd).ignore();
                    }

                    if !del_fields.is_empty() {
                        let mut cmd = redis::cmd("HDEL");
                        cmd.arg(&key);
                        for field in del_fields {
                            cmd.arg(field);
                        }
                        pipeline.add_command(cmd).ignore();
                    }
                }
                KeyState::Set { added, removed } => {
                    // If this key was DEL'd then rewritten, clear stale members first.
                    if cleared.contains(&key) {
                        pipeline.del(&key).ignore();
                    } else if !removed.is_empty() {
                        // SREM before SADD to handle re-add after remove
                        let mut cmd = redis::cmd("SREM");
                        cmd.arg(&key);
                        for member in &removed {
                            cmd.arg(member.to_redis_args());
                        }
                        pipeline.add_command(cmd).ignore();
                    }
                    if !added.is_empty() {
                        let mut cmd = redis::cmd("SADD");
                        cmd.arg(&key);
                        for member in &added {
                            cmd.arg(member.to_redis_args());
                        }
                        pipeline.add_command(cmd).ignore();
                    }
                }
                KeyState::SortedSet { added, removed } => {
                    // If this key was DEL'd then rewritten, clear stale members first.
                    if cleared.contains(&key) {
                        pipeline.del(&key).ignore();
                    } else if !removed.is_empty() {
                        // ZREM before ZADD
                        let mut cmd = redis::cmd("ZREM");
                        cmd.arg(&key);
                        for member in &removed {
                            cmd.arg(member.to_redis_args());
                        }
                        pipeline.add_command(cmd).ignore();
                    }
                    if !added.is_empty() {
                        let mut cmd = redis::cmd("ZADD");
                        cmd.arg(&key);
                        for (member, score) in &added {
                            cmd.arg(*score).arg(member.to_redis_args());
                        }
                        pipeline.add_command(cmd).ignore();
                    }
                }
            }
        }
    }
}

/// Groups the active write buffer and nesting depth under a single mutex.
///
/// Invariants (enforced internally by begin/commit/rollback):
/// - `depth == 0` ↔ `buffer.is_none()` (no active session)
/// - `depth > 0`  ↔ `buffer.is_some()` (session active)
///
/// External callers access the buffer through narrow inherent methods
/// (`as_ref`, `as_mut`, `is_some`, `is_none`). `buffer` and `depth` are
/// private so crate-level code cannot desynchronize them (e.g., by taking
/// or replacing the buffer without adjusting depth).
pub(crate) struct SessionInner {
    buffer: Option<WriteBuffer>,
    depth: u32,
}

impl SessionInner {
    /// Returns a reference to the active buffer, if any.
    pub(crate) fn as_ref(&self) -> Option<&WriteBuffer> {
        self.buffer.as_ref()
    }

    /// Returns a mutable reference to the active buffer, if any.
    ///
    /// Callers mutate the buffer's contents (via its methods), but cannot
    /// replace or take the buffer itself — preserving the `depth`/`buffer`
    /// invariant.
    pub(crate) fn as_mut(&mut self) -> Option<&mut WriteBuffer> {
        self.buffer.as_mut()
    }

    /// Whether a session is active (buffer present).
    pub(crate) fn is_some(&self) -> bool {
        self.buffer.is_some()
    }
}

/// Shared session state for Garnet session-scoped transactions.
///
/// Holds a `SessionInner` (write buffer + nesting depth) behind a `Mutex`.
/// All Garnet index types (element, result, future_queue) share a single
/// `Arc<GarnetSessionState>` so that a session transaction spans all indexes atomically.
///
/// # Nested Transactions
///
/// Supports nesting via a depth counter. Only the outermost `begin()`/`commit()` pair
/// creates and commits the real write buffer. Inner calls are no-ops that
/// increment/decrement the depth counter. `rollback()` at any depth drops the buffer
/// and resets depth to 0.
///
/// The `connection` field is used solely for commit (MULTI/EXEC pipeline execution).
/// Each index keeps its own connection for non-session Redis reads.
pub struct GarnetSessionState {
    connection: MultiplexedConnection,
    inner: Mutex<SessionInner>,
    /// The graph partition every resource sharing this state belongs to,
    /// held open while any of them lives.
    _open: Option<crate::owners::Open>,
}

impl GarnetSessionState {
    /// Creates the session state over `connection`.
    pub fn new(connection: MultiplexedConnection) -> Self {
        Self::with_partition(connection, None)
    }

    /// Creates the session state of a graph bundle, which holds its
    /// partition open.
    pub(crate) fn holding(connection: MultiplexedConnection, open: crate::owners::Open) -> Self {
        Self::with_partition(connection, Some(open))
    }

    fn with_partition(
        connection: MultiplexedConnection,
        open: Option<crate::owners::Open>,
    ) -> Self {
        Self {
            connection,
            inner: Mutex::new(SessionInner {
                buffer: None,
                depth: 0,
            }),
            _open: open,
        }
    }

    /// Begin a new session-scoped transaction, or nest into an existing one.
    ///
    /// - If no session is active (depth == 0), creates a new `WriteBuffer`
    ///   and sets depth to 1.
    /// - If a session is already active (depth > 0), increments depth
    ///   without creating a new buffer (nested no-op).
    pub(crate) fn begin(&self) -> Result<(), IndexError> {
        let mut guard = self
            .inner
            .lock_checked("Garnet session state")
            .map_err(crate::failure::permanent)?;

        if guard.depth > 0 {
            guard.depth += 1;
            log::trace!("session begin: depth {} (nested no-op)", guard.depth);
            return Ok(());
        }

        debug_assert!(
            guard.buffer.is_none(),
            "depth==0 but buffer is Some — invariant violated"
        );
        guard.buffer = Some(WriteBuffer::new());
        guard.depth = 1;
        log::trace!("session begin: depth 1 (real buffer)");
        Ok(())
    }

    /// Commits the session-scoped transaction, or decrements the nesting depth.
    ///
    /// - If depth > 1, decrements depth (nested no-op).
    /// - If depth == 1, takes the buffer, drains it into an atomic Redis
    ///   pipeline (MULTI/EXEC), and executes it.
    /// - If depth == 0, returns an error (no active session).
    ///
    /// Note: the buffer is consumed before the pipeline executes. If the
    /// pipeline fails, the buffer cannot be retried — the caller must
    /// retry the entire source change.
    pub(crate) async fn commit(&self) -> Result<(), IndexError> {
        let buffer = {
            let mut guard = self
                .inner
                .lock_checked("Garnet session state")
                .map_err(crate::failure::permanent)?;

            match guard.depth {
                0 => {
                    return Err(crate::failure::permanent(SessionStateError(
                        "commit() called with no active session".to_string(),
                    )));
                }
                1 => {
                    // Real commit — depth 1 → 0
                    let buf = guard.buffer.take().ok_or_else(|| {
                        crate::failure::permanent(SessionStateError(
                            "commit() at depth 1 but no buffer present — invariant violated"
                                .to_string(),
                        ))
                    })?;
                    guard.depth = 0;
                    log::trace!("session commit: depth 1→0 (real commit)");
                    buf
                }
                n => {
                    // Nested commit — just decrement depth
                    guard.depth = n - 1;
                    log::trace!("session commit: depth {n}→{} (nested no-op)", n - 1);
                    return Ok(());
                }
            }
        }; // guard dropped here
        self.store(buffer).await
    }

    /// Writes a buffer in one atomic pipeline.
    async fn store(&self, mut buffer: WriteBuffer) -> Result<(), IndexError> {
        let mut pipeline = redis::pipe();
        pipeline.atomic();
        buffer.drain_into_pipeline(&mut pipeline);

        let mut con = self.connection.clone();
        pipeline
            .query_async::<()>(&mut con)
            .await
            .map_err(crate::failure::redis)
    }

    /// Deletes every key that begins with `prefix`, as a part of the open session, or
    /// at once when none is open.
    ///
    /// `prefix` has no character that a pattern of the server gives a meaning.
    pub(crate) async fn clear(&self, prefix: &str) -> Result<(), IndexError> {
        let is_in_session = self.lock()?.is_some();
        let committed = crate::owners::scan(&self.connection, &format!("{prefix}*")).await?;
        if is_in_session {
            self.with_active_buffer_required(|buffer| buffer.clear(prefix, committed))
        } else {
            let mut buffer = WriteBuffer::new();
            buffer.clear(prefix, committed);
            self.store(buffer).await
        }
    }

    /// Roll back the session-scoped transaction.
    ///
    /// At any depth > 0, resets depth to 0 and drops the write buffer.
    /// At depth 0, this is a no-op returning Ok.
    /// The no-op behavior at depth 0 is important for `SessionGuard::Drop` —
    /// after an inner rollback already cleared the buffer, the outer
    /// guard's drop must not error.
    pub(crate) fn rollback(&self) -> Result<(), IndexError> {
        let mut guard = self
            .inner
            .lock_checked("Garnet session state")
            .map_err(crate::failure::permanent)?;

        if guard.depth == 0 {
            return Ok(());
        }

        let prev_depth = guard.depth;
        guard.depth = 0;
        let _ = guard.buffer.take(); // Drop the buffer
        log::trace!("session rollback: depth {prev_depth}→0");
        Ok(())
    }

    /// Lock and return a guard providing access to the session inner state.
    ///
    /// The returned `SessionInner` implements `Deref<Target = Option<WriteBuffer>>`
    /// and `DerefMut`, so callers can use `guard.as_ref()`, `guard.as_mut()`,
    /// `guard.is_some()`, etc. directly.
    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, SessionInner>, IndexError> {
        self.inner
            .lock_checked("Garnet session state")
            .map_err(crate::failure::permanent)
    }

    /// Runs `f` against the active session buffer.
    ///
    /// Returns `Ok(Some(r))` when a session is active, `Ok(None)` when it is not.
    /// Callers fall back to a direct Redis write on `None`.
    pub(crate) fn with_active_buffer<R>(
        &self,
        f: impl FnOnce(&mut WriteBuffer) -> R,
    ) -> Result<Option<R>, IndexError> {
        let mut guard = self.lock()?;
        Ok(guard.as_mut().map(f))
    }

    /// Like [`with_active_buffer`], but errors if no session is active.
    ///
    /// Use this when the caller was created with session state: a missing
    /// buffer means the session rolled back, and falling through to a
    /// standalone Redis write would persist data the transaction aborted.
    pub(crate) fn with_active_buffer_required<R>(
        &self,
        f: impl FnOnce(&mut WriteBuffer) -> R,
    ) -> Result<R, IndexError> {
        self.with_active_buffer(f)?.ok_or_else(|| {
            crate::failure::permanent(std::io::Error::other(
                "operation requires an active session",
            ))
        })
    }
}

impl Drop for GarnetSessionState {
    fn drop(&mut self) {
        // Drop must never panic (panic-in-Drop can double-panic and abort the
        // process). Use get_mut() since &mut self guarantees exclusive access;
        // a poisoned lock is recovered so the buffer is still discarded.
        {
            let inner = self.inner.get_mut_recover();
            if inner.depth > 0 {
                log::warn!(
                    "GarnetSessionState dropped with depth {} — rolling back",
                    inner.depth
                );
                inner.depth = 0;
            }
            if inner.buffer.is_some() {
                log::warn!("GarnetSessionState dropped with active session — rolling back");
            }
            let _ = inner.buffer.take();
        }
    }
}

/// `SessionControl` implementation backed by `GarnetSessionState`.
///
/// Unlike RocksDB (which uses `spawn_blocking`), Garnet's `begin`/`rollback`
/// are sync (in-memory only) and `commit` is naturally async (Redis pipeline).
/// No `spawn_blocking` needed.
pub struct GarnetSessionControl {
    state: Arc<GarnetSessionState>,
}

impl GarnetSessionControl {
    /// Creates the session control over `state`.
    pub fn new(state: Arc<GarnetSessionState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl SessionControl for GarnetSessionControl {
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
pub(crate) struct SessionStateError(String);

impl std::fmt::Display for SessionStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "session state error: {}", self.0)
    }
}

impl std::error::Error for SessionStateError {}

#[cfg(test)]
mod tests;
