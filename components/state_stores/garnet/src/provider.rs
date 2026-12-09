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

//! Garnet/Redis-based [`StateStoreProvider`] implementation.

use async_trait::async_trait;
use drasi_lib::{StateStoreError, StateStoreProvider, StateStoreResult};
use log::debug;
use redis::aio::ConnectionManager;
use redis::{cmd, AsyncCommands};
use std::collections::HashMap;
use std::fmt;
use tokio::sync::OnceCell;

/// Maximum fields per single Redis/Garnet variadic hash command (`HSET`/`HMGET`/`HDEL`).
const BATCH_CHUNK_SIZE: usize = 512;

/// Garnet/Redis-based state store provider.
///
/// Stores each `store_id` partition in its own Redis Hash key using cluster-safe
/// hash tags (`state:{<store_id>}` or `<prefix>:state:{<store_id>}`).
///
/// # Durability
///
/// Returns `true` from [`StateStoreProvider::is_durable`]. Ensure the backing
/// Redis or Garnet server has persistence (AOF / checkpointing) enabled.
pub struct GarnetStateStoreProvider {
    connection_string: String,
    key_prefix: Option<String>,
    client: redis::Client,
    connection: OnceCell<ConnectionManager>,
}

impl fmt::Debug for GarnetStateStoreProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GarnetStateStoreProvider")
            .field("key_prefix", &self.key_prefix)
            .field("connected", &self.connection.initialized())
            .finish_non_exhaustive()
    }
}

impl GarnetStateStoreProvider {
    /// Create a new Garnet/Redis state store provider.
    ///
    /// Validates the connection URL immediately; the underlying connection
    /// manager is established lazily on first operation (or eagerly via
    /// [`connect`](Self::connect)).
    pub fn new(connection_string: impl Into<String>) -> StateStoreResult<Self> {
        let connection_string = connection_string.into();
        if connection_string.trim().is_empty() {
            return Err(StateStoreError::StorageError(
                "Garnet state store connection string must not be empty".to_string(),
            ));
        }
        if !connection_string.starts_with("redis://") && !connection_string.starts_with("rediss://")
        {
            return Err(StateStoreError::StorageError(
                "Garnet state store connection string must start with 'redis://' or 'rediss://'"
                    .to_string(),
            ));
        }

        let client = redis::Client::open(connection_string.as_str()).map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to parse Redis/Garnet connection string: {e}"
            ))
        })?;

        Ok(Self {
            connection_string,
            key_prefix: None,
            client,
            connection: OnceCell::new(),
        })
    }

    /// Create a new Garnet/Redis state store provider and establish the
    /// connection immediately.
    pub async fn connect(connection_string: impl Into<String>) -> StateStoreResult<Self> {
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

    fn validate_key_segment(label: &str, value: &str) -> StateStoreResult<()> {
        if value.is_empty() {
            return Err(StateStoreError::StorageError(format!(
                "Invalid {label}: must not be empty"
            )));
        }
        for ch in value.chars() {
            if matches!(ch, '{' | '}' | ':' | '\0') || ch.is_whitespace() || ch.is_control() {
                return Err(StateStoreError::StorageError(format!(
                    "Invalid {label} '{value}': forbidden character '{ch:?}'"
                )));
            }
        }
        Ok(())
    }

    fn store_key(&self, store_id: &str) -> StateStoreResult<String> {
        Self::validate_key_segment("store_id", store_id)?;
        match &self.key_prefix {
            Some(prefix) => {
                Self::validate_key_segment("key_prefix", prefix)?;
                Ok(format!("{prefix}:state:{{{store_id}}}"))
            }
            None => Ok(format!("state:{{{store_id}}}")),
        }
    }

    async fn get_connection(&self) -> StateStoreResult<ConnectionManager> {
        let conn = self
            .connection
            .get_or_try_init(|| async {
                self.client.get_connection_manager().await.map_err(|e| {
                    StateStoreError::StorageError(format!(
                        "Failed to connect to Redis/Garnet state store: {e}"
                    ))
                })
            })
            .await?;
        Ok(conn.clone())
    }
}

#[async_trait]
impl StateStoreProvider for GarnetStateStoreProvider {
    async fn get(&self, store_id: &str, key: &str) -> StateStoreResult<Option<Vec<u8>>> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;
        conn.hget(&store_key, key).await.map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to get key '{key}' from store '{store_id}': {e}"
            ))
        })
    }

    async fn set(&self, store_id: &str, key: &str, value: Vec<u8>) -> StateStoreResult<()> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;
        conn.hset::<_, _, _, ()>(&store_key, key, value)
            .await
            .map_err(|e| {
                StateStoreError::StorageError(format!(
                    "Failed to set key '{key}' in store '{store_id}': {e}"
                ))
            })?;
        debug!("Set key '{key}' in Garnet store '{store_id}'");
        Ok(())
    }

    async fn delete(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;
        let removed: usize = conn.hdel(&store_key, key).await.map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to delete key '{key}' from store '{store_id}': {e}"
            ))
        })?;
        Ok(removed > 0)
    }

    async fn contains_key(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;
        conn.hexists(&store_key, key).await.map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to check key '{key}' in store '{store_id}': {e}"
            ))
        })
    }

    async fn get_many(
        &self,
        store_id: &str,
        keys: &[&str],
    ) -> StateStoreResult<HashMap<String, Vec<u8>>> {
        let store_key = self.store_key(store_id)?;
        if keys.is_empty() {
            return Ok(HashMap::new());
        }

        let mut conn = self.get_connection().await?;
        let mut result = HashMap::with_capacity(keys.len());

        for chunk in keys.chunks(BATCH_CHUNK_SIZE) {
            let mut command = cmd("HMGET");
            command.arg(&store_key);
            for key in chunk {
                command.arg(*key);
            }

            let values: Vec<Option<Vec<u8>>> =
                command.query_async(&mut conn).await.map_err(|e| {
                    StateStoreError::StorageError(format!(
                        "Failed to get {} keys from store '{store_id}': {e}",
                        keys.len()
                    ))
                })?;

            for (key, value) in chunk.iter().zip(values) {
                if let Some(bytes) = value {
                    result.insert((*key).to_string(), bytes);
                }
            }
        }
        Ok(result)
    }

    async fn set_many(&self, store_id: &str, entries: &[(&str, &[u8])]) -> StateStoreResult<()> {
        let store_key = self.store_key(store_id)?;
        if entries.is_empty() {
            return Ok(());
        }

        let mut conn = self.get_connection().await?;

        let mut pipe = redis::pipe();
        pipe.atomic();
        for chunk in entries.chunks(BATCH_CHUNK_SIZE) {
            let mut command = cmd("HSET");
            command.arg(&store_key);
            for (key, value) in chunk {
                command.arg(*key).arg(*value);
            }
            pipe.add_command(command).ignore();
        }

        pipe.query_async::<_, ()>(&mut conn).await.map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to set {} entries in store '{store_id}': {e}",
                entries.len()
            ))
        })?;
        debug!("Set {} entries in Garnet store '{store_id}'", entries.len());
        Ok(())
    }

    async fn delete_many(&self, store_id: &str, keys: &[&str]) -> StateStoreResult<usize> {
        let store_key = self.store_key(store_id)?;
        if keys.is_empty() {
            return Ok(0);
        }

        let mut conn = self.get_connection().await?;

        let mut pipe = redis::pipe();
        pipe.atomic();
        for chunk in keys.chunks(BATCH_CHUNK_SIZE) {
            let mut command = cmd("HDEL");
            command.arg(&store_key);
            for key in chunk {
                command.arg(*key);
            }
            pipe.add_command(command);
        }

        let counts: Vec<usize> = pipe.query_async(&mut conn).await.map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to delete {} keys from store '{store_id}': {e}",
                keys.len()
            ))
        })?;
        let deleted: usize = counts.into_iter().sum();
        debug!("Deleted {deleted} keys from Garnet store '{store_id}'");
        Ok(deleted)
    }

    async fn clear_store(&self, store_id: &str) -> StateStoreResult<usize> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;

        let mut pipe = redis::pipe();
        pipe.atomic();
        pipe.hlen(&store_key);
        pipe.del(&store_key).ignore();

        let (count,): (usize,) = pipe.query_async(&mut conn).await.map_err(|e| {
            StateStoreError::StorageError(format!("Failed to clear store '{store_id}': {e}"))
        })?;
        debug!("Cleared Garnet store '{store_id}' ({count} entries)");
        Ok(count)
    }

    async fn list_keys(&self, store_id: &str) -> StateStoreResult<Vec<String>> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;
        conn.hkeys(&store_key).await.map_err(|e| {
            StateStoreError::StorageError(format!("Failed to list keys in store '{store_id}': {e}"))
        })
    }

    async fn store_exists(&self, store_id: &str) -> StateStoreResult<bool> {
        Ok(self.key_count(store_id).await? > 0)
    }

    async fn key_count(&self, store_id: &str) -> StateStoreResult<usize> {
        let store_key = self.store_key(store_id)?;
        let mut conn = self.get_connection().await?;
        conn.hlen(&store_key).await.map_err(|e| {
            StateStoreError::StorageError(format!(
                "Failed to count keys in store '{store_id}': {e}"
            ))
        })
    }

    async fn sync(&self) -> StateStoreResult<()> {
        let mut conn = self.get_connection().await?;

        // 1. Redis 7.2+ AOF fsync barrier: WAITAOF <numlocal> <numreplicas> <timeout_ms>
        if let Ok((local, _replicas)) = cmd("WAITAOF")
            .arg(1)
            .arg(0)
            .arg(5_000)
            .query_async::<_, (i64, i64)>(&mut conn)
            .await
        {
            if local >= 1 {
                return Ok(());
            }
            return Err(StateStoreError::StorageError(
                "WAITAOF timed out before local AOF fsync completed".to_string(),
            ));
        }

        // 2. Inspect INFO PERSISTENCE to distinguish Garnet (where COMMITAOF
        //    succeeds as a no-op when AOF is disabled) from Redis.
        let info: String = cmd("INFO")
            .arg("PERSISTENCE")
            .query_async(&mut conn)
            .await
            .map_err(|e| {
                StateStoreError::StorageError(format!(
                    "Failed to query server persistence status during sync: {e}"
                ))
            })?;

        if let Some(committed) = info.lines().find_map(|line| {
            line.trim()
                .strip_prefix("CommittedUntilAddress:")
                .map(str::trim)
        }) {
            if committed.eq_ignore_ascii_case("N/A") || committed.is_empty() {
                return Err(StateStoreError::StorageError(
                    "Garnet server does not have AOF persistence enabled \
                     (CommittedUntilAddress is N/A); cannot guarantee durable sync"
                        .to_string(),
                ));
            }
            cmd("COMMITAOF")
                .query_async::<_, ()>(&mut conn)
                .await
                .map_err(|e| {
                    StateStoreError::StorageError(format!(
                        "Garnet COMMITAOF durability barrier failed: {e}"
                    ))
                })?;
            return Ok(());
        }

        // 3. Redis without AOF: fall back to synchronous RDB snapshot (SAVE).
        cmd("SAVE")
            .query_async::<_, ()>(&mut conn)
            .await
            .map_err(|e| {
                StateStoreError::StorageError(format!(
                    "Redis/Garnet server does not have a supported durability barrier enabled \
                     (WAITAOF and SAVE failed; enable AOF or RDB persistence): {e}"
                ))
            })
    }

    fn is_durable(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_new_validates_connection_string() {
        assert!(GarnetStateStoreProvider::new("").is_err());
        assert!(GarnetStateStoreProvider::new("localhost:6379").is_err());
        let p = GarnetStateStoreProvider::new("redis://localhost:6379").unwrap();
        assert_eq!(p.connection_string(), "redis://localhost:6379");
        assert!(p.key_prefix().is_none());
        assert!(p.is_durable());

        let tls = GarnetStateStoreProvider::new("rediss://localhost:6380")
            .unwrap()
            .with_key_prefix("prod");
        assert_eq!(tls.key_prefix(), Some("prod"));
        assert_eq!(tls.store_key("r1").unwrap(), "prod:state:{r1}");
    }

    #[test]
    fn test_rejects_invalid_store_id_and_key_prefix() {
        let p = GarnetStateStoreProvider::new("redis://localhost:6379").unwrap();
        for bad in ["", "a}:state:{b", "bad:id", "bad{id", "bad id", "bad\0id"] {
            assert!(
                p.store_key(bad).is_err(),
                "store_id {bad:?} should be rejected"
            );
        }

        let bad_prefix = GarnetStateStoreProvider::new("redis://localhost:6379")
            .unwrap()
            .with_key_prefix("bad:prefix");
        assert!(bad_prefix.store_key("valid").is_err());

        // Invalid-scheme errors must not leak embedded credentials.
        let err = GarnetStateStoreProvider::new("reddis://user:supersecret@localhost:6379")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("supersecret"), "error leaked secret: {err}");
    }
}
