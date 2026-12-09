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

//! Cosmos DB-backed [`WalProvider`] implementation.
//!
//! Each registered source maps to one logical partition (`/pk = {prefix}{source_id}`):
//! - `wal:meta` (`docType = "wal_meta"`) — monotonic sequence counter
//! - `wb:{first_seq:020}` (`docType = "wal_batch"`) — packed batch of one or more
//!   versioned serialized `SourceChange` entries ordered by `lastSeqKey`
//!
//! Concurrent `append()` calls coalesce via leader-follower group commit into a
//! single packed `WalBatchDoc` + `wal:meta` `TransactionalBatch`, reducing Cosmos DB
//! item writes and RU cost by an order of magnitude under concurrency while
//! preserving strict synchronous durability before `append()` returns.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use azure_core::credentials::TokenCredential;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::models::{
    CompositeIndex, CompositeIndexOrder, CompositeIndexProperty, IndexingMode, IndexingPolicy,
};
use azure_data_cosmos::{PartitionKey, Query};
use drasi_core::models::SourceChange;
use drasi_cosmosdb_common::{
    decode_b64, encode_b64, execute_atomic_batch_ops, execute_batch_ops,
    execute_parallel_batch_ops_lenient_deletes, fits_single_batch, query_partition, read_item_opt,
    u64_sort_key, BatchOp, CosmosConnectionConfig, CosmosContainerHandle, IdOnly, MAX_BATCH_BYTES,
    MAX_BATCH_OPS,
};
use drasi_lib::{CapacityPolicy, WalError, WalProvider, WriteAheadLogConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, Mutex, RwLock};

use crate::dto::{SourceChangeDto, WalRecord, WAL_FORMAT_VERSION};

const DOC_TYPE_WAL_BATCH: &str = "wal_batch";
const DOC_TYPE_WAL_META: &str = "wal_meta";
const META_DOC_ID: &str = "wal:meta";

/// Maximum serialized byte size of a single packed `WalBatchDoc`.
/// Kept under half of `MAX_BATCH_BYTES` (1.8 MB) so a new batch + a trimmed oldest batch
/// + `wal:meta` + deletes always fit in ONE single atomic `TransactionalBatch`.
const MAX_WAL_BATCH_DOC_BYTES: usize = 750_000;

/// Maximum number of events packed into a single group-commit `WalBatchDoc`.
const MAX_WAL_BATCH_DOC_EVENTS: usize = 256;

/// Number of oldest `WalBatchDoc`s cached in memory for zero-read rollover evictions.
const OLDEST_BATCH_CACHE_LIMIT: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalMetaDoc {
    id: String,
    pk: String,
    #[serde(rename = "docType")]
    doc_type: String,
    counter: String,
    version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalBatchEntry {
    /// Decimal string encoding of sequence `u64` to avoid IEEE-754 f64 rounding in JSON.
    seq: String,
    data: String,
}

impl WalBatchEntry {
    fn parsed_seq(&self) -> Result<u64, WalError> {
        self.seq
            .parse::<u64>()
            .map_err(|e| WalError::SerializationError(format!("invalid WAL sequence: {e}")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WalBatchDoc {
    id: String,
    pk: String,
    #[serde(rename = "docType")]
    doc_type: String,
    #[serde(rename = "firstSeqKey")]
    first_seq_key: String,
    #[serde(rename = "lastSeqKey")]
    last_seq_key: String,
    version: u32,
    entries: Vec<WalBatchEntry>,
}

impl WalBatchDoc {
    fn first_seq(&self) -> Result<u64, WalError> {
        self.first_seq_key
            .parse::<u64>()
            .map_err(|e| WalError::SerializationError(format!("invalid WAL firstSeqKey: {e}")))
    }

    fn last_seq(&self) -> Result<u64, WalError> {
        self.last_seq_key
            .parse::<u64>()
            .map_err(|e| WalError::SerializationError(format!("invalid WAL lastSeqKey: {e}")))
    }
}

fn batch_doc_id(first_seq: u64) -> String {
    format!("wb:{}", u64_sort_key(first_seq))
}

/// Recommended Cosmos DB indexing policy for WAL containers:
/// excludes `/entries/?` payload arrays and indexes `(docType, lastSeqKey ASC/DESC)`.
pub fn default_indexing_policy() -> IndexingPolicy {
    let mut policy = IndexingPolicy::default()
        .with_indexing_mode(IndexingMode::Consistent)
        .with_included_path("/*")
        .with_excluded_path("/entries/?")
        .with_excluded_path("/data/?")
        .with_excluded_path("/\"_etag\"/?");
    policy.automatic = true;

    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/lastSeqKey",
                CompositeIndexOrder::Ascending,
            )),
    );
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/lastSeqKey",
                CompositeIndexOrder::Descending,
            )),
    );

    policy
}

/// In-memory per-source write state guarded by `SourceWalState::write_state`.
///
/// Tracks `event_count` and an ascending prefix of the oldest retained
/// [`WalBatchDoc`]s so steady-state `append()`, `OverwriteOldest` rollover,
/// and `oldest_sequence()` avoid per-event Cosmos DB read queries.
struct WalWriteState {
    event_count: u64,
    oldest_batches: VecDeque<WalBatchDoc>,
    /// True when `oldest_batches` holds ALL retained batches in Cosmos DB.
    batches_complete: bool,
    /// Set by `delete_wal()` to fence in-flight `append()` callers that still hold `Arc<SourceWalState>`.
    deleted: bool,
}

impl WalWriteState {
    fn new(event_count: u64, batches: Vec<WalBatchDoc>, complete: bool) -> Self {
        Self {
            event_count,
            oldest_batches: batches.into_iter().collect(),
            batches_complete: complete,
            deleted: false,
        }
    }

    fn oldest_seq(&self) -> Option<u64> {
        self.oldest_batches.front().and_then(|b| b.first_seq().ok())
    }

    fn push_new_batch(&mut self, doc: WalBatchDoc, added_events: u64) {
        self.event_count += added_events;
        if self.batches_complete && self.oldest_batches.len() < OLDEST_BATCH_CACHE_LIMIT {
            self.oldest_batches.push_back(doc);
        } else {
            self.batches_complete = false;
        }
    }
}

/// Plan whole-batch deletions and optional head-batch trim to evict `to_evict` oldest events.
fn plan_overwrite_evictions(
    oldest_batches: &VecDeque<WalBatchDoc>,
    mut to_evict: usize,
) -> Result<(Vec<String>, Option<WalBatchDoc>, u64), WalError> {
    let mut delete_batch_ids = Vec::new();
    let mut trimmed_batch = None;
    let mut evicted_events = 0u64;

    for batch in oldest_batches {
        if to_evict == 0 {
            break;
        }
        if batch.entries.len() <= to_evict {
            delete_batch_ids.push(batch.id.clone());
            evicted_events += batch.entries.len() as u64;
            to_evict -= batch.entries.len();
        } else {
            let mut trimmed = batch.clone();
            trimmed.entries.drain(..to_evict);
            if let Some(first) = trimmed.entries.first() {
                trimmed.first_seq_key = u64_sort_key(first.parsed_seq()?);
            }
            evicted_events += to_evict as u64;
            trimmed_batch = Some(trimmed);
            to_evict = 0;
        }
    }

    Ok((delete_batch_ids, trimmed_batch, evicted_events))
}

/// Plan whole-batch deletions and optional mid-batch trim for `prune_up_to(sequence)`.
fn plan_prune_batches(
    batches: Vec<WalBatchDoc>,
    sequence: u64,
) -> Result<(Vec<BatchOp>, Option<WalBatchDoc>, u64), WalError> {
    let mut delete_ops = Vec::new();
    let mut trimmed_doc = None;
    let mut pruned_count = 0u64;

    for mut batch in batches {
        let last_seq = batch.last_seq()?;
        if last_seq <= sequence {
            pruned_count += batch.entries.len() as u64;
            delete_ops.push(BatchOp::delete(batch.id));
        } else {
            let before = batch.entries.len();
            batch
                .entries
                .retain(|e| e.parsed_seq().map_or(true, |s| s > sequence));
            let removed = before - batch.entries.len();
            if removed > 0 {
                pruned_count += removed as u64;
                if let Some(first) = batch.entries.first() {
                    batch.first_seq_key = u64_sort_key(first.parsed_seq()?);
                    trimmed_doc = Some(batch);
                } else {
                    delete_ops.push(BatchOp::delete(batch.id));
                }
            }
        }
    }

    Ok((delete_ops, trimmed_doc, pruned_count))
}

struct PendingAppend {
    data_b64: String,
    approx_bytes: usize,
    reply: oneshot::Sender<Result<u64, WalError>>,
}

struct SourceWalState {
    config: WriteAheadLogConfig,
    pk_str: String,
    pk: PartitionKey,
    counter: AtomicU64,
    pending_queue: std::sync::Mutex<VecDeque<PendingAppend>>,
    write_state: Mutex<WalWriteState>,
}

/// Azure Cosmos DB-backed Write-Ahead Log provider.
pub struct CosmosDbWalProvider {
    handle: CosmosContainerHandle,
    states: Arc<RwLock<HashMap<String, Arc<SourceWalState>>>>,
}

impl fmt::Debug for CosmosDbWalProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosDbWalProvider")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl CosmosDbWalProvider {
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
            states: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Optional prefix prepended to every logical partition key (`{prefix}{source_id}`).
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
    pub async fn container_client(&self) -> Result<ContainerClient, WalError> {
        self.handle
            .container_client()
            .await
            .map_err(WalError::StorageError)
    }

    fn validate_source_id(source_id: &str) -> Result<(), WalError> {
        if source_id.is_empty() {
            return Err(WalError::InvalidSourceId(
                source_id.to_string(),
                "source_id must not be empty".to_string(),
            ));
        }
        if source_id == "." || source_id == ".." || source_id.starts_with('.') {
            return Err(WalError::InvalidSourceId(
                source_id.to_string(),
                "source_id must not start with '.'".to_string(),
            ));
        }
        for ch in source_id.chars() {
            if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
                return Err(WalError::InvalidSourceId(
                    source_id.to_string(),
                    format!(
                        "source_id may contain only ASCII alphanumerics, '_', or '-' (found '{ch}')"
                    ),
                ));
            }
        }
        Ok(())
    }

    async fn get_state(&self, source_id: &str) -> Result<Arc<SourceWalState>, WalError> {
        self.states
            .read()
            .await
            .get(source_id)
            .cloned()
            .ok_or_else(|| WalError::SourceNotRegistered(source_id.to_string()))
    }

    async fn query_oldest_batches(
        container: &ContainerClient,
        pk: &PartitionKey,
        limit: usize,
    ) -> Result<Vec<WalBatchDoc>, WalError> {
        let query = Query::from(format!(
            "SELECT TOP {limit} * FROM c WHERE c.docType = @dt ORDER BY c.lastSeqKey ASC"
        ))
        .with_parameter("@dt", DOC_TYPE_WAL_BATCH)
        .map_err(|e| WalError::StorageError(e.to_string()))?;
        query_partition(container, pk, query)
            .await
            .map_err(WalError::StorageError)
    }

    async fn query_all_batches(
        container: &ContainerClient,
        pk: &PartitionKey,
    ) -> Result<Vec<WalBatchDoc>, WalError> {
        let query = Query::from("SELECT * FROM c WHERE c.docType = @dt ORDER BY c.lastSeqKey ASC")
            .with_parameter("@dt", DOC_TYPE_WAL_BATCH)
            .map_err(|e| WalError::StorageError(e.to_string()))?;
        query_partition(container, pk, query)
            .await
            .map_err(WalError::StorageError)
    }

    async fn recover_state(
        container: &ContainerClient,
        pk: &PartitionKey,
    ) -> Result<(u64, WalWriteState), WalError> {
        let meta = read_item_opt::<WalMetaDoc>(container, pk, META_DOC_ID)
            .await
            .map_err(WalError::StorageError)?;

        let all_batches = Self::query_all_batches(container, pk).await?;
        let total_events: u64 = all_batches.iter().map(|b| b.entries.len() as u64).sum();
        let max_event_seq = match all_batches.last() {
            Some(last) => last.last_seq()?,
            None => 0,
        };

        let counter = match meta {
            Some(m) => {
                let c = m.counter.parse::<u64>().map_err(|e| {
                    WalError::SerializationError(format!("invalid WAL counter: {e}"))
                })?;
                c.max(max_event_seq)
            }
            None => max_event_seq,
        };

        let complete = all_batches.len() <= OLDEST_BATCH_CACHE_LIMIT;
        let cached: Vec<WalBatchDoc> = all_batches
            .into_iter()
            .take(OLDEST_BATCH_CACHE_LIMIT)
            .collect();

        Ok((counter, WalWriteState::new(total_events, cached, complete)))
    }

    /// Re-synchronize in-memory WAL tracking AND monotonic sequence counter from Cosmos DB
    /// after a write error so `counter`, `event_count`, and `oldest_batches` never drift
    /// from persisted state or reuse an already-committed sequence/document ID.
    async fn resync_write_state(
        container: &ContainerClient,
        pk: &PartitionKey,
        counter: &AtomicU64,
        ws: &mut WalWriteState,
    ) {
        if let Ok((recovered_counter, recovered)) = Self::recover_state(container, pk).await {
            counter.fetch_max(recovered_counter, Ordering::SeqCst);
            let deleted = ws.deleted;
            *ws = recovered;
            ws.deleted = deleted;
        }
    }

    /// Drain pending appends and commit them atomically as ONE packed `WalBatchDoc`
    /// + `wal:meta` (plus any oldest-batch evictions/trim).
    async fn flush_group_commit_batch(
        source_id: &str,
        state: &SourceWalState,
        container: &ContainerClient,
        ws: &mut WalWriteState,
    ) {
        if ws.deleted {
            let mut q = state
                .pending_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while let Some(item) = q.pop_front() {
                let _ = item
                    .reply
                    .send(Err(WalError::SourceNotRegistered(source_id.to_string())));
            }
            return;
        }

        let max_events = state.config.max_events;
        let current_count = ws.event_count;

        let (max_items, reject_excess) = match state.config.capacity_policy {
            CapacityPolicy::RejectIncoming => {
                let remaining = max_events.saturating_sub(current_count) as usize;
                (remaining.min(MAX_WAL_BATCH_DOC_EVENTS), true)
            }
            CapacityPolicy::OverwriteOldest => (
                (max_events as usize).clamp(1, MAX_WAL_BATCH_DOC_EVENTS),
                false,
            ),
        };

        let mut batch_items: Vec<PendingAppend> = Vec::new();
        let mut rejected_items: Vec<PendingAppend> = Vec::new();
        {
            let mut q = state
                .pending_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if reject_excess && max_items == 0 {
                while let Some(item) = q.pop_front() {
                    rejected_items.push(item);
                }
            } else {
                let mut total_bytes: usize = 512;
                while batch_items.len() < max_items {
                    let Some(front) = q.front() else {
                        break;
                    };
                    if !batch_items.is_empty()
                        && total_bytes.saturating_add(front.approx_bytes) > MAX_WAL_BATCH_DOC_BYTES
                    {
                        break;
                    }
                    let Some(item) = q.pop_front() else {
                        break;
                    };
                    total_bytes = total_bytes.saturating_add(item.approx_bytes);
                    batch_items.push(item);
                }
            }
        }

        for item in rejected_items {
            let _ = item
                .reply
                .send(Err(WalError::CapacityExhausted(source_id.to_string())));
        }
        if batch_items.is_empty() {
            return;
        }

        let batch_len = batch_items.len();
        let mut delete_batch_ids: Vec<String> = Vec::new();
        let mut trimmed_batch: Option<WalBatchDoc> = None;
        let mut evicted_events: u64 = 0;

        if state.config.capacity_policy == CapacityPolicy::OverwriteOldest {
            let projected = current_count.saturating_add(batch_len as u64);
            if projected > max_events {
                let to_evict = (projected - max_events) as usize;

                loop {
                    let cached_events: usize =
                        ws.oldest_batches.iter().map(|b| b.entries.len()).sum();
                    if cached_events >= to_evict || ws.batches_complete {
                        break;
                    }
                    let fetch = (ws.oldest_batches.len() + OLDEST_BATCH_CACHE_LIMIT).max(64);
                    match Self::query_oldest_batches(container, &state.pk, fetch).await {
                        Ok(fetched) => {
                            let is_complete = fetched.len() < fetch;
                            ws.oldest_batches = fetched.into_iter().collect();
                            ws.batches_complete = is_complete;
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            for item in batch_items {
                                let _ = item.reply.send(Err(WalError::StorageError(msg.clone())));
                            }
                            return;
                        }
                    }
                }

                match plan_overwrite_evictions(&ws.oldest_batches, to_evict) {
                    Ok((dels, trimmed, count)) => {
                        delete_batch_ids = dels;
                        trimmed_batch = trimmed;
                        evicted_events = count;
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        for item in batch_items {
                            let _ = item
                                .reply
                                .send(Err(WalError::SerializationError(msg.clone())));
                        }
                        return;
                    }
                }
            }
        }

        let reserved = 2 + usize::from(trimmed_batch.is_some());
        let max_inline_deletes = MAX_BATCH_OPS.saturating_sub(reserved);
        if delete_batch_ids.len() > max_inline_deletes {
            let overflow = delete_batch_ids.len() - max_inline_deletes;
            let pre_evict: Vec<BatchOp> = delete_batch_ids
                .drain(..overflow)
                .map(BatchOp::delete)
                .collect();
            if let Err(err) = execute_parallel_batch_ops_lenient_deletes(
                container,
                &state.pk,
                pre_evict,
                &state.pk_str,
            )
            .await
            {
                Self::resync_write_state(container, &state.pk, &state.counter, ws).await;
                for item in batch_items {
                    let _ = item.reply.send(Err(WalError::StorageError(err.clone())));
                }
                return;
            }
        }

        let base_seq = state.counter.load(Ordering::SeqCst);
        let first_seq = base_seq + 1;
        let last_seq = base_seq + batch_len as u64;

        let entries: Vec<WalBatchEntry> = batch_items
            .iter()
            .enumerate()
            .map(|(idx, item)| WalBatchEntry {
                seq: (first_seq + idx as u64).to_string(),
                data: item.data_b64.clone(),
            })
            .collect();

        let new_batch_doc = WalBatchDoc {
            id: batch_doc_id(first_seq),
            pk: state.pk_str.clone(),
            doc_type: DOC_TYPE_WAL_BATCH.to_string(),
            first_seq_key: u64_sort_key(first_seq),
            last_seq_key: u64_sort_key(last_seq),
            version: WAL_FORMAT_VERSION,
            entries,
        };
        let meta_doc = WalMetaDoc {
            id: META_DOC_ID.to_string(),
            pk: state.pk_str.clone(),
            doc_type: DOC_TYPE_WAL_META.to_string(),
            counter: last_seq.to_string(),
            version: WAL_FORMAT_VERSION,
        };

        let mut eviction_ops =
            Vec::with_capacity(delete_batch_ids.len() + usize::from(trimmed_batch.is_some()));
        for id in &delete_batch_ids {
            eviction_ops.push(BatchOp::delete(id.clone()));
        }
        if let Some(ref trimmed) = trimmed_batch {
            match BatchOp::upsert_with_id(trimmed.id.clone(), trimmed) {
                Ok(op) => eviction_ops.push(op),
                Err(err) => {
                    for pending in batch_items {
                        let _ = pending
                            .reply
                            .send(Err(WalError::SerializationError(err.clone())));
                    }
                    return;
                }
            }
        }

        let new_batch_op = match BatchOp::upsert_with_id(new_batch_doc.id.clone(), &new_batch_doc) {
            Ok(op) => op,
            Err(err) => {
                for pending in batch_items {
                    let _ = pending
                        .reply
                        .send(Err(WalError::SerializationError(err.clone())));
                }
                return;
            }
        };
        let meta_op = match BatchOp::upsert_with_id(META_DOC_ID, &meta_doc) {
            Ok(op) => op,
            Err(err) => {
                for pending in batch_items {
                    let _ = pending
                        .reply
                        .send(Err(WalError::SerializationError(err.clone())));
                }
                return;
            }
        };

        // Ensure new_batch + meta ALWAYS fit in a single atomic TransactionalBatch.
        let append_ops = vec![new_batch_op, meta_op];
        if !fits_single_batch(&append_ops) {
            let msg = format!(
                "WAL event payload exceeds Cosmos DB single TransactionalBatch size limit ({MAX_BATCH_BYTES} bytes)"
            );
            for pending in batch_items {
                let _ = pending.reply.send(Err(WalError::InvalidEvent(msg.clone())));
            }
            return;
        }

        let mut combined_ops = Vec::with_capacity(eviction_ops.len() + append_ops.len());
        combined_ops.extend(eviction_ops);
        combined_ops.extend(append_ops);

        if fits_single_batch(&combined_ops) {
            if let Err(err) =
                execute_atomic_batch_ops(container, &state.pk, combined_ops, &state.pk_str).await
            {
                Self::resync_write_state(container, &state.pk, &state.counter, ws).await;
                for pending in batch_items {
                    let _ = pending.reply.send(Err(WalError::StorageError(err.clone())));
                }
                return;
            }
        } else {
            // Rare case: a single oversized (>750 KB) event plus a large trimmed batch exceeds
            // 1.8 MB together. Split cleanly so `new_batch + meta` STILL commits atomically.
            let split_idx = combined_ops.len() - 2;
            let append_pair = combined_ops.split_off(split_idx);
            if !combined_ops.is_empty() {
                if let Err(err) =
                    execute_batch_ops(container, &state.pk, combined_ops, &state.pk_str).await
                {
                    Self::resync_write_state(container, &state.pk, &state.counter, ws).await;
                    for pending in batch_items {
                        let _ = pending.reply.send(Err(WalError::StorageError(err.clone())));
                    }
                    return;
                }
            }
            if let Err(err) =
                execute_atomic_batch_ops(container, &state.pk, append_pair, &state.pk_str).await
            {
                Self::resync_write_state(container, &state.pk, &state.counter, ws).await;
                for pending in batch_items {
                    let _ = pending.reply.send(Err(WalError::StorageError(err.clone())));
                }
                return;
            }
        }

        // Apply exact eviction + append mutations to in-memory state after durable commit.
        let mut remaining_to_drop = evicted_events as usize;
        while remaining_to_drop > 0 {
            if let Some(front) = ws.oldest_batches.front_mut() {
                if front.entries.len() <= remaining_to_drop {
                    remaining_to_drop -= front.entries.len();
                    ws.oldest_batches.pop_front();
                } else {
                    front.entries.drain(..remaining_to_drop);
                    if let Some(first) = front.entries.first() {
                        if let Ok(s) = first.parsed_seq() {
                            front.first_seq_key = u64_sort_key(s);
                        }
                    }
                    remaining_to_drop = 0;
                }
            } else {
                ws.batches_complete = false;
                break;
            }
        }
        ws.event_count = ws.event_count.saturating_sub(evicted_events);
        ws.push_new_batch(new_batch_doc, batch_len as u64);
        state.counter.store(last_seq, Ordering::SeqCst);

        for (idx, pending) in batch_items.into_iter().enumerate() {
            let _ = pending.reply.send(Ok(first_seq + idx as u64));
        }
    }
}

#[async_trait]
impl WalProvider for CosmosDbWalProvider {
    async fn register(&self, source_id: &str, config: WriteAheadLogConfig) -> Result<(), WalError> {
        config.validate()?;
        Self::validate_source_id(source_id)?;

        let mut states = self.states.write().await;

        if let Some(existing) = states.get(source_id) {
            if existing.config.max_events == config.max_events
                && existing.config.capacity_policy == config.capacity_policy
            {
                return Ok(());
            }
            return Err(WalError::SourceAlreadyRegistered(source_id.to_string()));
        }

        let container = self.container_client().await?;
        let pk_str = self.handle.config().format_partition_key(source_id);
        let pk = PartitionKey::from(pk_str.clone());
        let (counter_value, write_state) = Self::recover_state(&container, &pk).await?;
        let event_count = write_state.event_count;

        let state = Arc::new(SourceWalState {
            config,
            pk_str,
            pk,
            counter: AtomicU64::new(counter_value),
            pending_queue: std::sync::Mutex::new(VecDeque::new()),
            write_state: Mutex::new(write_state),
        });
        states.insert(source_id.to_string(), state);

        log::info!(
            "Cosmos WAL registered for source '{source_id}' (counter={counter_value}, events={event_count})"
        );
        Ok(())
    }

    async fn append(&self, source_id: &str, event: &SourceChange) -> Result<u64, WalError> {
        if matches!(event, SourceChange::Future { .. }) {
            return Err(WalError::InvalidEvent(
                "SourceChange::Future events cannot be persisted to WAL".into(),
            ));
        }

        let state = self.get_state(source_id).await?;
        let container = self.container_client().await?;

        let record = WalRecord {
            version: WAL_FORMAT_VERSION,
            change: SourceChangeDto::from(event),
        };
        let bytes = bincode::serialize(&record)
            .map_err(|e| WalError::SerializationError(format!("bincode serialize failed: {e}")))?;
        let data_b64 = encode_b64(&bytes);
        let approx_bytes = data_b64.len().saturating_add(64);

        let (reply_tx, mut reply_rx) = oneshot::channel();
        {
            let mut q = state
                .pending_queue
                .lock()
                .map_err(|e| WalError::StorageError(format!("WAL queue lock poisoned: {e}")))?;
            q.push_back(PendingAppend {
                data_b64,
                approx_bytes,
                reply: reply_tx,
            });
        }

        // Leader-follower group commit: concurrent callers coalesce into ONE packed
        // WalBatchDoc + wal:meta TransactionalBatch while every caller still awaits
        // durable Cosmos DB commit before returning.
        loop {
            tokio::select! {
                biased;
                res = &mut reply_rx => {
                    return res.map_err(|_| {
                        WalError::StorageError("WAL group-commit leader exited unexpectedly".into())
                    })?;
                }
                mut ws = state.write_state.lock() => {
                    if let Ok(res) = reply_rx.try_recv() {
                        return res;
                    }
                    Self::flush_group_commit_batch(source_id, &state, &container, &mut ws).await;
                }
            }
        }
    }

    async fn read_from(
        &self,
        source_id: &str,
        sequence: u64,
    ) -> Result<Vec<(u64, SourceChange)>, WalError> {
        let state = self.get_state(source_id).await?;
        let container = self.container_client().await?;

        if let Some(oldest) = self.oldest_sequence(source_id).await? {
            if sequence < oldest {
                return Err(WalError::PositionUnavailable {
                    source_id: source_id.to_string(),
                    requested: sequence,
                    oldest_available: Some(oldest),
                });
            }
        } else {
            return Ok(Vec::new());
        }

        let from_key = u64_sort_key(sequence);
        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.lastSeqKey >= @from ORDER BY c.lastSeqKey ASC",
        )
        .with_parameter("@dt", DOC_TYPE_WAL_BATCH)
        .map_err(|e| WalError::StorageError(e.to_string()))?
        .with_parameter("@from", &from_key)
        .map_err(|e| WalError::StorageError(e.to_string()))?;

        let batches: Vec<WalBatchDoc> = query_partition(&container, &state.pk, query)
            .await
            .map_err(WalError::StorageError)?;

        let mut results = Vec::new();
        for batch in batches {
            for entry in batch.entries {
                let seq = entry.parsed_seq()?;
                if seq < sequence {
                    continue;
                }
                let raw = decode_b64(&entry.data).map_err(|e| {
                    WalError::SerializationError(format!("base64 decode failed: {e}"))
                })?;
                let record: WalRecord = bincode::deserialize(&raw).map_err(|e| {
                    WalError::SerializationError(format!(
                        "bincode deserialize failed for seq {seq}: {e}"
                    ))
                })?;
                if record.version != WAL_FORMAT_VERSION {
                    return Err(WalError::SerializationError(format!(
                        "WAL format version mismatch for seq {seq}: expected {WAL_FORMAT_VERSION}, got {}",
                        record.version
                    )));
                }
                results.push((seq, record.change.into()));
            }
        }

        results.sort_by_key(|(seq, _)| *seq);
        Ok(results)
    }

    async fn prune_up_to(&self, source_id: &str, sequence: u64) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        let container = self.container_client().await?;
        let mut ws = state.write_state.lock().await;

        if ws.event_count == 0 || ws.oldest_seq().is_some_and(|oldest| sequence < oldest) {
            return Ok(0);
        }

        let seq_key = u64_sort_key(sequence);
        let query = Query::from(
            "SELECT * FROM c WHERE c.docType = @dt AND c.firstSeqKey <= @seq ORDER BY c.lastSeqKey ASC",
        )
        .with_parameter("@dt", DOC_TYPE_WAL_BATCH)
        .map_err(|e| WalError::StorageError(e.to_string()))?
        .with_parameter("@seq", &seq_key)
        .map_err(|e| WalError::StorageError(e.to_string()))?;

        let batches: Vec<WalBatchDoc> = query_partition(&container, &state.pk, query)
            .await
            .map_err(WalError::StorageError)?;
        if batches.is_empty() {
            return Ok(0);
        }

        let (delete_ops, trimmed_doc, pruned_count) = plan_prune_batches(batches, sequence)?;

        if pruned_count == 0 {
            return Ok(0);
        }

        // Prefer a single atomic TransactionalBatch when all deletes + optional trim fit in <= 100 ops.
        let total_ops = delete_ops.len() + usize::from(trimmed_doc.is_some());
        if total_ops <= MAX_BATCH_OPS {
            let mut ops = delete_ops;
            if let Some(ref doc) = trimmed_doc {
                ops.push(
                    BatchOp::upsert_with_id(doc.id.clone(), doc)
                        .map_err(WalError::SerializationError)?,
                );
            }
            if let Err(err) = execute_batch_ops(&container, &state.pk, ops, &state.pk_str).await {
                Self::resync_write_state(&container, &state.pk, &state.counter, &mut ws).await;
                return Err(WalError::StorageError(err));
            }
        } else {
            if let Some(ref doc) = trimmed_doc {
                if let Err(err) = container
                    .upsert_item(state.pk.clone(), &doc.id, doc, None)
                    .await
                {
                    Self::resync_write_state(&container, &state.pk, &state.counter, &mut ws).await;
                    return Err(WalError::StorageError(err.to_string()));
                }
            }
            if !delete_ops.is_empty() {
                if let Err(err) = execute_parallel_batch_ops_lenient_deletes(
                    &container,
                    &state.pk,
                    delete_ops,
                    &state.pk_str,
                )
                .await
                {
                    Self::resync_write_state(&container, &state.pk, &state.counter, &mut ws).await;
                    return Err(WalError::StorageError(err));
                }
            }
        }

        ws.event_count = ws.event_count.saturating_sub(pruned_count);
        while let Some(front) = ws.oldest_batches.front_mut() {
            let last_seq = front.last_seq().unwrap_or(0);
            let first_seq = front.first_seq().unwrap_or(u64::MAX);
            if last_seq <= sequence {
                ws.oldest_batches.pop_front();
            } else if first_seq <= sequence {
                front
                    .entries
                    .retain(|e| e.parsed_seq().map_or(true, |s| s > sequence));
                if let Some(first) = front.entries.first() {
                    if let Ok(s) = first.parsed_seq() {
                        front.first_seq_key = u64_sort_key(s);
                    }
                } else {
                    ws.oldest_batches.pop_front();
                }
                break;
            } else {
                break;
            }
        }
        if ws.event_count == 0 {
            ws.oldest_batches.clear();
            ws.batches_complete = true;
        } else if ws.oldest_batches.is_empty() {
            ws.batches_complete = false;
        }

        Ok(pruned_count)
    }

    async fn head_sequence(&self, source_id: &str) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        Ok(state.counter.load(Ordering::SeqCst))
    }

    async fn oldest_sequence(&self, source_id: &str) -> Result<Option<u64>, WalError> {
        let state = self.get_state(source_id).await?;
        let mut ws = state.write_state.lock().await;
        if ws.event_count == 0 {
            return Ok(None);
        }
        if let Some(seq) = ws.oldest_seq() {
            return Ok(Some(seq));
        }
        let container = self.container_client().await?;
        let fetched =
            Self::query_oldest_batches(&container, &state.pk, OLDEST_BATCH_CACHE_LIMIT).await?;
        ws.batches_complete = fetched.len() < OLDEST_BATCH_CACHE_LIMIT;
        ws.oldest_batches = fetched.into_iter().collect();
        Ok(ws.oldest_seq())
    }

    async fn event_count(&self, source_id: &str) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        let ws = state.write_state.lock().await;
        Ok(ws.event_count)
    }

    async fn delete_wal(&self, source_id: &str) -> Result<(), WalError> {
        Self::validate_source_id(source_id)?;

        // Unregister first so concurrent calls fail with SourceNotRegistered.
        let removed = {
            let mut states = self.states.write().await;
            states.remove(source_id)
        };

        let (pk_str, pk, _write_guard) = match &removed {
            Some(state) => {
                // Hold the write lock across the entire Cosmos DB deletion and mark the
                // state deleted so in-flight `append()` callers cannot commit after delete_wal.
                let mut guard = state.write_state.lock().await;
                guard.deleted = true;
                let mut q = state
                    .pending_queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while let Some(item) = q.pop_front() {
                    let _ = item
                        .reply
                        .send(Err(WalError::SourceNotRegistered(source_id.to_string())));
                }
                drop(q);
                (state.pk_str.clone(), state.pk.clone(), Some(guard))
            }
            None => {
                let pk_str = self.handle.config().format_partition_key(source_id);
                let pk = PartitionKey::from(pk_str.clone());
                (pk_str, pk, None)
            }
        };

        let container = self.container_client().await?;
        let query = Query::from("SELECT c.id FROM c WHERE c.docType IN (@wb, @meta)")
            .with_parameter("@wb", DOC_TYPE_WAL_BATCH)
            .map_err(|e| WalError::StorageError(e.to_string()))?
            .with_parameter("@meta", DOC_TYPE_WAL_META)
            .map_err(|e| WalError::StorageError(e.to_string()))?;

        let ids: Vec<IdOnly> = query_partition(&container, &pk, query)
            .await
            .map_err(WalError::StorageError)?;
        if !ids.is_empty() {
            let ops: Vec<BatchOp> = ids.into_iter().map(|r| BatchOp::delete(r.id)).collect();
            execute_parallel_batch_ops_lenient_deletes(&container, &pk, ops, &pk_str)
                .await
                .map_err(WalError::StorageError)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_builders_and_indexing_policy() {
        let p = CosmosDbWalProvider::with_account_key(
            "https://acct.documents.azure.com:443/",
            "key==",
            "drasi",
            "wal",
        )
        .with_partition_key_prefix("wal:")
        .with_auto_create_resources(true)
        .with_region("East US");

        assert_eq!(p.database(), "drasi");
        assert_eq!(p.container(), "wal");
        assert_eq!(p.partition_key_prefix(), Some("wal:"));

        let policy = default_indexing_policy();
        assert!(policy.automatic);
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/entries/?"));
        assert_eq!(policy.composite_indexes.len(), 2);
    }

    #[test]
    fn validate_source_id_rejects_unsafe_names() {
        assert!(CosmosDbWalProvider::validate_source_id("valid_src-1").is_ok());
        assert!(CosmosDbWalProvider::validate_source_id("").is_err());
        assert!(CosmosDbWalProvider::validate_source_id(".hidden").is_err());
        assert!(CosmosDbWalProvider::validate_source_id("..").is_err());
        assert!(CosmosDbWalProvider::validate_source_id("a/b").is_err());
    }

    #[test]
    fn wal_write_state_tracks_batches_and_oldest_seq() {
        let mut ws = WalWriteState::new(0, vec![], true);
        assert!(ws.batches_complete);
        assert_eq!(ws.oldest_seq(), None);

        let b1 = WalBatchDoc {
            id: batch_doc_id(1),
            pk: "s".into(),
            doc_type: DOC_TYPE_WAL_BATCH.into(),
            first_seq_key: u64_sort_key(1),
            last_seq_key: u64_sort_key(3),
            version: WAL_FORMAT_VERSION,
            entries: vec![
                WalBatchEntry {
                    seq: "1".into(),
                    data: String::new(),
                },
                WalBatchEntry {
                    seq: "2".into(),
                    data: String::new(),
                },
                WalBatchEntry {
                    seq: "3".into(),
                    data: String::new(),
                },
            ],
        };
        ws.push_new_batch(b1, 3);
        assert_eq!(ws.event_count, 3);
        assert_eq!(ws.oldest_seq(), Some(1));
    }

    fn sample_batch(first: u64, last: u64) -> WalBatchDoc {
        WalBatchDoc {
            id: batch_doc_id(first),
            pk: "s".into(),
            doc_type: DOC_TYPE_WAL_BATCH.into(),
            first_seq_key: u64_sort_key(first),
            last_seq_key: u64_sort_key(last),
            version: WAL_FORMAT_VERSION,
            entries: (first..=last)
                .map(|seq| WalBatchEntry {
                    seq: seq.to_string(),
                    data: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn plan_overwrite_evictions_handles_exact_boundary_and_mid_batch_trim() {
        let batches: VecDeque<WalBatchDoc> =
            vec![sample_batch(1, 3), sample_batch(4, 6), sample_batch(7, 9)]
                .into_iter()
                .collect();

        // Evict exact first batch boundary (3 events).
        let (dels, trimmed, count) = plan_overwrite_evictions(&batches, 3).unwrap();
        assert_eq!(dels, vec![batch_doc_id(1)]);
        assert!(trimmed.is_none());
        assert_eq!(count, 3);

        // Evict across first batch + mid-second batch (5 events -> delete 1..=3, trim 4..=6 to 6..=6).
        let (dels, trimmed, count) = plan_overwrite_evictions(&batches, 5).unwrap();
        assert_eq!(dels, vec![batch_doc_id(1)]);
        let trimmed = trimmed.expect("mid-batch trim");
        assert_eq!(trimmed.id, batch_doc_id(4));
        assert_eq!(trimmed.first_seq().unwrap(), 6);
        assert_eq!(trimmed.last_seq().unwrap(), 6);
        assert_eq!(trimmed.entries.len(), 1);
        assert_eq!(count, 5);
    }

    #[test]
    fn plan_prune_batches_handles_zero_boundary_mid_batch_and_beyond_head() {
        let mk = || vec![sample_batch(1, 3), sample_batch(4, 6)];

        // Prune 0 -> nothing pruned.
        let (dels, trimmed, pruned) = plan_prune_batches(mk(), 0).unwrap();
        assert!(dels.is_empty());
        assert!(trimmed.is_none());
        assert_eq!(pruned, 0);

        // Prune exact boundary <= 3.
        let (dels, trimmed, pruned) = plan_prune_batches(mk(), 3).unwrap();
        assert_eq!(dels.len(), 1);
        assert!(trimmed.is_none());
        assert_eq!(pruned, 3);

        // Prune mid-batch <= 4 -> delete 1..=3, trim 4..=6 to 5..=6.
        let (dels, trimmed, pruned) = plan_prune_batches(mk(), 4).unwrap();
        assert_eq!(dels.len(), 1);
        let trimmed = trimmed.expect("mid-batch trim");
        assert_eq!(trimmed.first_seq().unwrap(), 5);
        assert_eq!(trimmed.entries.len(), 2);
        assert_eq!(pruned, 4);

        // Prune beyond head <= 100 -> delete both batches.
        let (dels, trimmed, pruned) = plan_prune_batches(mk(), 100).unwrap();
        assert_eq!(dels.len(), 2);
        assert!(trimmed.is_none());
        assert_eq!(pruned, 6);
    }
}
