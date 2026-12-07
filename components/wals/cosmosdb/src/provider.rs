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
//! - `ev:{seq:020}` (`docType = "wal_event"`) — versioned serialized `SourceChange`
//!
//! A per-source async `Mutex` serializes appends/evictions/prunes so capacity
//! enforcement, oldest-entry eviction, event insertion, and counter update commit
//! atomically in a single `TransactionalBatch`.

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
    decode_b64, encode_b64, execute_batch_ops, execute_batch_ops_lenient_deletes, query_partition,
    read_item_opt, u64_sort_key, BatchOp, CosmosConnectionConfig, CosmosContainerHandle, IdOnly,
    MAX_BATCH_OPS,
};
use drasi_lib::{CapacityPolicy, WalError, WalProvider, WriteAheadLogConfig};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use crate::dto::{SourceChangeDto, WalRecord, WAL_FORMAT_VERSION};

const DOC_TYPE_WAL_EVENT: &str = "wal_event";
const DOC_TYPE_WAL_META: &str = "wal_meta";
const META_DOC_ID: &str = "wal:meta";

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
struct WalEventDoc {
    id: String,
    pk: String,
    #[serde(rename = "docType")]
    doc_type: String,
    sequence: String,
    #[serde(rename = "seqKey")]
    seq_key: String,
    version: u32,
    data: String,
}

#[derive(Debug, Deserialize)]
struct SeqOnly {
    sequence: String,
}

fn event_doc_id(sequence: u64) -> String {
    format!("ev:{}", u64_sort_key(sequence))
}

/// Recommended Cosmos DB indexing policy for WAL containers:
/// excludes `/data/?` and indexes `(docType, seqKey ASC/DESC)` for ordered scans.
pub fn default_indexing_policy() -> IndexingPolicy {
    let mut policy = IndexingPolicy::default()
        .with_indexing_mode(IndexingMode::Consistent)
        .with_included_path("/*")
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
                "/seqKey",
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
                "/seqKey",
                CompositeIndexOrder::Descending,
            )),
    );

    policy
}

const OLDEST_WINDOW_CAPACITY: usize = 64;

/// In-memory per-source write state guarded by `SourceWalState::write_state`.
///
/// Tracks `event_count` and a small ascending prefix of the oldest retained
/// sequence numbers (`oldest_window`) so steady-state `append()` and
/// `OverwriteOldest` rollover avoid per-event `COUNT(1)` and `TOP 1` round-trips.
struct WalWriteState {
    event_count: u64,
    oldest_window: VecDeque<u64>,
    /// True when `oldest_window` holds all retained sequences in the WAL.
    window_complete: bool,
}

impl WalWriteState {
    fn new(event_count: u64) -> Self {
        Self {
            event_count,
            oldest_window: VecDeque::new(),
            window_complete: event_count == 0,
        }
    }

    fn record_append(&mut self, evicted: usize, next_seq: u64) {
        let actual_pop = evicted.min(self.oldest_window.len());
        for _ in 0..actual_pop {
            self.oldest_window.pop_front();
        }
        self.event_count = self.event_count.saturating_sub(evicted as u64) + 1;
        if self.window_complete && self.oldest_window.len() < OLDEST_WINDOW_CAPACITY {
            self.oldest_window.push_back(next_seq);
        } else {
            self.window_complete = false;
        }
    }

    fn record_prune(&mut self, up_to_seq: u64, pruned: u64) {
        self.event_count = self.event_count.saturating_sub(pruned);
        while self
            .oldest_window
            .front()
            .is_some_and(|&seq| seq <= up_to_seq)
        {
            self.oldest_window.pop_front();
        }
        if self.event_count == 0 {
            self.oldest_window.clear();
            self.window_complete = true;
        } else if self.oldest_window.is_empty() {
            self.window_complete = false;
        }
    }

    fn set_refilled_window(&mut self, seqs: Vec<u64>) {
        self.oldest_window = seqs.into_iter().collect();
        self.window_complete = (self.oldest_window.len() as u64) >= self.event_count;
    }
}

struct SourceWalState {
    config: WriteAheadLogConfig,
    pk_str: String,
    pk: PartitionKey,
    counter: AtomicU64,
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

    async fn count_events(container: &ContainerClient, pk: &PartitionKey) -> Result<u64, WalError> {
        let query = Query::from("SELECT VALUE COUNT(1) FROM c WHERE c.docType = @dt")
            .with_parameter("@dt", DOC_TYPE_WAL_EVENT)
            .map_err(|e| WalError::StorageError(e.to_string()))?;
        let counts: Vec<u64> = query_partition(container, pk, query)
            .await
            .map_err(WalError::StorageError)?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    async fn query_oldest_sequences(
        container: &ContainerClient,
        pk: &PartitionKey,
        limit: usize,
    ) -> Result<Vec<u64>, WalError> {
        let query = Query::from(format!(
            "SELECT TOP {limit} c.sequence FROM c WHERE c.docType = @dt ORDER BY c.seqKey ASC"
        ))
        .with_parameter("@dt", DOC_TYPE_WAL_EVENT)
        .map_err(|e| WalError::StorageError(e.to_string()))?;
        let rows: Vec<SeqOnly> = query_partition(container, pk, query)
            .await
            .map_err(WalError::StorageError)?;
        let mut seqs = Vec::with_capacity(rows.len());
        for row in rows {
            let seq = row
                .sequence
                .parse::<u64>()
                .map_err(|e| WalError::SerializationError(format!("invalid WAL sequence: {e}")))?;
            seqs.push(seq);
        }
        Ok(seqs)
    }

    /// Re-synchronize in-memory WAL tracking from Cosmos DB after a write error
    /// so `event_count` and `oldest_window` never drift from persisted state.
    async fn resync_write_state(
        container: &ContainerClient,
        pk: &PartitionKey,
        ws: &mut WalWriteState,
    ) {
        if let Ok(count) = Self::count_events(container, pk).await {
            ws.event_count = count;
        }
        ws.oldest_window.clear();
        ws.window_complete = ws.event_count == 0;
    }

    async fn recover_counter(
        container: &ContainerClient,
        pk: &PartitionKey,
    ) -> Result<u64, WalError> {
        if let Some(meta) = read_item_opt::<WalMetaDoc>(container, pk, META_DOC_ID)
            .await
            .map_err(WalError::StorageError)?
        {
            return meta
                .counter
                .parse::<u64>()
                .map_err(|e| WalError::SerializationError(format!("invalid WAL counter: {e}")));
        }

        // Fall back to highest stored event sequence if metadata doc was absent.
        let query = Query::from(
            "SELECT TOP 1 c.sequence FROM c WHERE c.docType = @dt ORDER BY c.seqKey DESC",
        )
        .with_parameter("@dt", DOC_TYPE_WAL_EVENT)
        .map_err(|e| WalError::StorageError(e.to_string()))?;
        let rows: Vec<SeqOnly> = query_partition(container, pk, query)
            .await
            .map_err(WalError::StorageError)?;
        match rows.into_iter().next() {
            Some(row) => row
                .sequence
                .parse::<u64>()
                .map_err(|e| WalError::SerializationError(format!("invalid WAL sequence: {e}"))),
            None => Ok(0),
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
        let counter_value = Self::recover_counter(&container, &pk).await?;
        let event_count = Self::count_events(&container, &pk).await?;

        let state = Arc::new(SourceWalState {
            config,
            pk_str,
            pk,
            counter: AtomicU64::new(counter_value),
            write_state: Mutex::new(WalWriteState::new(event_count)),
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

        let mut ws = state.write_state.lock().await;

        let current_count = ws.event_count;
        let mut eviction_ids: Vec<String> = Vec::new();

        if current_count >= state.config.max_events {
            match state.config.capacity_policy {
                CapacityPolicy::RejectIncoming => {
                    return Err(WalError::CapacityExhausted(source_id.to_string()));
                }
                CapacityPolicy::OverwriteOldest => {
                    let to_evict = ((current_count - state.config.max_events) + 1) as usize;
                    if ws.oldest_window.len() < to_evict && !ws.window_complete {
                        let fetch = to_evict.max(OLDEST_WINDOW_CAPACITY);
                        let seqs =
                            Self::query_oldest_sequences(&container, &state.pk, fetch).await?;
                        ws.set_refilled_window(seqs);
                    }
                    let evict_count = to_evict.min(ws.oldest_window.len());
                    eviction_ids = ws
                        .oldest_window
                        .iter()
                        .take(evict_count)
                        .map(|&s| event_doc_id(s))
                        .collect();
                }
            }
        }

        let total_evicted = eviction_ids.len();

        // If max_events shrank dramatically across restarts, pre-evict excess beyond
        // what fits alongside the new event + counter inside a single 100-op TransactionalBatch.
        let max_inline_evictions = MAX_BATCH_OPS.saturating_sub(2);
        if eviction_ids.len() > max_inline_evictions {
            let overflow = eviction_ids.len() - max_inline_evictions;
            let pre_evict: Vec<BatchOp> = eviction_ids
                .drain(..overflow)
                .map(BatchOp::delete)
                .collect();
            if let Err(err) =
                execute_batch_ops_lenient_deletes(&container, &state.pk, pre_evict, &state.pk_str)
                    .await
            {
                Self::resync_write_state(&container, &state.pk, &mut ws).await;
                return Err(WalError::StorageError(err));
            }
        }

        let next_seq = state.counter.load(Ordering::SeqCst) + 1;
        let event_doc = WalEventDoc {
            id: event_doc_id(next_seq),
            pk: state.pk_str.clone(),
            doc_type: DOC_TYPE_WAL_EVENT.to_string(),
            sequence: next_seq.to_string(),
            seq_key: u64_sort_key(next_seq),
            version: WAL_FORMAT_VERSION,
            data: data_b64,
        };
        let meta_doc = WalMetaDoc {
            id: META_DOC_ID.to_string(),
            pk: state.pk_str.clone(),
            doc_type: DOC_TYPE_WAL_META.to_string(),
            counter: next_seq.to_string(),
            version: WAL_FORMAT_VERSION,
        };

        let mut ops = Vec::with_capacity(eviction_ids.len() + 2);
        for id in eviction_ids {
            ops.push(BatchOp::delete(id));
        }
        ops.push(BatchOp::upsert(&event_doc).map_err(WalError::SerializationError)?);
        ops.push(BatchOp::upsert(&meta_doc).map_err(WalError::SerializationError)?);

        if let Err(err) = execute_batch_ops(&container, &state.pk, ops, &state.pk_str).await {
            Self::resync_write_state(&container, &state.pk, &mut ws).await;
            return Err(WalError::StorageError(err));
        }

        ws.record_append(total_evicted, next_seq);
        state.counter.store(next_seq, Ordering::SeqCst);
        Ok(next_seq)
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
            "SELECT * FROM c WHERE c.docType = @dt AND c.seqKey >= @from ORDER BY c.seqKey ASC",
        )
        .with_parameter("@dt", DOC_TYPE_WAL_EVENT)
        .map_err(|e| WalError::StorageError(e.to_string()))?
        .with_parameter("@from", &from_key)
        .map_err(|e| WalError::StorageError(e.to_string()))?;

        let docs: Vec<WalEventDoc> = query_partition(&container, &state.pk, query)
            .await
            .map_err(WalError::StorageError)?;

        let mut results = Vec::with_capacity(docs.len());
        for doc in docs {
            let seq = doc
                .sequence
                .parse::<u64>()
                .map_err(|e| WalError::SerializationError(format!("invalid WAL sequence: {e}")))?;
            let raw = decode_b64(&doc.data)
                .map_err(|e| WalError::SerializationError(format!("base64 decode failed: {e}")))?;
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

        results.sort_by_key(|(seq, _)| *seq);
        Ok(results)
    }

    async fn prune_up_to(&self, source_id: &str, sequence: u64) -> Result<u64, WalError> {
        let state = self.get_state(source_id).await?;
        let container = self.container_client().await?;
        let mut ws = state.write_state.lock().await;

        if ws.event_count == 0
            || ws
                .oldest_window
                .front()
                .is_some_and(|&oldest| sequence < oldest)
        {
            return Ok(0);
        }

        let seq_key = u64_sort_key(sequence);
        let query = Query::from("SELECT c.id FROM c WHERE c.docType = @dt AND c.seqKey <= @seq")
            .with_parameter("@dt", DOC_TYPE_WAL_EVENT)
            .map_err(|e| WalError::StorageError(e.to_string()))?
            .with_parameter("@seq", &seq_key)
            .map_err(|e| WalError::StorageError(e.to_string()))?;

        let ids: Vec<IdOnly> = query_partition(&container, &state.pk, query)
            .await
            .map_err(WalError::StorageError)?;
        if ids.is_empty() {
            return Ok(0);
        }

        let ops: Vec<BatchOp> = ids.into_iter().map(|r| BatchOp::delete(r.id)).collect();
        let pruned = match execute_batch_ops_lenient_deletes(
            &container,
            &state.pk,
            ops,
            &state.pk_str,
        )
        .await
        {
            Ok(n) => n as u64,
            Err(err) => {
                Self::resync_write_state(&container, &state.pk, &mut ws).await;
                return Err(WalError::StorageError(err));
            }
        };

        ws.record_prune(sequence, pruned);
        Ok(pruned)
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
        if let Some(&seq) = ws.oldest_window.front() {
            return Ok(Some(seq));
        }
        let container = self.container_client().await?;
        let seqs =
            Self::query_oldest_sequences(&container, &state.pk, OLDEST_WINDOW_CAPACITY).await?;
        ws.set_refilled_window(seqs);
        Ok(ws.oldest_window.front().copied())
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

        let (pk_str, pk) = match &removed {
            Some(state) => {
                // Wait for any in-flight write to finish before wiping the partition.
                let _guard = state.write_state.lock().await;
                (state.pk_str.clone(), state.pk.clone())
            }
            None => {
                let pk_str = self.handle.config().format_partition_key(source_id);
                let pk = PartitionKey::from(pk_str.clone());
                (pk_str, pk)
            }
        };

        let container = self.container_client().await?;
        let query = Query::from("SELECT c.id FROM c WHERE c.docType IN (@ev, @meta)")
            .with_parameter("@ev", DOC_TYPE_WAL_EVENT)
            .map_err(|e| WalError::StorageError(e.to_string()))?
            .with_parameter("@meta", DOC_TYPE_WAL_META)
            .map_err(|e| WalError::StorageError(e.to_string()))?;

        let ids: Vec<IdOnly> = query_partition(&container, &pk, query)
            .await
            .map_err(WalError::StorageError)?;
        if !ids.is_empty() {
            let ops: Vec<BatchOp> = ids.into_iter().map(|r| BatchOp::delete(r.id)).collect();
            execute_batch_ops_lenient_deletes(&container, &pk, ops, &pk_str)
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
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/data/?"));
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
    fn wal_write_state_tracks_count_and_oldest_window() {
        let mut ws = WalWriteState::new(0);
        assert!(ws.window_complete);

        // Append 1..=5
        for seq in 1..=5 {
            ws.record_append(0, seq);
        }
        assert_eq!(ws.event_count, 5);
        assert_eq!(ws.oldest_window.front(), Some(&1));

        // Evict 1 and append 6
        ws.record_append(1, 6);
        assert_eq!(ws.event_count, 5);
        assert_eq!(ws.oldest_window.front(), Some(&2));

        // Prune <= 4
        ws.record_prune(4, 3);
        assert_eq!(ws.event_count, 2);
        assert_eq!(ws.oldest_window.front(), Some(&5));

        // Prune remaining
        ws.record_prune(6, 2);
        assert_eq!(ws.event_count, 0);
        assert!(ws.oldest_window.is_empty());
        assert!(ws.window_complete);
    }
}
