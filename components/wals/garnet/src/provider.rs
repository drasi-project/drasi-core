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

//! Garnet/Redis-backed [`WalProvider`] implementation.

use async_trait::async_trait;
use drasi_core::models::SourceChange;
use drasi_lib::{CapacityPolicy, WalError, WalProvider, WriteAheadLogConfig};
use drasi_wal_common::{decode_event, encode_event, validate_source_id};
use redis::aio::{ConnectionManager, MultiplexedConnection};
use redis::{cmd, AsyncCommands};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, OnceCell, RwLock};

/// Chunk size for `HMGET` batch reads during replay.
const READ_CHUNK_SIZE: usize = 512;

/// Maximum optimistic-transaction (`WATCH`/`MULTI`/`EXEC`) retries on
/// concurrent modification by another provider instance.
const MAX_WATCH_RETRIES: usize = 64;

/// Garnet/Redis-backed Write-Ahead Log provider.
///
/// Uses standard Sorted Set + Hash + String keys with cluster-safe hash tags
/// (`wal:{<source_id>}:*`) and `WATCH`/`MULTI`/`EXEC` optimistic transactions
/// (no Lua scripts required, keeping full compatibility with default Garnet
/// servers).
///
/// Note: Sorted-set scores are `f64`, which represent integers exactly up to
/// `2^53`. WAL sequence numbers are monotonic per source and will not reach
/// that bound in practice.
pub struct GarnetWalProvider {
    connection_string: String,
    key_prefix: Option<String>,
    client: redis::Client,
    connection: OnceCell<ConnectionManager>,
    states: Arc<RwLock<HashMap<String, Arc<SourceWalState>>>>,
    /// Serializes cold lifecycle transitions (`register` / `delete_wal`) so
    /// a concurrent `register` cannot interleave with an in-flight `delete_wal`
    /// `DEL`, without holding `self.states` across network I/O.
    lifecycle_lock: Mutex<()>,
}

struct SourceWalState {
    counter: AtomicU64,
    config: WriteAheadLogConfig,
    /// Dedicated connection for `WATCH`/`MULTI`/`EXEC` transactions for this
    /// source. Taken out during an append and returned only on clean completion,
    /// so transport errors or future cancellation drop any dirty `WATCH` state.
    tx_conn: Mutex<Option<MultiplexedConnection>>,
    /// Coordinates per-source read/write operations so `read_from` does not
    /// race with concurrent `prune_up_to` or eviction, and `append` capacity
    /// checks + `WATCH`/`MULTI`/`EXEC` commits are serialized per source.
    io_lock: RwLock<()>,
}

impl fmt::Debug for GarnetWalProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GarnetWalProvider")
            .field("key_prefix", &self.key_prefix)
            .field("connected", &self.connection.initialized())
            .finish_non_exhaustive()
    }
}

impl GarnetWalProvider {
    /// Create a new Garnet/Redis WAL provider.
    ///
    /// Validates the connection URL immediately; the underlying connection
    /// manager is established lazily on first operation (or eagerly via
    /// [`connect`](Self::connect)).
    pub fn new(connection_string: impl Into<String>) -> Result<Self, WalError> {
        let connection_string = connection_string.into();
        if connection_string.trim().is_empty() {
            return Err(WalError::InvalidConfig(
                "Garnet WAL connection string must not be empty".to_string(),
            ));
        }
        if !connection_string.starts_with("redis://") && !connection_string.starts_with("rediss://")
        {
            return Err(WalError::InvalidConfig(
                "Garnet WAL connection string must start with 'redis://' or 'rediss://'"
                    .to_string(),
            ));
        }

        let client = redis::Client::open(connection_string.as_str()).map_err(|e| {
            WalError::InvalidConfig(format!(
                "Failed to parse Redis/Garnet connection string: {e}"
            ))
        })?;

        Ok(Self {
            connection_string,
            key_prefix: None,
            client,
            connection: OnceCell::new(),
            states: Arc::new(RwLock::new(HashMap::new())),
            lifecycle_lock: Mutex::new(()),
        })
    }

    /// Create a new Garnet/Redis WAL provider and establish the connection
    /// immediately.
    pub async fn connect(connection_string: impl Into<String>) -> Result<Self, WalError> {
        let provider = Self::new(connection_string)?;
        let _ = provider.get_connection().await?;
        Ok(provider)
    }

    /// Configure an optional key prefix for isolating namespaces on a shared
    /// Redis/Garnet server (e.g. per environment or test run).
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.key_prefix = if prefix.is_empty() {
            None
        } else {
            Some(prefix)
        };
        self
    }

    /// Get the configured connection string.
    pub fn connection_string(&self) -> &str {
        &self.connection_string
    }

    /// Get the configured key prefix, if any.
    pub fn key_prefix(&self) -> Option<&str> {
        self.key_prefix.as_deref()
    }

    fn validate_key_prefix(&self) -> Result<(), WalError> {
        if let Some(prefix) = &self.key_prefix {
            for ch in prefix.chars() {
                if matches!(ch, '{' | '}' | ':' | '\0') || ch.is_whitespace() || ch.is_control() {
                    return Err(WalError::InvalidConfig(format!(
                        "Invalid key_prefix '{prefix}': forbidden character '{ch:?}'"
                    )));
                }
            }
        }
        Ok(())
    }

    fn key_base(&self, source_id: &str) -> String {
        match &self.key_prefix {
            Some(prefix) => format!("{prefix}:wal:{{{source_id}}}"),
            None => format!("wal:{{{source_id}}}"),
        }
    }

    fn counter_key(&self, source_id: &str) -> String {
        format!("{}:counter", self.key_base(source_id))
    }

    fn index_key(&self, source_id: &str) -> String {
        format!("{}:index", self.key_base(source_id))
    }

    fn events_key(&self, source_id: &str) -> String {
        format!("{}:events", self.key_base(source_id))
    }

    async fn get_connection(&self) -> Result<ConnectionManager, WalError> {
        let conn = self
            .connection
            .get_or_try_init(|| async {
                self.client.get_connection_manager().await.map_err(|e| {
                    WalError::StorageError(format!("Failed to connect to Redis/Garnet WAL: {e}"))
                })
            })
            .await?;
        Ok(conn.clone())
    }

    async fn get_state(&self, source_id: &str) -> Result<Arc<SourceWalState>, WalError> {
        self.states
            .read()
            .await
            .get(source_id)
            .cloned()
            .ok_or_else(|| WalError::SourceNotRegistered(source_id.to_string()))
    }

    async fn open_tx_connection(&self) -> Result<MultiplexedConnection, WalError> {
        self.client
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to open dedicated Redis/Garnet WAL transaction connection: {e}"
                ))
            })
    }

    async fn take_tx_connection(
        &self,
        state: &SourceWalState,
    ) -> Result<(MultiplexedConnection, bool), WalError> {
        if let Some(conn) = state.tx_conn.lock().await.take() {
            return Ok((conn, true));
        }
        Ok((self.open_tx_connection().await?, false))
    }

    async fn read_persisted_counter<C: redis::aio::ConnectionLike>(
        &self,
        conn: &mut C,
        source_id: &str,
    ) -> Result<u64, WalError> {
        let counter_key = self.counter_key(source_id);
        let raw: Option<String> = cmd("GET")
            .arg(&counter_key)
            .query_async(conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to read WAL counter for source '{source_id}': {e}"
                ))
            })?;

        if let Some(val) = raw {
            return val.parse::<u64>().map_err(|e| {
                WalError::StorageError(format!(
                    "WAL counter metadata corrupt for source '{source_id}' ('{val}'): {e}"
                ))
            });
        }

        // Counter absent: fall back to highest sequence in index if any exists.
        let index_key = self.index_key(source_id);
        let highest: Vec<String> = cmd("ZREVRANGE")
            .arg(&index_key)
            .arg(0)
            .arg(0)
            .query_async(conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to inspect WAL index for source '{source_id}': {e}"
                ))
            })?;

        match highest.first() {
            Some(seq_str) => seq_str.parse::<u64>().map_err(|e| {
                WalError::StorageError(format!(
                    "Invalid sequence '{seq_str}' in WAL index for source '{source_id}': {e}"
                ))
            }),
            None => Ok(0),
        }
    }
}

#[async_trait]
impl WalProvider for GarnetWalProvider {
    async fn register(&self, source_id: &str, config: WriteAheadLogConfig) -> Result<(), WalError> {
        config.validate()?;
        validate_source_id(source_id)?;
        self.validate_key_prefix()?;

        // Fast-path check under read lock before performing any network I/O.
        {
            let states = self.states.read().await;
            if let Some(existing) = states.get(source_id) {
                if existing.config.max_events == config.max_events
                    && existing.config.capacity_policy == config.capacity_policy
                {
                    return Ok(());
                }
                return Err(WalError::SourceAlreadyRegistered(source_id.to_string()));
            }
        }

        // Serialize cold lifecycle transitions (`register` / `delete_wal`) while
        // keeping `self.states` unlocked during network I/O so hot-path
        // operations on other sources are never blocked.
        let _lifecycle = self.lifecycle_lock.lock().await;

        {
            let states = self.states.read().await;
            if let Some(existing) = states.get(source_id) {
                if existing.config.max_events == config.max_events
                    && existing.config.capacity_policy == config.capacity_policy
                {
                    return Ok(());
                }
                return Err(WalError::SourceAlreadyRegistered(source_id.to_string()));
            }
        }

        let mut conn = self.get_connection().await?;
        let counter_value = self.read_persisted_counter(&mut conn, source_id).await?;

        let mut states = self.states.write().await;
        let state = Arc::new(SourceWalState {
            counter: AtomicU64::new(counter_value),
            config,
            tx_conn: Mutex::new(None),
            io_lock: RwLock::new(()),
        });

        states.insert(source_id.to_string(), state);
        log::info!("Garnet WAL registered for source '{source_id}' (counter={counter_value})");
        Ok(())
    }

    async fn append(&self, source_id: &str, event: &SourceChange) -> Result<u64, WalError> {
        let bytes = encode_event(event)?;
        let state = self.get_state(source_id).await?;

        let _guard = state.io_lock.write().await;
        let (mut conn, mut reused) = self.take_tx_connection(&state).await?;

        let counter_key = self.counter_key(source_id);
        let index_key = self.index_key(source_id);
        let events_key = self.events_key(source_id);

        for _attempt in 0..MAX_WATCH_RETRIES {
            // Watch counter and index keys so concurrent appends/prunes from
            // other provider instances abort EXEC instead of overwriting events
            // or bypassing capacity limits. If a cached connection was closed
            // while idle, transparently reconnect once before failing.
            let watch_res = cmd("WATCH")
                .arg(&counter_key)
                .arg(&index_key)
                .query_async::<_, ()>(&mut conn)
                .await;
            if let Err(e) = watch_res {
                if reused {
                    reused = false;
                    conn = self.open_tx_connection().await?;
                    cmd("WATCH")
                        .arg(&counter_key)
                        .arg(&index_key)
                        .query_async::<_, ()>(&mut conn)
                        .await
                        .map_err(|e2| {
                            WalError::StorageError(format!(
                                "Failed to WATCH WAL keys for source '{source_id}': {e2}"
                            ))
                        })?;
                } else {
                    return Err(WalError::StorageError(format!(
                        "Failed to WATCH WAL keys for source '{source_id}': {e}"
                    )));
                }
            }
            reused = false;

            let server_counter = self.read_persisted_counter(&mut conn, source_id).await?;
            let current_count: u64 = conn.zcard(&index_key).await.map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to read WAL event count for source '{source_id}': {e}"
                ))
            })?;

            let evict_seqs: Vec<String> = if current_count >= state.config.max_events {
                match state.config.capacity_policy {
                    CapacityPolicy::RejectIncoming => {
                        if cmd("UNWATCH").query_async::<_, ()>(&mut conn).await.is_ok() {
                            *state.tx_conn.lock().await = Some(conn);
                        }
                        return Err(WalError::CapacityExhausted(source_id.to_string()));
                    }
                    CapacityPolicy::OverwriteOldest => {
                        // Evict enough oldest entries so after inserting the new event
                        // the retained count is <= max_events (also handles shrunk
                        // max_events across restarts).
                        let to_evict = current_count - state.config.max_events + 1;
                        let stop = i64::try_from(to_evict - 1).unwrap_or(i64::MAX);
                        cmd("ZRANGE")
                            .arg(&index_key)
                            .arg(0)
                            .arg(stop)
                            .query_async(&mut conn)
                            .await
                            .map_err(|e| {
                                WalError::StorageError(format!(
                                    "Failed to read oldest WAL entries for eviction on '{source_id}': {e}"
                                ))
                            })?
                    }
                }
            } else {
                Vec::new()
            };

            // Use the higher of server_counter and our local reserved counter so
            // a lost EXEC reply or cancelled append future never reuses a
            // sequence that may already have been committed on the server.
            let base_counter = server_counter.max(state.counter.load(Ordering::SeqCst));
            let next_seq = base_counter.checked_add(1).ok_or_else(|| {
                WalError::StorageError(format!("WAL sequence overflow for source '{source_id}'"))
            })?;
            let seq_str = next_seq.to_string();

            // Reserve sequence before submitting EXEC (WalProvider contract
            // permits sequence gaps after failed/cancelled writes).
            state.counter.fetch_max(next_seq, Ordering::SeqCst);

            let mut pipe = redis::pipe();
            pipe.atomic();
            for chunk in evict_seqs.chunks(READ_CHUNK_SIZE) {
                pipe.zrem(&index_key, chunk).ignore();
                pipe.hdel(&events_key, chunk).ignore();
            }
            pipe.zadd(&index_key, &seq_str, next_seq as f64).ignore();
            pipe.hset(&events_key, &seq_str, bytes.as_slice()).ignore();
            // Leave the final SET unignored so EXEC returns Some(("OK",)) on
            // commit and None (Nil) when aborted by a WATCH conflict.
            pipe.set(&counter_key, &seq_str);

            let exec_result: Option<(String,)> =
                pipe.query_async(&mut conn).await.map_err(|e| {
                    WalError::StorageError(format!(
                        "Failed to commit WAL append for source '{source_id}': {e}"
                    ))
                })?;

            if exec_result.is_some() {
                *state.tx_conn.lock().await = Some(conn);
                return Ok(next_seq);
            }

            // WATCH conflict: another provider modified counter or index before
            // EXEC. Yield briefly and retry against the updated server state.
            tokio::task::yield_now().await;
        }

        if cmd("UNWATCH").query_async::<_, ()>(&mut conn).await.is_ok() {
            *state.tx_conn.lock().await = Some(conn);
        }
        Err(WalError::StorageError(format!(
            "Failed to commit WAL append for source '{source_id}' after {MAX_WATCH_RETRIES} optimistic-transaction retries"
        )))
    }

    async fn read_from(
        &self,
        source_id: &str,
        sequence: u64,
    ) -> Result<Vec<(u64, SourceChange)>, WalError> {
        let state = self.get_state(source_id).await?;
        let _guard = state.io_lock.read().await;
        let mut conn = self.get_connection().await?;

        let index_key = self.index_key(source_id);
        let events_key = self.events_key(source_id);

        let oldest_raw: Vec<String> = cmd("ZRANGE")
            .arg(&index_key)
            .arg(0)
            .arg(0)
            .query_async(&mut conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to read oldest WAL sequence for source '{source_id}': {e}"
                ))
            })?;

        let Some(oldest_str) = oldest_raw.first() else {
            return Ok(Vec::new());
        };

        let oldest: u64 = oldest_str.parse().map_err(|e| {
            WalError::StorageError(format!(
                "Invalid sequence '{oldest_str}' in WAL index for source '{source_id}': {e}"
            ))
        })?;

        if sequence < oldest {
            return Err(WalError::PositionUnavailable {
                source_id: source_id.to_string(),
                requested: sequence,
                oldest_available: Some(oldest),
            });
        }

        let seq_strings: Vec<String> = cmd("ZRANGEBYSCORE")
            .arg(&index_key)
            .arg(sequence)
            .arg("+inf")
            .query_async(&mut conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to scan WAL index for source '{source_id}': {e}"
                ))
            })?;

        if seq_strings.is_empty() {
            return Ok(Vec::new());
        }

        let mut results = Vec::with_capacity(seq_strings.len());
        for chunk in seq_strings.chunks(READ_CHUNK_SIZE) {
            let mut command = cmd("HMGET");
            command.arg(&events_key);
            for seq_str in chunk {
                command.arg(seq_str);
            }
            let payloads: Vec<Option<Vec<u8>>> =
                command.query_async(&mut conn).await.map_err(|e| {
                    WalError::StorageError(format!(
                        "Failed to read WAL payloads for source '{source_id}': {e}"
                    ))
                })?;

            for (seq_str, payload_opt) in chunk.iter().zip(payloads) {
                let seq: u64 = seq_str.parse().map_err(|e| {
                    WalError::StorageError(format!(
                        "Invalid sequence '{seq_str}' in WAL index for source '{source_id}': {e}"
                    ))
                })?;
                let payload = payload_opt.ok_or_else(|| {
                    WalError::StorageError(format!(
                        "Missing WAL payload for source '{source_id}' sequence {seq}"
                    ))
                })?;
                let change = decode_event(seq, &payload)?;
                results.push((seq, change));
            }
        }

        Ok(results)
    }

    async fn prune_up_to(&self, source_id: &str, sequence: u64) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        let _guard = state.io_lock.write().await;
        let mut conn = self.get_connection().await?;

        let index_key = self.index_key(source_id);
        let events_key = self.events_key(source_id);

        let max_score = if sequence == u64::MAX {
            "+inf".to_string()
        } else {
            sequence.to_string()
        };

        let seqs_to_remove: Vec<String> = cmd("ZRANGEBYSCORE")
            .arg(&index_key)
            .arg("-inf")
            .arg(&max_score)
            .query_async(&mut conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to list WAL entries to prune for source '{source_id}': {e}"
                ))
            })?;

        if seqs_to_remove.is_empty() {
            return Ok(0);
        }

        let mut pipe = redis::pipe();
        pipe.atomic();
        for chunk in seqs_to_remove.chunks(READ_CHUNK_SIZE) {
            pipe.zrem(&index_key, chunk).ignore();
            pipe.hdel(&events_key, chunk).ignore();
        }

        pipe.query_async::<_, ()>(&mut conn).await.map_err(|e| {
            WalError::StorageError(format!(
                "Failed to commit WAL prune for source '{source_id}': {e}"
            ))
        })?;

        Ok(seqs_to_remove.len() as u64)
    }

    async fn head_sequence(&self, source_id: &str) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        Ok(state.counter.load(Ordering::SeqCst))
    }

    async fn oldest_sequence(&self, source_id: &str) -> Result<Option<u64>, WalError> {
        let state = self.get_state(source_id).await?;
        let _guard = state.io_lock.read().await;
        let mut conn = self.get_connection().await?;

        let index_key = self.index_key(source_id);
        let oldest: Vec<String> = cmd("ZRANGE")
            .arg(&index_key)
            .arg(0)
            .arg(0)
            .query_async(&mut conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to read oldest WAL sequence for source '{source_id}': {e}"
                ))
            })?;

        match oldest.first() {
            Some(seq_str) => seq_str.parse::<u64>().map(Some).map_err(|e| {
                WalError::StorageError(format!(
                    "Invalid sequence '{seq_str}' in WAL index for source '{source_id}': {e}"
                ))
            }),
            None => Ok(None),
        }
    }

    async fn event_count(&self, source_id: &str) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        let _guard = state.io_lock.read().await;
        let mut conn = self.get_connection().await?;

        let index_key = self.index_key(source_id);
        conn.zcard(&index_key).await.map_err(|e| {
            WalError::StorageError(format!(
                "Failed to read WAL event count for source '{source_id}': {e}"
            ))
        })
    }

    async fn delete_wal(&self, source_id: &str) -> Result<(), WalError> {
        validate_source_id(source_id)?;
        self.validate_key_prefix()?;

        // Serialize against concurrent `register` so a newly registered source
        // cannot interleave before `DEL` completes.
        let _lifecycle = self.lifecycle_lock.lock().await;
        let existing = self.states.read().await.get(source_id).cloned();

        // Drain and block any in-flight operations for this source until `DEL`
        // finishes and the entry is removed from `self.states`.
        let _io_guard = match &existing {
            Some(state) => Some(state.io_lock.write().await),
            None => None,
        };

        let mut conn = self.get_connection().await?;
        let counter_key = self.counter_key(source_id);
        let index_key = self.index_key(source_id);
        let events_key = self.events_key(source_id);

        cmd("DEL")
            .arg(&counter_key)
            .arg(&index_key)
            .arg(&events_key)
            .query_async::<_, ()>(&mut conn)
            .await
            .map_err(|e| {
                WalError::StorageError(format!(
                    "Failed to delete WAL keys for source '{source_id}': {e}"
                ))
            })?;

        self.states.write().await.remove(source_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_validates_connection_string() {
        assert!(matches!(
            GarnetWalProvider::new(""),
            Err(WalError::InvalidConfig(_))
        ));
        assert!(matches!(
            GarnetWalProvider::new("localhost:6379"),
            Err(WalError::InvalidConfig(_))
        ));

        let p = GarnetWalProvider::new("redis://localhost:6379").unwrap();
        assert_eq!(p.connection_string(), "redis://localhost:6379");
        assert!(p.key_prefix().is_none());
        assert_eq!(p.counter_key("src1"), "wal:{src1}:counter");
        assert_eq!(p.index_key("src1"), "wal:{src1}:index");
        assert_eq!(p.events_key("src1"), "wal:{src1}:events");

        let prefixed = GarnetWalProvider::new("rediss://localhost:6380")
            .unwrap()
            .with_key_prefix("env1");
        assert_eq!(prefixed.key_prefix(), Some("env1"));
        assert_eq!(prefixed.counter_key("src1"), "env1:wal:{src1}:counter");
        assert!(prefixed.validate_key_prefix().is_ok());

        // Invalid key prefixes (cluster hash-tag / separator injection) are rejected.
        for bad in ["tenant{a}", "a}b", "ns:sub", "bad prefix", "bad\0prefix"] {
            let p = GarnetWalProvider::new("redis://localhost:6379")
                .unwrap()
                .with_key_prefix(bad);
            assert!(
                matches!(p.validate_key_prefix(), Err(WalError::InvalidConfig(_))),
                "key_prefix {bad:?} should be rejected"
            );
        }

        // Invalid-scheme errors must not leak embedded credentials.
        let err = GarnetWalProvider::new("reddis://user:supersecret@localhost:6379")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("supersecret"), "error leaked secret: {err}");
    }
}
