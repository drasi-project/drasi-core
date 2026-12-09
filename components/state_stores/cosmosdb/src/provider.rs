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

//! Cosmos DB-backed [`StateStoreProvider`] implementation.
//!
//! Each `store_id` maps to one logical partition (`/pk = {prefix}{store_id}`).
//! Small entries (`<= 32 KiB`) are deterministically packed into 64 hash buckets
//! (`bkt:00` .. `bkt:63`, `docType = "kv_bucket"`) up to `256 KiB` per bucket,
//! while larger values or overflow keys spill transparently into dedicated
//! `kv:{hash128}` (`docType = "kv"`) documents. This collapses large `set_many`,
//! `delete_many`, and `clear_store` calls into at most 64 operations (one single
//! `TransactionalBatch`) and cuts RU cost by ~8x.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use azure_core::credentials::TokenCredential;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::models::{IndexingMode, IndexingPolicy};
use azure_data_cosmos::{PartitionKey, Query};
use drasi_cosmosdb_common::{
    decode_b64, delete_item_ignore_missing, encode_b64, execute_atomic_batch_ops,
    execute_parallel_batch_ops, execute_parallel_batch_ops_lenient_deletes, fits_single_batch,
    hash_str_128, query_partition, read_item_opt, BatchOp, CosmosConnectionConfig,
    CosmosContainerHandle,
};
use drasi_lib::{StateStoreError, StateStoreProvider, StateStoreResult};
use serde::{Deserialize, Serialize};

const DOC_TYPE_KV: &str = "kv";
const DOC_TYPE_KV_BUCKET: &str = "kv_bucket";
const NUM_BUCKETS: usize = 64;
const BUCKET_INLINE_VALUE_LIMIT: usize = 32 * 1024;
const BUCKET_MAX_BYTES: usize = 256 * 1024;

/// Default per-store write-through cache entry limit.
pub const DEFAULT_STATE_CACHE_CAPACITY: usize = 16_384;

#[derive(Debug)]
struct StoreCacheEntry {
    /// True once the entire `store_id` partition fit within `capacity` and was hydrated.
    complete: bool,
    /// Cached key -> raw value bytes.
    entries: HashMap<String, Vec<u8>>,
    /// Keys currently persisted as individual spill docs (`kv:{hash128}`).
    spilled_keys: HashSet<String>,
    /// Keys currently persisted inside each bucket `0..NUM_BUCKETS`.
    bucket_keys: Vec<HashSet<String>>,
}

impl StoreCacheEntry {
    fn new(complete: bool) -> Self {
        Self {
            complete,
            entries: HashMap::new(),
            spilled_keys: HashSet::new(),
            bucket_keys: (0..NUM_BUCKETS).map(|_| HashSet::new()).collect(),
        }
    }

    fn estimated_bucket_bytes(
        &self,
        bucket: usize,
        extra_key: &str,
        extra_val_len: usize,
    ) -> usize {
        let mut total = 128usize;
        for k in &self.bucket_keys[bucket] {
            if k == extra_key {
                continue;
            }
            if let Some(v) = self.entries.get(k) {
                total = total.saturating_add(k.len() + (v.len() * 4 / 3) + 16);
            }
        }
        total.saturating_add(extra_key.len() + (extra_val_len * 4 / 3) + 16)
    }

    fn build_bucket_entries_map(
        &self,
        bucket: usize,
        overrides: &HashMap<String, Option<Vec<u8>>>,
    ) -> HashMap<String, String> {
        let mut map = HashMap::with_capacity(self.bucket_keys[bucket].len() + overrides.len());
        for k in &self.bucket_keys[bucket] {
            if let Some(ov) = overrides.get(k) {
                if let Some(val) = ov {
                    map.insert(k.clone(), encode_b64(val));
                }
            } else if let Some(val) = self.entries.get(k) {
                map.insert(k.clone(), encode_b64(val));
            }
        }
        for (k, ov) in overrides {
            if let Some(val) = ov {
                map.entry(k.clone()).or_insert_with(|| encode_b64(val));
            }
        }
        map
    }
}

struct PerStoreCache {
    capacity: usize,
    stores: Mutex<HashMap<String, StoreCacheEntry>>,
    store_locks: tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PerStoreCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            stores: Mutex::new(HashMap::new()),
            store_locks: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    fn is_enabled(&self) -> bool {
        self.capacity > 0
    }

    async fn store_lock(&self, store_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.store_locks.lock().await;
        locks
            .entry(store_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn is_known(&self, store_id: &str) -> bool {
        self.stores
            .lock()
            .ok()
            .is_some_and(|m| m.contains_key(store_id))
    }

    fn put_hydrated(&self, store_id: &str, entry: StoreCacheEntry) {
        if let Ok(mut stores) = self.stores.lock() {
            stores.insert(store_id.to_string(), entry);
        }
    }

    fn get_if_cached(&self, store_id: &str, key: &str) -> Option<Option<Vec<u8>>> {
        if !self.is_enabled() {
            return None;
        }
        let stores = self.stores.lock().ok()?;
        let store = stores.get(store_id)?;
        if let Some(val) = store.entries.get(key) {
            return Some(Some(val.clone()));
        }
        if store.complete {
            return Some(None);
        }
        None
    }

    fn invalidate_store(&self, store_id: &str) {
        if let Ok(mut stores) = self.stores.lock() {
            stores.remove(store_id);
        }
    }

    fn clear_committed(&self, store_id: &str) {
        if !self.is_enabled() {
            return;
        }
        if let Ok(mut stores) = self.stores.lock() {
            stores.insert(store_id.to_string(), StoreCacheEntry::new(true));
        }
    }

    fn with_complete<R>(&self, store_id: &str, f: impl FnOnce(&StoreCacheEntry) -> R) -> Option<R> {
        if !self.is_enabled() {
            return None;
        }
        let stores = self.stores.lock().ok()?;
        let store = stores.get(store_id)?;
        if store.complete {
            Some(f(store))
        } else {
            None
        }
    }

    fn with_complete_mut<R>(
        &self,
        store_id: &str,
        f: impl FnOnce(&mut StoreCacheEntry) -> R,
    ) -> Option<R> {
        if !self.is_enabled() {
            return None;
        }
        let mut stores = self.stores.lock().ok()?;
        let store = stores.get_mut(store_id)?;
        if store.complete {
            Some(f(store))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StateEntryDoc {
    id: String,
    pk: String,
    #[serde(rename = "docType")]
    doc_type: String,
    key: String,
    value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StateBucketDoc {
    id: String,
    pk: String,
    #[serde(rename = "docType")]
    doc_type: String,
    entries: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "docType")]
enum StoredStateDoc {
    #[serde(rename = "kv_bucket")]
    Bucket {
        id: String,
        entries: HashMap<String, String>,
    },
    #[serde(rename = "kv")]
    Entry {
        id: String,
        key: String,
        value: String,
    },
}

fn kv_doc_id(key: &str) -> String {
    format!("kv:{}", hash_str_128(key))
}

fn bucket_index(key: &str) -> usize {
    let h = hash_str_128(key);
    let b = u8::from_str_radix(&h[..2], 16).unwrap_or(0) as usize;
    b % NUM_BUCKETS
}

fn bucket_doc_id(bucket: usize) -> String {
    format!("bkt:{bucket:02}")
}

fn parse_bucket_index(id: &str) -> Option<usize> {
    let idx: usize = id.strip_prefix("bkt:")?.parse().ok()?;
    (idx < NUM_BUCKETS).then_some(idx)
}

fn estimate_b64_map_bytes(map: &HashMap<String, String>) -> usize {
    let mut total = 128usize;
    for (k, v) in map {
        total = total.saturating_add(k.len() + v.len() + 16);
    }
    total
}

/// Recommended Cosmos DB indexing policy for state store containers:
/// excludes opaque base64 payload maps (`/entries/?`, `/value/?`) to minimize write RUs.
pub fn default_indexing_policy() -> IndexingPolicy {
    let mut policy = IndexingPolicy::default()
        .with_indexing_mode(IndexingMode::Consistent)
        .with_included_path("/*")
        .with_excluded_path("/entries/?")
        .with_excluded_path("/value/?")
        .with_excluded_path("/\"_etag\"/?");
    policy.automatic = true;
    policy
}

/// Azure Cosmos DB-backed [`StateStoreProvider`].
///
/// Each `store_id` maps to a logical partition (`/pk = {prefix}{store_id}`).
/// By default, use a dedicated container (e.g., `"state"`) with no prefix;
/// set [`with_partition_key_prefix`](Self::with_partition_key_prefix) (e.g., `"state:"`)
/// if sharing one Cosmos DB container across indexes, state store, and WAL.
pub struct CosmosDbStateStoreProvider {
    handle: CosmosContainerHandle,
    cache: PerStoreCache,
}

impl fmt::Debug for CosmosDbStateStoreProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosDbStateStoreProvider")
            .field("handle", &self.handle)
            .field("cache_capacity", &self.cache.capacity)
            .finish()
    }
}

impl CosmosDbStateStoreProvider {
    pub fn with_account_key(
        endpoint: impl Into<String>,
        key: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_account_key(
            endpoint, key, database, container,
        ))
    }

    pub fn with_connection_string(
        connection_string: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_connection_string(
            connection_string,
            database,
            container,
        ))
    }

    pub fn with_credential(
        endpoint: impl Into<String>,
        credential: Arc<dyn TokenCredential>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_credential(
            endpoint, credential, database, container,
        ))
    }

    pub fn from_config(config: CosmosConnectionConfig) -> Self {
        Self {
            handle: CosmosContainerHandle::new(config, default_indexing_policy()),
            cache: PerStoreCache::new(DEFAULT_STATE_CACHE_CAPACITY),
        }
    }

    /// Configure the per-store write-through read cache capacity (default: `Some(16384)`).
    /// Pass `None` or `Some(0)` to disable in-process caching.
    pub fn with_cache_size(mut self, cache_size: Option<usize>) -> Self {
        self.cache = PerStoreCache::new(cache_size.unwrap_or(0));
        self
    }

    /// Optional prefix prepended to every logical partition key (`{prefix}{store_id}`).
    pub fn with_partition_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.handle.config_mut().partition_key_prefix = if prefix.is_empty() {
            None
        } else {
            Some(prefix)
        };
        self
    }

    pub fn with_auto_create_resources(mut self, enabled: bool) -> Self {
        self.handle.config_mut().auto_create_resources = enabled;
        self
    }

    pub fn with_binary_encoding(mut self, enabled: bool) -> Self {
        self.handle.config_mut().binary_encoding = enabled;
        self
    }

    pub fn with_emulator_mode(mut self, enabled: bool) -> Self {
        self.handle.config_mut().emulator_mode = enabled;
        if enabled {
            self.handle.config_mut().binary_encoding = false;
        }
        self
    }

    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.handle.config_mut().region = Some(region.into());
        self
    }

    pub fn database(&self) -> &str {
        &self.handle.config().database
    }

    pub fn container(&self) -> &str {
        &self.handle.config().container
    }

    pub fn partition_key_prefix(&self) -> Option<&str> {
        self.handle.config().partition_key_prefix.as_deref()
    }

    /// Return (and lazily initialize) the shared [`ContainerClient`].
    pub async fn container_client(&self) -> StateStoreResult<ContainerClient> {
        self.handle
            .container_client()
            .await
            .map_err(StateStoreError::StorageError)
    }

    fn pk_parts(&self, store_id: &str) -> (String, PartitionKey) {
        let pk_str = self.handle.config().format_partition_key(store_id);
        let pk = PartitionKey::from(pk_str.clone());
        (pk_str, pk)
    }

    async fn query_all_state_docs(
        container: &ContainerClient,
        pk: &PartitionKey,
    ) -> StateStoreResult<Vec<StoredStateDoc>> {
        let query = Query::from("SELECT * FROM c WHERE c.docType IN (@bkt, @kv)")
            .with_parameter("@bkt", DOC_TYPE_KV_BUCKET)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?
            .with_parameter("@kv", DOC_TYPE_KV)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        query_partition(container, pk, query)
            .await
            .map_err(StateStoreError::StorageError)
    }

    /// Lazily hydrate a `store_id` partition into the write-through cache once when caching is enabled.
    /// Caller must hold `self.cache.store_lock(store_id)` if `already_locked` is true; otherwise
    /// this method acquires it when hydration is needed.
    async fn ensure_store_hydrated_locked(
        &self,
        container: &ContainerClient,
        store_id: &str,
        pk: &PartitionKey,
    ) -> StateStoreResult<()> {
        if !self.cache.is_enabled() || self.cache.is_known(store_id) {
            return Ok(());
        }

        let docs = Self::query_all_state_docs(container, pk).await?;
        let mut entry = StoreCacheEntry::new(true);

        // Apply spill docs first, then bucket docs so bucket entries take deterministic
        // precedence (matching `get()`), and deduplicate if a leftover spill doc exists.
        let mut spill_docs = Vec::new();
        let mut bucket_docs = Vec::new();
        for doc in docs {
            match doc {
                StoredStateDoc::Entry { key, value, .. } => spill_docs.push((key, value)),
                StoredStateDoc::Bucket { id, entries } => bucket_docs.push((id, entries)),
            }
        }

        for (key, value) in spill_docs {
            if !entry.entries.contains_key(&key) && entry.entries.len() >= self.cache.capacity {
                entry.complete = false;
                continue;
            }
            let bytes = decode_b64(&value)
                .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
            entry.spilled_keys.insert(key.clone());
            entry.entries.insert(key, bytes);
        }

        for (id, entries) in bucket_docs {
            let bkt = parse_bucket_index(&id);
            for (k, v_b64) in entries {
                if !entry.entries.contains_key(&k) && entry.entries.len() >= self.cache.capacity {
                    entry.complete = false;
                    continue;
                }
                let bytes = decode_b64(&v_b64)
                    .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
                let idx = bkt.unwrap_or_else(|| bucket_index(&k));
                entry.spilled_keys.remove(&k);
                entry.bucket_keys[idx].insert(k.clone());
                entry.entries.insert(k, bytes);
            }
        }

        self.cache.put_hydrated(store_id, entry);
        Ok(())
    }

    async fn ensure_store_hydrated(
        &self,
        container: &ContainerClient,
        store_id: &str,
        pk: &PartitionKey,
    ) -> StateStoreResult<()> {
        if !self.cache.is_enabled() || self.cache.is_known(store_id) {
            return Ok(());
        }
        let lock = self.cache.store_lock(store_id).await;
        let _guard = lock.lock().await;
        self.ensure_store_hydrated_locked(container, store_id, pk)
            .await
    }

    /// Apply a batch of `(key, value)` writes using 64-bucket packing with spill
    /// when `complete` is false (cache disabled or store exceeds cache capacity).
    async fn write_many_uncached(
        container: &ContainerClient,
        pk_str: &str,
        pk: &PartitionKey,
        collapsed: &HashMap<&str, &[u8]>,
    ) -> StateStoreResult<()> {
        let mut by_bucket: HashMap<usize, Vec<(&str, &[u8])>> = HashMap::new();
        let mut spilled: Vec<(&str, &[u8])> = Vec::new();
        for (&k, &v) in collapsed {
            if v.len() <= BUCKET_INLINE_VALUE_LIMIT {
                by_bucket.entry(bucket_index(k)).or_default().push((k, v));
            } else {
                spilled.push((k, v));
            }
        }

        let mut spill_upsert_ops: Vec<BatchOp> = Vec::new();
        let mut bucket_upsert_ops: Vec<BatchOp> = Vec::new();
        let mut cleanup_spill_deletes: Vec<String> = Vec::new();

        // Fetch affected buckets in one query if > 1 bucket touched, or point read if 1.
        let mut touched_bucket_indices: HashSet<usize> = by_bucket.keys().copied().collect();
        for &(k, _) in &spilled {
            touched_bucket_indices.insert(bucket_index(k));
        }

        let mut existing_buckets: HashMap<usize, HashMap<String, String>> = HashMap::new();
        if touched_bucket_indices.len() == 1 {
            let idx = *touched_bucket_indices.iter().next().expect("non-empty");
            if let Some(doc) = read_item_opt::<StateBucketDoc>(container, pk, &bucket_doc_id(idx))
                .await
                .map_err(StateStoreError::StorageError)?
            {
                existing_buckets.insert(idx, doc.entries);
            }
        } else if !touched_bucket_indices.is_empty() {
            let ids: Vec<String> = touched_bucket_indices
                .iter()
                .map(|&idx| bucket_doc_id(idx))
                .collect();
            let query =
                Query::from("SELECT * FROM c WHERE c.docType = @dt AND ARRAY_CONTAINS(@ids, c.id)")
                    .with_parameter("@dt", DOC_TYPE_KV_BUCKET)
                    .map_err(|e| StateStoreError::StorageError(e.to_string()))?
                    .with_parameter("@ids", ids)
                    .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

            let docs: Vec<StateBucketDoc> = query_partition(container, pk, query)
                .await
                .map_err(StateStoreError::StorageError)?;
            for doc in docs {
                if let Some(idx) = parse_bucket_index(&doc.id) {
                    existing_buckets.insert(idx, doc.entries);
                }
            }
        }

        // Remove any now-spilled keys from their bucket if previously inline.
        let mut modified_buckets: HashSet<usize> = HashSet::new();
        for &(k, v) in &spilled {
            let idx = bucket_index(k);
            if let Some(entries) = existing_buckets.get_mut(&idx) {
                if entries.remove(k).is_some() {
                    modified_buckets.insert(idx);
                }
            }
            let doc = StateEntryDoc {
                id: kv_doc_id(k),
                pk: pk_str.to_string(),
                doc_type: DOC_TYPE_KV.to_string(),
                key: k.to_string(),
                value: encode_b64(v),
            };
            spill_upsert_ops.push(
                BatchOp::upsert_with_id(doc.id.clone(), &doc)
                    .map_err(StateStoreError::SerializationError)?,
            );
        }

        for (idx, pairs) in by_bucket {
            let entries = existing_buckets.entry(idx).or_default();
            let mut est_bytes = estimate_b64_map_bytes(entries);
            for (k, v) in pairs {
                let encoded = encode_b64(v);
                let delta = k.len() + encoded.len() + 16;
                let existing_len = entries.get(k).map_or(0, |old| k.len() + old.len() + 16);
                let next_bytes = est_bytes.saturating_sub(existing_len).saturating_add(delta);
                if next_bytes <= BUCKET_MAX_BYTES {
                    entries.insert(k.to_string(), encoded);
                    est_bytes = next_bytes;
                    modified_buckets.insert(idx);
                    cleanup_spill_deletes.push(kv_doc_id(k));
                } else {
                    if entries.remove(k).is_some() {
                        est_bytes = est_bytes.saturating_sub(existing_len);
                        modified_buckets.insert(idx);
                    }
                    let doc = StateEntryDoc {
                        id: kv_doc_id(k),
                        pk: pk_str.to_string(),
                        doc_type: DOC_TYPE_KV.to_string(),
                        key: k.to_string(),
                        value: encoded,
                    };
                    spill_upsert_ops.push(
                        BatchOp::upsert_with_id(doc.id.clone(), &doc)
                            .map_err(StateStoreError::SerializationError)?,
                    );
                }
            }
        }

        let mut empty_bucket_deletes: Vec<BatchOp> = Vec::new();
        for idx in modified_buckets {
            let id = bucket_doc_id(idx);
            match existing_buckets.remove(&idx) {
                Some(entries) if !entries.is_empty() => {
                    let doc = StateBucketDoc {
                        id: id.clone(),
                        pk: pk_str.to_string(),
                        doc_type: DOC_TYPE_KV_BUCKET.to_string(),
                        entries,
                    };
                    bucket_upsert_ops.push(
                        BatchOp::upsert_with_id(id, &doc)
                            .map_err(StateStoreError::SerializationError)?,
                    );
                }
                _ => {
                    empty_bucket_deletes.push(BatchOp::delete(id));
                }
            }
        }

        // Write destination spill docs BEFORE removing keys from buckets, then update
        // buckets BEFORE deleting empty buckets or superseded spill docs.
        if !spill_upsert_ops.is_empty() {
            execute_parallel_batch_ops(container, pk, spill_upsert_ops, pk_str)
                .await
                .map_err(StateStoreError::StorageError)?;
        }
        if !bucket_upsert_ops.is_empty() {
            execute_parallel_batch_ops(container, pk, bucket_upsert_ops, pk_str)
                .await
                .map_err(StateStoreError::StorageError)?;
        }
        if !empty_bucket_deletes.is_empty() {
            execute_parallel_batch_ops_lenient_deletes(container, pk, empty_bucket_deletes, pk_str)
                .await
                .map_err(StateStoreError::StorageError)?;
        }
        if !cleanup_spill_deletes.is_empty() {
            // Chunk ARRAY_CONTAINS queries by 250 IDs to stay well under Cosmos DB's
            // 256 KB SQL query payload limit.
            let mut del_ops: Vec<BatchOp> = Vec::new();
            for chunk in cleanup_spill_deletes.chunks(250) {
                let query = Query::from(
                    "SELECT c.id FROM c WHERE c.docType = @dt AND ARRAY_CONTAINS(@ids, c.id)",
                )
                .with_parameter("@dt", DOC_TYPE_KV)
                .map_err(|e| StateStoreError::StorageError(e.to_string()))?
                .with_parameter("@ids", chunk)
                .map_err(|e| StateStoreError::StorageError(e.to_string()))?;
                let existing: Vec<drasi_cosmosdb_common::IdOnly> =
                    query_partition(container, pk, query)
                        .await
                        .map_err(StateStoreError::StorageError)?;
                for row in existing {
                    del_ops.push(BatchOp::delete(row.id));
                }
            }
            if !del_ops.is_empty() {
                execute_parallel_batch_ops_lenient_deletes(container, pk, del_ops, pk_str)
                    .await
                    .map_err(StateStoreError::StorageError)?;
            }
        }

        Ok(())
    }
}

#[async_trait]
impl StateStoreProvider for CosmosDbStateStoreProvider {
    async fn get(&self, store_id: &str, key: &str) -> StateStoreResult<Option<Vec<u8>>> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        self.ensure_store_hydrated(&container, store_id, &pk)
            .await?;

        if let Some(hit) = self.cache.get_if_cached(store_id, key) {
            return Ok(hit);
        }

        let bkt_id = bucket_doc_id(bucket_index(key));
        if let Some(bucket) = read_item_opt::<StateBucketDoc>(&container, &pk, &bkt_id)
            .await
            .map_err(StateStoreError::StorageError)?
        {
            if let Some(v_b64) = bucket.entries.get(key) {
                let bytes = decode_b64(v_b64)
                    .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
                return Ok(Some(bytes));
            }
        }

        match read_item_opt::<StateEntryDoc>(&container, &pk, &kv_doc_id(key))
            .await
            .map_err(StateStoreError::StorageError)?
        {
            Some(doc) => {
                let bytes = decode_b64(&doc.value)
                    .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
                Ok(Some(bytes))
            }
            None => Ok(None),
        }
    }

    async fn set(&self, store_id: &str, key: &str, value: Vec<u8>) -> StateStoreResult<()> {
        let mut single = HashMap::with_capacity(1);
        single.insert(key, value.as_slice());
        self.set_many_collapsed(store_id, single).await
    }

    async fn delete(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        Ok(self.delete_many(store_id, &[key]).await? > 0)
    }

    async fn contains_key(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        self.ensure_store_hydrated(&container, store_id, &pk)
            .await?;

        if let Some(hit) = self.cache.get_if_cached(store_id, key) {
            return Ok(hit.is_some());
        }

        Ok(self.get(store_id, key).await?.is_some())
    }

    async fn get_many(
        &self,
        store_id: &str,
        keys: &[&str],
    ) -> StateStoreResult<HashMap<String, Vec<u8>>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }

        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        self.ensure_store_hydrated(&container, store_id, &pk)
            .await?;

        if let Some(found) = self.cache.with_complete(store_id, |store| {
            let mut result = HashMap::with_capacity(keys.len());
            for &k in keys {
                if let Some(v) = store.entries.get(k) {
                    result.insert(k.to_string(), v.clone());
                }
            }
            result
        }) {
            return Ok(found);
        }

        let mut wanted: HashSet<&str> = HashSet::with_capacity(keys.len());
        let mut doc_ids: HashSet<String> = HashSet::new();
        for &k in keys {
            if wanted.insert(k) {
                doc_ids.insert(bucket_doc_id(bucket_index(k)));
                doc_ids.insert(kv_doc_id(k));
            }
        }

        let id_vec: Vec<String> = doc_ids.into_iter().collect();
        let mut spill_matches: Vec<(String, Vec<u8>)> = Vec::new();
        let mut bucket_matches: Vec<(String, Vec<u8>)> = Vec::new();
        for chunk in id_vec.chunks(250) {
            let query = Query::from("SELECT * FROM c WHERE ARRAY_CONTAINS(@ids, c.id)")
                .with_parameter("@ids", chunk)
                .map_err(|e| StateStoreError::StorageError(e.to_string()))?;
            let docs: Vec<StoredStateDoc> = query_partition(&container, &pk, query)
                .await
                .map_err(StateStoreError::StorageError)?;
            for doc in docs {
                match doc {
                    StoredStateDoc::Bucket { entries, .. } => {
                        for (k, v_b64) in entries {
                            if wanted.contains(k.as_str()) {
                                let bytes = decode_b64(&v_b64).map_err(|e| {
                                    StateStoreError::SerializationError(e.to_string())
                                })?;
                                bucket_matches.push((k, bytes));
                            }
                        }
                    }
                    StoredStateDoc::Entry { key, value, .. } => {
                        if wanted.contains(key.as_str()) {
                            let bytes = decode_b64(&value)
                                .map_err(|e| StateStoreError::SerializationError(e.to_string()))?;
                            spill_matches.push((key, bytes));
                        }
                    }
                }
            }
        }

        // Deterministic precedence matching `get()`: bucket entries supersede any leftover spill doc.
        let mut result = HashMap::with_capacity(wanted.len());
        for (k, v) in spill_matches {
            result.insert(k, v);
        }
        for (k, v) in bucket_matches {
            result.insert(k, v);
        }

        Ok(result)
    }

    async fn set_many(&self, store_id: &str, entries: &[(&str, &[u8])]) -> StateStoreResult<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut collapsed: HashMap<&str, &[u8]> = HashMap::with_capacity(entries.len());
        for &(k, v) in entries {
            collapsed.insert(k, v);
        }
        self.set_many_collapsed(store_id, collapsed).await
    }

    async fn delete_many(&self, store_id: &str, keys: &[&str]) -> StateStoreResult<usize> {
        if keys.is_empty() {
            return Ok(0);
        }

        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);
        let lock = self.cache.store_lock(store_id).await;
        let _guard = lock.lock().await;
        self.ensure_store_hydrated_locked(&container, store_id, &pk)
            .await?;

        let mut seen = HashSet::with_capacity(keys.len());
        let unique_keys: Vec<&str> = keys.iter().copied().filter(|k| seen.insert(*k)).collect();

        // Fast path: partition is completely hydrated — compute exact bucket upserts/deletes
        // and spill deletes in memory and commit in <= 64 ops (1 single TransactionalBatch).
        let planned = self.cache.with_complete(store_id, |store| {
            let mut present_keys: Vec<String> = Vec::new();
            let mut bucket_removals: HashMap<usize, HashMap<String, Option<Vec<u8>>>> =
                HashMap::new();
            let mut spill_deletes: Vec<String> = Vec::new();

            for &k in &unique_keys {
                if !store.entries.contains_key(k) {
                    continue;
                }
                present_keys.push(k.to_string());
                if store.spilled_keys.contains(k) {
                    spill_deletes.push(kv_doc_id(k));
                } else {
                    let bkt = bucket_index(k);
                    bucket_removals
                        .entry(bkt)
                        .or_default()
                        .insert(k.to_string(), None);
                }
            }

            if present_keys.is_empty() {
                return Ok((0usize, Vec::new(), Vec::new()));
            }

            let mut ops: Vec<BatchOp> =
                Vec::with_capacity(bucket_removals.len() + spill_deletes.len());
            for id in spill_deletes {
                ops.push(BatchOp::delete(id));
            }
            for (bkt, removals) in bucket_removals {
                let remaining = store.build_bucket_entries_map(bkt, &removals);
                let id = bucket_doc_id(bkt);
                if remaining.is_empty() {
                    ops.push(BatchOp::delete(id));
                } else {
                    let doc = StateBucketDoc {
                        id: id.clone(),
                        pk: pk_str.clone(),
                        doc_type: DOC_TYPE_KV_BUCKET.to_string(),
                        entries: remaining,
                    };
                    ops.push(
                        BatchOp::upsert_with_id(id, &doc)
                            .map_err(StateStoreError::SerializationError)?,
                    );
                }
            }
            Ok((present_keys.len(), present_keys, ops))
        });

        if let Some(plan_res) = planned {
            let (deleted_count, removed_keys, ops) = plan_res?;
            if deleted_count == 0 {
                return Ok(0);
            }
            if let Err(err) = execute_parallel_batch_ops(&container, &pk, ops, &pk_str).await {
                self.cache.invalidate_store(store_id);
                return Err(StateStoreError::StorageError(err));
            }
            self.cache.with_complete_mut(store_id, |store| {
                for k in &removed_keys {
                    store.entries.remove(k);
                    store.spilled_keys.remove(k);
                    store.bucket_keys[bucket_index(k)].remove(k);
                }
            });
            return Ok(deleted_count);
        }

        // Uncached / oversized fallback: read affected buckets & delete spill docs.
        let mut buckets_to_check: HashMap<usize, Vec<&str>> = HashMap::new();
        for &k in &unique_keys {
            buckets_to_check.entry(bucket_index(k)).or_default().push(k);
        }

        let bkt_ids: Vec<String> = buckets_to_check
            .keys()
            .map(|&idx| bucket_doc_id(idx))
            .collect();
        let query =
            Query::from("SELECT * FROM c WHERE c.docType = @dt AND ARRAY_CONTAINS(@ids, c.id)")
                .with_parameter("@dt", DOC_TYPE_KV_BUCKET)
                .map_err(|e| StateStoreError::StorageError(e.to_string()))?
                .with_parameter("@ids", bkt_ids)
                .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        let bkt_docs: Vec<StateBucketDoc> = query_partition(&container, &pk, query)
            .await
            .map_err(StateStoreError::StorageError)?;

        let mut deleted_count = 0usize;
        let mut removed_from_buckets: HashSet<&str> = HashSet::new();
        let mut ops: Vec<BatchOp> = Vec::new();
        let mut del_bucket_ops: Vec<BatchOp> = Vec::new();

        for mut doc in bkt_docs {
            if let Some(idx) = parse_bucket_index(&doc.id) {
                let mut changed = false;
                if let Some(cand_keys) = buckets_to_check.get(&idx) {
                    for &k in cand_keys {
                        if doc.entries.remove(k).is_some() {
                            deleted_count += 1;
                            removed_from_buckets.insert(k);
                            changed = true;
                        }
                    }
                }
                if changed {
                    if doc.entries.is_empty() {
                        del_bucket_ops.push(BatchOp::delete(doc.id));
                    } else {
                        ops.push(
                            BatchOp::upsert_with_id(doc.id.clone(), &doc)
                                .map_err(StateStoreError::SerializationError)?,
                        );
                    }
                }
            }
        }

        // Invalidate any partial cache BEFORE issuing uncached writes so a mid-way
        // failure can never leave deleted keys cached in memory.
        self.cache.invalidate_store(store_id);

        if !ops.is_empty() {
            execute_parallel_batch_ops(&container, &pk, ops, &pk_str)
                .await
                .map_err(StateStoreError::StorageError)?;
        }
        if !del_bucket_ops.is_empty() {
            execute_parallel_batch_ops_lenient_deletes(&container, &pk, del_bucket_ops, &pk_str)
                .await
                .map_err(StateStoreError::StorageError)?;
        }

        // Check remaining keys against spill docs (`kv:{hash}`).
        let spill_candidates: Vec<String> = unique_keys
            .iter()
            .filter(|k| !removed_from_buckets.contains(**k))
            .map(|k| kv_doc_id(k))
            .collect();
        if !spill_candidates.is_empty() {
            if spill_candidates.len() == 1 {
                if delete_item_ignore_missing(&container, &pk, &spill_candidates[0])
                    .await
                    .map_err(StateStoreError::StorageError)?
                {
                    deleted_count += 1;
                }
            } else {
                let spill_ops: Vec<BatchOp> =
                    spill_candidates.into_iter().map(BatchOp::delete).collect();
                deleted_count +=
                    execute_parallel_batch_ops_lenient_deletes(&container, &pk, spill_ops, &pk_str)
                        .await
                        .map_err(StateStoreError::StorageError)?;
            }
        }

        self.cache.invalidate_store(store_id);
        Ok(deleted_count)
    }

    async fn clear_store(&self, store_id: &str) -> StateStoreResult<usize> {
        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);
        let lock = self.cache.store_lock(store_id).await;
        let _guard = lock.lock().await;
        self.ensure_store_hydrated_locked(&container, store_id, &pk)
            .await?;

        let planned = self.cache.with_complete(store_id, |store| {
            let key_count = store.entries.len();
            let mut ops: Vec<BatchOp> = Vec::new();
            for (idx, keys) in store.bucket_keys.iter().enumerate() {
                if !keys.is_empty() {
                    ops.push(BatchOp::delete(bucket_doc_id(idx)));
                }
            }
            for k in &store.spilled_keys {
                ops.push(BatchOp::delete(kv_doc_id(k)));
            }
            (key_count, ops)
        });

        let (key_count, ops) = match planned {
            Some(pair) => pair,
            None => {
                let docs = Self::query_all_state_docs(&container, &pk).await?;
                let mut count = 0usize;
                let mut ops = Vec::with_capacity(docs.len());
                for doc in docs {
                    match doc {
                        StoredStateDoc::Bucket { id, entries } => {
                            count += entries.len();
                            ops.push(BatchOp::delete(id));
                        }
                        StoredStateDoc::Entry { id, .. } => {
                            count += 1;
                            ops.push(BatchOp::delete(id));
                        }
                    }
                }
                (count, ops)
            }
        };

        if ops.is_empty() {
            self.cache.clear_committed(store_id);
            return Ok(0);
        }

        if let Err(err) =
            execute_parallel_batch_ops_lenient_deletes(&container, &pk, ops, &pk_str).await
        {
            self.cache.invalidate_store(store_id);
            return Err(StateStoreError::StorageError(err));
        }

        self.cache.clear_committed(store_id);
        Ok(key_count)
    }

    async fn list_keys(&self, store_id: &str) -> StateStoreResult<Vec<String>> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        self.ensure_store_hydrated(&container, store_id, &pk)
            .await?;

        if let Some(keys) = self
            .cache
            .with_complete(store_id, |store| store.entries.keys().cloned().collect())
        {
            return Ok(keys);
        }

        let docs = Self::query_all_state_docs(&container, &pk).await?;
        let mut keys = HashSet::new();
        for doc in docs {
            match doc {
                StoredStateDoc::Bucket { entries, .. } => keys.extend(entries.into_keys()),
                StoredStateDoc::Entry { key, .. } => {
                    keys.insert(key);
                }
            }
        }
        Ok(keys.into_iter().collect())
    }

    async fn store_exists(&self, store_id: &str) -> StateStoreResult<bool> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        self.ensure_store_hydrated(&container, store_id, &pk)
            .await?;

        if let Some(exists) = self
            .cache
            .with_complete(store_id, |store| !store.entries.is_empty())
        {
            return Ok(exists);
        }

        let query = Query::from("SELECT TOP 1 VALUE 1 FROM c WHERE c.docType IN (@bkt, @kv)")
            .with_parameter("@bkt", DOC_TYPE_KV_BUCKET)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?
            .with_parameter("@kv", DOC_TYPE_KV)
            .map_err(|e| StateStoreError::StorageError(e.to_string()))?;

        let rows: Vec<i64> = query_partition(&container, &pk, query)
            .await
            .map_err(StateStoreError::StorageError)?;
        Ok(!rows.is_empty())
    }

    async fn key_count(&self, store_id: &str) -> StateStoreResult<usize> {
        let container = self.container_client().await?;
        let (_, pk) = self.pk_parts(store_id);
        self.ensure_store_hydrated(&container, store_id, &pk)
            .await?;

        if let Some(count) = self
            .cache
            .with_complete(store_id, |store| store.entries.len())
        {
            return Ok(count);
        }

        let docs = Self::query_all_state_docs(&container, &pk).await?;
        let mut keys = HashSet::new();
        for doc in docs {
            match doc {
                StoredStateDoc::Bucket { entries, .. } => keys.extend(entries.into_keys()),
                StoredStateDoc::Entry { key, .. } => {
                    keys.insert(key);
                }
            }
        }
        Ok(keys.len())
    }

    async fn sync(&self) -> StateStoreResult<()> {
        Ok(())
    }

    fn is_durable(&self) -> bool {
        true
    }
}

impl CosmosDbStateStoreProvider {
    async fn set_many_collapsed(
        &self,
        store_id: &str,
        collapsed: HashMap<&str, &[u8]>,
    ) -> StateStoreResult<()> {
        let container = self.container_client().await?;
        let (pk_str, pk) = self.pk_parts(store_id);
        let lock = self.cache.store_lock(store_id).await;
        let _guard = lock.lock().await;
        self.ensure_store_hydrated_locked(&container, store_id, &pk)
            .await?;

        // Fast path: complete in-memory partition lets us pack all touched keys into <= 64
        // bucket docs (1 single TransactionalBatch) and skip no-op writes with zero extra reads.
        let planned = self.cache.with_complete(store_id, |store| {
            let mut bucket_overrides: HashMap<usize, HashMap<String, Option<Vec<u8>>>> =
                HashMap::new();
            let mut bucket_sizes: HashMap<usize, usize> = HashMap::new();
            let mut new_spilled: Vec<(String, Vec<u8>)> = Vec::new();
            let mut delete_spilled: Vec<String> = Vec::new();
            let mut new_key_count = store.entries.len();

            for (&k, &v) in &collapsed {
                if let Some(existing) = store.entries.get(k) {
                    if existing.as_slice() == v {
                        continue; // Identical committed value — skip write.
                    }
                } else {
                    new_key_count += 1;
                }

                let bkt = bucket_index(k);
                let was_spilled = store.spilled_keys.contains(k);
                let was_in_bucket = store.bucket_keys[bkt].contains(k);

                let fits_inline = if v.len() <= BUCKET_INLINE_VALUE_LIMIT {
                    let cur_size = *bucket_sizes
                        .entry(bkt)
                        .or_insert_with(|| store.estimated_bucket_bytes(bkt, "", 0));
                    let old_contrib = if was_in_bucket {
                        store
                            .entries
                            .get(k)
                            .map_or(0, |old| k.len() + (old.len() * 4 / 3) + 16)
                    } else {
                        0
                    };
                    let new_contrib = k.len() + (v.len() * 4 / 3) + 16;
                    let projected = cur_size
                        .saturating_sub(old_contrib)
                        .saturating_add(new_contrib);
                    if projected <= BUCKET_MAX_BYTES {
                        bucket_sizes.insert(bkt, projected);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };

                if fits_inline {
                    bucket_overrides
                        .entry(bkt)
                        .or_default()
                        .insert(k.to_string(), Some(v.to_vec()));
                    if was_spilled {
                        delete_spilled.push(kv_doc_id(k));
                    }
                } else {
                    new_spilled.push((k.to_string(), v.to_vec()));
                    if was_in_bucket {
                        bucket_overrides
                            .entry(bkt)
                            .or_default()
                            .insert(k.to_string(), None);
                    }
                }
            }

            if bucket_overrides.is_empty() && new_spilled.is_empty() && delete_spilled.is_empty() {
                return Ok((
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    HashMap::new(),
                    Vec::new(),
                    new_key_count > self.cache.capacity,
                ));
            }

            let mut spill_upsert_ops: Vec<BatchOp> = Vec::with_capacity(new_spilled.len());
            for (k, v) in &new_spilled {
                let doc = StateEntryDoc {
                    id: kv_doc_id(k),
                    pk: pk_str.clone(),
                    doc_type: DOC_TYPE_KV.to_string(),
                    key: k.clone(),
                    value: encode_b64(v),
                };
                spill_upsert_ops.push(
                    BatchOp::upsert_with_id(doc.id.clone(), &doc)
                        .map_err(StateStoreError::SerializationError)?,
                );
            }

            let mut bucket_upsert_ops: Vec<BatchOp> = Vec::with_capacity(bucket_overrides.len());
            let mut delete_ops: Vec<BatchOp> = Vec::with_capacity(delete_spilled.len());
            for (&bkt, overrides) in &bucket_overrides {
                let entries_map = store.build_bucket_entries_map(bkt, overrides);
                let id = bucket_doc_id(bkt);
                if entries_map.is_empty() {
                    delete_ops.push(BatchOp::delete(id));
                } else {
                    let doc = StateBucketDoc {
                        id: id.clone(),
                        pk: pk_str.clone(),
                        doc_type: DOC_TYPE_KV_BUCKET.to_string(),
                        entries: entries_map,
                    };
                    bucket_upsert_ops.push(
                        BatchOp::upsert_with_id(id, &doc)
                            .map_err(StateStoreError::SerializationError)?,
                    );
                }
            }
            for id in delete_spilled {
                delete_ops.push(BatchOp::delete(id));
            }

            Ok((
                spill_upsert_ops,
                bucket_upsert_ops,
                delete_ops,
                bucket_overrides,
                new_spilled,
                new_key_count > self.cache.capacity,
            ))
        });

        if let Some(plan_res) = planned {
            let (
                spill_upsert_ops,
                bucket_upsert_ops,
                delete_ops,
                bucket_overrides,
                new_spilled,
                exceeded_capacity,
            ) = plan_res?;
            if spill_upsert_ops.is_empty() && bucket_upsert_ops.is_empty() && delete_ops.is_empty()
            {
                return Ok(());
            }

            // Fast path: when all ops fit in ONE atomic TransactionalBatch, commit them together.
            let total_ops = spill_upsert_ops.len() + bucket_upsert_ops.len() + delete_ops.len();
            let mut combined = Vec::with_capacity(total_ops);
            combined.extend(spill_upsert_ops);
            let bucket_offset = combined.len();
            combined.extend(bucket_upsert_ops);
            let delete_offset = combined.len();
            combined.extend(delete_ops);

            let write_result = if fits_single_batch(&combined) {
                execute_atomic_batch_ops(&container, &pk, combined, &pk_str).await
            } else {
                // Multi-chunk path: commit destination spill docs -> bucket upserts -> deletes
                // in strict phase order so bucket<->spill transitions never lose data or serve
                // phantom 404s if a later chunk fails.
                let delete_phase = combined.split_off(delete_offset);
                let bucket_phase = combined.split_off(bucket_offset);
                let spill_phase = combined;

                let mut res = Ok(());
                if !spill_phase.is_empty() {
                    res = execute_parallel_batch_ops(&container, &pk, spill_phase, &pk_str).await;
                }
                if res.is_ok() && !bucket_phase.is_empty() {
                    res = execute_parallel_batch_ops(&container, &pk, bucket_phase, &pk_str).await;
                }
                if res.is_ok() && !delete_phase.is_empty() {
                    res = execute_parallel_batch_ops_lenient_deletes(
                        &container,
                        &pk,
                        delete_phase,
                        &pk_str,
                    )
                    .await
                    .map(|_| ());
                }
                res
            };

            if let Err(err) = write_result {
                self.cache.invalidate_store(store_id);
                return Err(StateStoreError::StorageError(err));
            }
            if exceeded_capacity {
                self.cache.invalidate_store(store_id);
            } else {
                self.cache.with_complete_mut(store_id, |store| {
                    for (bkt, overrides) in bucket_overrides {
                        for (k, val_opt) in overrides {
                            match val_opt {
                                Some(val) => {
                                    store.spilled_keys.remove(&k);
                                    store.bucket_keys[bkt].insert(k.clone());
                                    store.entries.insert(k, val);
                                }
                                None => {
                                    store.bucket_keys[bkt].remove(&k);
                                }
                            }
                        }
                    }
                    for (k, val) in new_spilled {
                        store.bucket_keys[bucket_index(&k)].remove(&k);
                        store.spilled_keys.insert(k.clone());
                        store.entries.insert(k, val);
                    }
                });
            }
            return Ok(());
        }

        // Uncached / oversized fallback.
        if let Err(err) = Self::write_many_uncached(&container, &pk_str, &pk, &collapsed).await {
            self.cache.invalidate_store(store_id);
            return Err(err);
        }
        self.cache.invalidate_store(store_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_builders_and_indexing_policy() {
        let p = CosmosDbStateStoreProvider::with_account_key(
            "https://acct.documents.azure.com:443/",
            "key==",
            "drasi",
            "state",
        )
        .with_partition_key_prefix("state:")
        .with_auto_create_resources(true)
        .with_region("East US");

        assert_eq!(p.database(), "drasi");
        assert_eq!(p.container(), "state");
        assert_eq!(p.partition_key_prefix(), Some("state:"));
        assert!(p.is_durable());

        let policy = default_indexing_policy();
        assert!(policy.automatic);
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/value/?"));
    }

    #[test]
    fn kv_doc_id_handles_special_chars_and_long_keys() {
        let key = format!("a/b\\c?d#e/{}", "x".repeat(500));
        let id = kv_doc_id(&key);
        assert!(id.starts_with("kv:"));
        assert!(id.len() < 64);
        assert!(!id.contains('/'));
        assert!(!id.contains('\\'));
        assert!(!id.contains('?'));
        assert!(!id.contains('#'));
    }

    #[test]
    fn bucket_index_and_id_parsing_boundaries() {
        for i in 0..200 {
            let key = format!("k-{i}");
            let idx = bucket_index(&key);
            assert!(idx < NUM_BUCKETS);
            assert_eq!(idx, bucket_index(&key));
            let doc_id = bucket_doc_id(idx);
            assert_eq!(parse_bucket_index(&doc_id), Some(idx));
        }

        // Valid boundaries & malformed IDs.
        assert_eq!(parse_bucket_index("bkt:00"), Some(0));
        assert_eq!(parse_bucket_index("bkt:63"), Some(63));
        assert_eq!(parse_bucket_index("bkt:64"), None);
        assert_eq!(parse_bucket_index("bkt:xx"), None);
        assert_eq!(parse_bucket_index("kv:00"), None);
    }

    #[test]
    fn bucket_packing_size_estimates_and_override_merging() {
        let mut store = StoreCacheEntry::new(true);
        let bkt = bucket_index("k1");
        store.entries.insert("k1".into(), vec![0u8; 1024]);
        store.bucket_keys[bkt].insert("k1".into());
        store.entries.insert("k2".into(), vec![1u8; 2048]);
        store.bucket_keys[bkt].insert("k2".into());

        assert!(
            store.estimated_bucket_bytes(bkt, "k3", BUCKET_INLINE_VALUE_LIMIT) <= BUCKET_MAX_BYTES
        );
        assert!(store.estimated_bucket_bytes(bkt, "k3", BUCKET_MAX_BYTES) > BUCKET_MAX_BYTES);

        // build_bucket_entries_map applies updates, deletions, and additions accurately.
        let mut overrides = HashMap::new();
        overrides.insert("k1".into(), Some(b"updated".to_vec()));
        overrides.insert("k2".into(), None);
        overrides.insert("k3".into(), Some(b"added".to_vec()));
        let merged = store.build_bucket_entries_map(bkt, &overrides);
        assert_eq!(merged.len(), 2);
        assert_eq!(decode_b64(&merged["k1"]).unwrap(), b"updated");
        assert!(!merged.contains_key("k2"));
        assert_eq!(decode_b64(&merged["k3"]).unwrap(), b"added");
    }
}
