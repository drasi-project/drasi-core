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

//! TLA+ trace-validation integration tests for drasi-core's durability protocol.
//!
//! These tests execute the REAL storage stack:
//!   `ApplicationSource` + `RedbWalProvider`
//!   -> `DrasiQuery` + `RocksDbIndexProvider` (`SessionGuard` + `CheckpointStore` + `OutboxWriter` + `LiveResultsWriter`)
//!   -> Durable `Reaction` + `RedbStateStoreProvider`
//! across genuine multi-process crashes (`std::process::exit(0)`), and emit
//! newline-delimited JSON (NDJSON) traces at the exact storage/protocol
//! boundaries using non-invasive trait decorator wrappers.
//!
//! The emitted NDJSON traces are validated against `specs/tla/DurabilityTrace.tla`
//! (which extends `specs/tla/DurabilityProtocol.tla`) via TLC, proving that the
//! actual Rust runtime executions conform to the formal TLA+ specification.
//!
//! Set `DRASI_TLA_TRACE_DIR=<dir>` to retain emitted trace files for TLC validation
//! (used by `specs/tla/run-tlc.ps1 -ValidateRustTraces` and `.github/workflows/tla-check.yml`).

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_core::interface::{
    CheckpointStore, CreatedIndexes, ElementIndex, IndexBackendPlugin, IndexError,
    LiveResultsWriter, OutboxWriter, SessionControl, SourceCheckpoint,
};
use drasi_core::models::{ElementReference, SourceChange};
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::channels::{ComponentStatus, QueryResult};
use drasi_lib::reactions::BootstrapContext;
use drasi_lib::wal::{CapacityPolicy, WalError, WalProvider, WriteAheadLogConfig};
use drasi_lib::{
    DrasiLib, DurabilityConfig, Query, Reaction, ReactionBase, ReactionBaseParams,
    ReactionCheckpoint, ReactionRecoveryPolicy, ReactionRuntimeContext, RecoveryPolicy,
    StateStoreProvider, StateStoreResult, StorageBackendRef,
};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_state_store_redb::RedbStateStoreProvider;
use drasi_wal_redb::RedbWalProvider;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PHASE_ENV: &str = "DRASI_TLA_PHASE";
const SCENARIO_ENV: &str = "DRASI_TLA_SCENARIO";
const ROOT_ENV: &str = "DRASI_TLA_ROOT";
const TRACE_PATH_ENV: &str = "DRASI_TLA_TRACE_PATH";
const TRACE_DIR_ENV: &str = "DRASI_TLA_TRACE_DIR";

const SOURCE_ID: &str = "tla-source";
const QUERY_ID: &str = "tla-query";
const REACTION_ID: &str = "tla-reaction";
const QUERY_TEXT: &str = "MATCH (p:Person) RETURN p.personId AS id, p.name AS name";

const WAL_CAPACITY: u64 = 16;
const OUTBOX_CAPACITY: usize = 16;

// ============================================================================
// Append-only, fsync'd NDJSON trace writer (safe across child process restarts)
// ============================================================================

#[derive(Clone)]
struct TraceWriter {
    path: Arc<PathBuf>,
    write_lock: Arc<Mutex<()>>,
}

impl TraceWriter {
    fn new(path: PathBuf) -> Self {
        Self {
            path: Arc::new(path),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    fn emit<T: Serialize>(&self, event: &T) {
        let _guard = self.write_lock.lock().expect("trace writer lock poisoned");
        let mut line = serde_json::to_vec(event).expect("serialize TLA+ trace event");
        line.push(b'\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path.as_ref())
            .expect("open TLA+ trace file");
        file.write_all(&line).expect("write TLA+ trace line");
        file.sync_all().expect("sync TLA+ trace file");
    }
}

#[derive(Serialize)]
#[serde(tag = "action")]
enum TraceEvent {
    WalStartAppend {
        seq: u64,
    },
    WalCommitAppend {
        seq: u64,
        #[serde(rename = "walPersisted")]
        wal_persisted: Vec<u64>,
        #[serde(rename = "walCommittedMax")]
        wal_committed_max: u64,
        #[serde(rename = "walPrunedUpTo")]
        wal_pruned_up_to: u64,
    },
    WalPrune {
        #[serde(rename = "pruneSeq")]
        prune_seq: u64,
        #[serde(rename = "walPersisted")]
        wal_persisted: Vec<u64>,
    },
    QueryBeginAndStage {
        seq: u64,
    },
    QueryCommit {
        #[serde(rename = "sourceSeq")]
        source_seq: u64,
        #[serde(rename = "resultSeq")]
        result_seq: u64,
        outbox: Vec<u64>,
        #[serde(rename = "appliedSeqs")]
        applied_seqs: Vec<u64>,
        #[serde(rename = "liveCount")]
        live_count: usize,
    },
    QueryRollback {
        #[serde(rename = "sourceCp")]
        source_cp: u64,
        #[serde(rename = "resultSeq")]
        result_seq: u64,
        outbox: Vec<u64>,
        #[serde(rename = "appliedSeqs")]
        applied_seqs: Vec<u64>,
        #[serde(rename = "liveCount")]
        live_count: usize,
    },
    QueryRestart {
        #[serde(rename = "sourceCp")]
        source_cp: u64,
        #[serde(rename = "resultSeq")]
        result_seq: u64,
        outbox: Vec<u64>,
        #[serde(rename = "appliedSeqs")]
        applied_seqs: Vec<u64>,
        #[serde(rename = "liveCount")]
        live_count: usize,
        status: &'static str,
    },
    ReactionDeliverSideEffect {
        seq: u64,
        gen: u64,
    },
    ReactionAnchorBaseline {
        gen: u64,
    },
    ReactionCommitCheckpoint {
        seq: u64,
        gen: u64,
    },
    ReactionRestartOrReconcile {
        #[serde(rename = "cpSeq")]
        cp_seq: u64,
        #[serde(rename = "cpGen")]
        cp_gen: u64,
        status: &'static str,
    },
    ProcessCrash,
}

// ============================================================================
// 1. TracingWalProvider wrapping real RedbWalProvider
// ============================================================================

struct TracingWalProvider {
    inner: RedbWalProvider,
    trace: TraceWriter,
    op_lock: tokio::sync::Mutex<()>,
    pruned_up_to: AtomicU64,
}

impl TracingWalProvider {
    fn new(inner: RedbWalProvider, trace: TraceWriter) -> Self {
        Self {
            inner,
            trace,
            op_lock: tokio::sync::Mutex::new(()),
            pruned_up_to: AtomicU64::new(0),
        }
    }

    async fn snapshot_persisted(&self, source_id: &str) -> Result<Vec<u64>, WalError> {
        let Some(oldest) = self.inner.oldest_sequence(source_id).await? else {
            return Ok(Vec::new());
        };
        let entries = self.inner.read_from(source_id, oldest).await?;
        Ok(entries.into_iter().map(|(s, _)| s).collect())
    }
}

#[async_trait]
impl WalProvider for TracingWalProvider {
    async fn register(&self, source_id: &str, config: WriteAheadLogConfig) -> Result<(), WalError> {
        self.inner.register(source_id, config).await?;
        // Reconstruct pruned floor when reopening an existing WAL after crash.
        let head = self.inner.head_sequence(source_id).await?;
        let pruned = match self.inner.oldest_sequence(source_id).await? {
            Some(oldest) => oldest.saturating_sub(1),
            None => head,
        };
        self.pruned_up_to.store(pruned, Ordering::SeqCst);
        Ok(())
    }

    async fn append(&self, source_id: &str, event: &SourceChange) -> Result<u64, WalError> {
        let _guard = self.op_lock.lock().await;
        let expected_seq = self.inner.head_sequence(source_id).await? + 1;
        self.trace
            .emit(&TraceEvent::WalStartAppend { seq: expected_seq });
        let seq = self.inner.append(source_id, event).await?;
        let wal_persisted = self.snapshot_persisted(source_id).await?;
        let wal_pruned_up_to = self.pruned_up_to.load(Ordering::SeqCst);
        self.trace.emit(&TraceEvent::WalCommitAppend {
            seq,
            wal_persisted,
            wal_committed_max: seq,
            wal_pruned_up_to,
        });
        Ok(seq)
    }

    async fn read_from(
        &self,
        source_id: &str,
        sequence: u64,
    ) -> Result<Vec<(u64, SourceChange)>, WalError> {
        self.inner.read_from(source_id, sequence).await
    }

    async fn prune_up_to(&self, source_id: &str, sequence: u64) -> Result<u64, WalError> {
        let _guard = self.op_lock.lock().await;
        let prev = self.pruned_up_to.load(Ordering::SeqCst);
        let pruned = self.inner.prune_up_to(source_id, sequence).await?;
        if sequence > prev {
            self.pruned_up_to.store(sequence, Ordering::SeqCst);
            let wal_persisted = self.snapshot_persisted(source_id).await?;
            self.trace.emit(&TraceEvent::WalPrune {
                prune_seq: sequence,
                wal_persisted,
            });
        }
        Ok(pruned)
    }

    async fn head_sequence(&self, source_id: &str) -> Result<u64, WalError> {
        self.inner.head_sequence(source_id).await
    }

    async fn oldest_sequence(&self, source_id: &str) -> Result<Option<u64>, WalError> {
        self.inner.oldest_sequence(source_id).await
    }

    async fn event_count(&self, source_id: &str) -> Result<u64, WalError> {
        self.inner.event_count(source_id).await
    }

    async fn delete_wal(&self, source_id: &str) -> Result<(), WalError> {
        self.inner.delete_wal(source_id).await
    }
}

// ============================================================================
// 2. TracingIndexProvider wrapping real RocksDbIndexProvider
// ============================================================================

#[derive(Default)]
struct SharedIndexTraceState {
    depth: AtomicU32,
    staged_source_seq: AtomicU64,
    emit_restart_pending: AtomicBool,
    fail_on_result_seq: AtomicU64,
    crash_after_rollback: AtomicBool,
    rollback_triggered: AtomicBool,
}

/// Persisted query storage snapshot read directly from committed RocksDB stores
/// (never from cached staging values) so TLA+ trace validation catches partial
/// persistence across checkpoints, outbox, element index, and live results.
struct CommittedQuerySnapshot {
    source_cp: u64,
    result_seq: u64,
    outbox: Vec<u64>,
    applied_seqs: Vec<u64>,
    live_count: usize,
}

async fn read_committed_query_snapshot(
    session_control: &dyn SessionControl,
    checkpoint_store: &dyn CheckpointStore,
    outbox: &dyn OutboxWriter,
    live_results: &dyn LiveResultsWriter,
    element_index: &dyn ElementIndex,
) -> Result<CommittedQuerySnapshot, IndexError> {
    let source_cp = checkpoint_store
        .read_checkpoint(SOURCE_ID)
        .await?
        .map(|cp| cp.sequence)
        .unwrap_or(0);
    let result_seq = checkpoint_store
        .read_result_sequence(QUERY_ID)
        .await?
        .unwrap_or(0);
    let outbox_seqs = outbox
        .read_from(QUERY_ID, 0)
        .await?
        .into_iter()
        .map(|(s, _)| s)
        .collect();
    let live_count = live_results.read_snapshot(QUERY_ID).await?.len();

    let mut applied_seqs = Vec::new();
    session_control.begin().await?;
    let elem_res: Result<(), IndexError> = async {
        for seq in 1..=WAL_CAPACITY {
            let elem_ref = ElementReference::new(SOURCE_ID, &format!("p{seq}"));
            if element_index.get_element(&elem_ref).await?.is_some() {
                applied_seqs.push(seq);
            }
        }
        Ok(())
    }
    .await;
    if let Err(e) = elem_res {
        let _ = session_control.rollback();
        return Err(e);
    }
    session_control.commit().await?;

    Ok(CommittedQuerySnapshot {
        source_cp,
        result_seq,
        outbox: outbox_seqs,
        applied_seqs,
        live_count,
    })
}

struct TracingSessionControl {
    inner: Arc<dyn SessionControl>,
    checkpoint_store: Arc<dyn CheckpointStore>,
    outbox: Arc<dyn OutboxWriter>,
    live_results: Arc<dyn LiveResultsWriter>,
    element_index: Arc<dyn ElementIndex>,
    state: Arc<SharedIndexTraceState>,
    trace: TraceWriter,
}

#[async_trait]
impl SessionControl for TracingSessionControl {
    async fn begin(&self) -> Result<(), IndexError> {
        self.inner.begin().await?;
        self.state.depth.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.inner.commit().await?;
        let prev = self.state.depth.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            let had_staged = self.state.staged_source_seq.swap(0, Ordering::SeqCst) > 0;
            if had_staged {
                let snap = read_committed_query_snapshot(
                    self.inner.as_ref(),
                    self.checkpoint_store.as_ref(),
                    self.outbox.as_ref(),
                    self.live_results.as_ref(),
                    self.element_index.as_ref(),
                )
                .await?;
                self.trace.emit(&TraceEvent::QueryCommit {
                    source_seq: snap.source_cp,
                    result_seq: snap.result_seq,
                    outbox: snap.outbox,
                    applied_seqs: snap.applied_seqs,
                    live_count: snap.live_count,
                });
            }
        }
        Ok(())
    }

    fn rollback(&self) -> Result<(), IndexError> {
        let res = self.inner.rollback();
        self.state.depth.store(0, Ordering::SeqCst);
        let had_staged = self.state.staged_source_seq.swap(0, Ordering::SeqCst) > 0;
        if had_staged {
            let sc = self.inner.clone();
            let cp = self.checkpoint_store.clone();
            let outbox = self.outbox.clone();
            let live = self.live_results.clone();
            let elem = self.element_index.clone();
            // Observe committed post-rollback storage on a dedicated helper thread so
            // synchronous Drop/rollback remains safe under current_thread tokio runtimes.
            let snap = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("build rollback observation runtime");
                rt.block_on(read_committed_query_snapshot(
                    sc.as_ref(),
                    cp.as_ref(),
                    outbox.as_ref(),
                    live.as_ref(),
                    elem.as_ref(),
                ))
            })
            .join()
            .expect("join rollback observer thread")
            .expect("read post-rollback committed query snapshot");
            self.trace.emit(&TraceEvent::QueryRollback {
                source_cp: snap.source_cp,
                result_seq: snap.result_seq,
                outbox: snap.outbox,
                applied_seqs: snap.applied_seqs,
                live_count: snap.live_count,
            });
            if self.state.crash_after_rollback.load(Ordering::SeqCst) {
                self.state.rollback_triggered.store(true, Ordering::SeqCst);
                self.trace.emit(&TraceEvent::ProcessCrash);
                std::process::exit(0);
            }
        }
        res
    }
}

struct TracingCheckpointStore {
    inner: Arc<dyn CheckpointStore>,
    session_control: Arc<dyn SessionControl>,
    outbox: Arc<dyn OutboxWriter>,
    live_results: Arc<dyn LiveResultsWriter>,
    element_index: Arc<dyn ElementIndex>,
    state: Arc<SharedIndexTraceState>,
    trace: TraceWriter,
}

#[async_trait]
impl CheckpointStore for TracingCheckpointStore {
    fn is_persistent(&self) -> bool {
        self.inner.is_persistent()
    }

    async fn stage_checkpoint(
        &self,
        source_id: &str,
        sequence: u64,
        source_position: Option<&Bytes>,
    ) -> Result<(), IndexError> {
        self.inner
            .stage_checkpoint(source_id, sequence, source_position)
            .await?;
        if sequence > 0 {
            self.state
                .staged_source_seq
                .store(sequence, Ordering::SeqCst);
            self.trace
                .emit(&TraceEvent::QueryBeginAndStage { seq: sequence });
        }
        Ok(())
    }

    async fn read_checkpoint(
        &self,
        source_id: &str,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        self.inner.read_checkpoint(source_id).await
    }

    async fn read_all_checkpoints(&self) -> Result<HashMap<String, SourceCheckpoint>, IndexError> {
        let checkpoints = self.inner.read_all_checkpoints().await?;
        if self
            .state
            .emit_restart_pending
            .swap(false, Ordering::SeqCst)
        {
            let snap = read_committed_query_snapshot(
                self.session_control.as_ref(),
                self.inner.as_ref(),
                self.outbox.as_ref(),
                self.live_results.as_ref(),
                self.element_index.as_ref(),
            )
            .await?;
            self.trace.emit(&TraceEvent::QueryRestart {
                source_cp: snap.source_cp,
                result_seq: snap.result_seq,
                outbox: snap.outbox,
                applied_seqs: snap.applied_seqs,
                live_count: snap.live_count,
                status: "Running",
            });
        }
        Ok(checkpoints)
    }

    async fn clear_checkpoints(&self) -> Result<(), IndexError> {
        self.inner.clear_checkpoints().await
    }

    async fn write_config_hash(&self, hash: u64) -> Result<(), IndexError> {
        self.inner.write_config_hash(hash).await
    }

    async fn read_config_hash(&self) -> Result<Option<u64>, IndexError> {
        self.inner.read_config_hash().await
    }

    async fn stage_result_sequence(&self, query_id: &str, sequence: u64) -> Result<(), IndexError> {
        let fail_target = self.state.fail_on_result_seq.load(Ordering::SeqCst);
        if fail_target > 0 && sequence == fail_target {
            return Err(IndexError::other(std::io::Error::other(format!(
                "injected stage_result_sequence failure at seq {sequence}"
            ))));
        }
        self.inner.stage_result_sequence(query_id, sequence).await
    }

    async fn write_result_sequence(&self, query_id: &str, sequence: u64) -> Result<(), IndexError> {
        self.inner.write_result_sequence(query_id, sequence).await
    }

    async fn read_result_sequence(&self, query_id: &str) -> Result<Option<u64>, IndexError> {
        self.inner.read_result_sequence(query_id).await
    }

    async fn write_output_generation(
        &self,
        query_id: &str,
        generation: u64,
    ) -> Result<(), IndexError> {
        self.inner
            .write_output_generation(query_id, generation)
            .await
    }

    async fn read_output_generation(&self, query_id: &str) -> Result<Option<u64>, IndexError> {
        self.inner.read_output_generation(query_id).await
    }
}

struct TracingIndexProvider {
    inner: RocksDbIndexProvider,
    state: Arc<SharedIndexTraceState>,
    trace: TraceWriter,
}

impl TracingIndexProvider {
    fn new(
        inner: RocksDbIndexProvider,
        state: Arc<SharedIndexTraceState>,
        trace: TraceWriter,
    ) -> Self {
        Self {
            inner,
            state,
            trace,
        }
    }
}

#[async_trait]
impl IndexBackendPlugin for TracingIndexProvider {
    async fn create_indexes(&self, query_id: &str) -> Result<CreatedIndexes, IndexError> {
        let mut created = self.inner.create_indexes(query_id).await?;
        let outbox = created
            .outbox_writer
            .clone()
            .expect("RocksDbIndexProvider provides OutboxWriter");
        let live_results = created
            .live_results_writer
            .clone()
            .expect("RocksDbIndexProvider provides LiveResultsWriter");
        let element_index = created.set.element_index.clone();
        let raw_cp = created
            .checkpoint_store
            .clone()
            .expect("RocksDbIndexProvider provides CheckpointStore");
        let raw_session = created.set.session_control.clone();
        created.set.session_control = Arc::new(TracingSessionControl {
            inner: raw_session.clone(),
            checkpoint_store: raw_cp.clone(),
            outbox: outbox.clone(),
            live_results: live_results.clone(),
            element_index: element_index.clone(),
            state: self.state.clone(),
            trace: self.trace.clone(),
        });
        created.checkpoint_store = Some(Arc::new(TracingCheckpointStore {
            inner: raw_cp,
            session_control: raw_session,
            outbox,
            live_results,
            element_index,
            state: self.state.clone(),
            trace: self.trace.clone(),
        }));
        Ok(created)
    }

    fn is_volatile(&self) -> bool {
        self.inner.is_volatile()
    }
}

// ============================================================================
// 3. TracingStateStoreProvider wrapping real RedbStateStoreProvider
// ============================================================================

struct TracingStateStoreProvider {
    inner: RedbStateStoreProvider,
    trace: TraceWriter,
    emit_restart_pending: AtomicBool,
}

impl TracingStateStoreProvider {
    fn new(inner: RedbStateStoreProvider, trace: TraceWriter, is_restart: bool) -> Self {
        Self {
            inner,
            trace,
            emit_restart_pending: AtomicBool::new(is_restart),
        }
    }
}

#[async_trait]
impl StateStoreProvider for TracingStateStoreProvider {
    async fn get(&self, store_id: &str, key: &str) -> StateStoreResult<Option<Vec<u8>>> {
        self.inner.get(store_id, key).await
    }

    async fn set(&self, store_id: &str, key: &str, value: Vec<u8>) -> StateStoreResult<()> {
        self.inner.set(store_id, key, value.clone()).await?;
        if store_id == REACTION_ID && key == format!("checkpoint:{QUERY_ID}") {
            if let Ok(cp) = bincode::deserialize::<ReactionCheckpoint>(&value) {
                if cp.sequence == 0 {
                    self.trace
                        .emit(&TraceEvent::ReactionAnchorBaseline { gen: 0 });
                } else {
                    self.trace.emit(&TraceEvent::ReactionCommitCheckpoint {
                        seq: cp.sequence,
                        gen: 0,
                    });
                }
            }
        }
        Ok(())
    }

    async fn delete(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        self.inner.delete(store_id, key).await
    }

    async fn contains_key(&self, store_id: &str, key: &str) -> StateStoreResult<bool> {
        self.inner.contains_key(store_id, key).await
    }

    async fn get_many(
        &self,
        store_id: &str,
        keys: &[&str],
    ) -> StateStoreResult<HashMap<String, Vec<u8>>> {
        let res = self.inner.get_many(store_id, keys).await?;
        if store_id == REACTION_ID && self.emit_restart_pending.swap(false, Ordering::SeqCst) {
            let key = format!("checkpoint:{QUERY_ID}");
            let cp_seq = res
                .get(&key)
                .and_then(|bytes| bincode::deserialize::<ReactionCheckpoint>(bytes).ok())
                .map(|cp| cp.sequence)
                .unwrap_or(0);
            self.trace.emit(&TraceEvent::ReactionRestartOrReconcile {
                cp_seq,
                cp_gen: 0,
                status: "Running",
            });
        }
        Ok(res)
    }

    async fn set_many(&self, store_id: &str, entries: &[(&str, &[u8])]) -> StateStoreResult<()> {
        self.inner.set_many(store_id, entries).await
    }

    async fn delete_many(&self, store_id: &str, keys: &[&str]) -> StateStoreResult<usize> {
        self.inner.delete_many(store_id, keys).await
    }

    async fn clear_store(&self, store_id: &str) -> StateStoreResult<usize> {
        self.inner.clear_store(store_id).await
    }

    async fn list_keys(&self, store_id: &str) -> StateStoreResult<Vec<String>> {
        self.inner.list_keys(store_id).await
    }

    async fn store_exists(&self, store_id: &str) -> StateStoreResult<bool> {
        self.inner.store_exists(store_id).await
    }

    async fn key_count(&self, store_id: &str) -> StateStoreResult<usize> {
        self.inner.key_count(store_id).await
    }

    async fn sync(&self) -> StateStoreResult<()> {
        self.inner.sync().await
    }

    fn is_durable(&self) -> bool {
        self.inner.is_durable()
    }
}

// ============================================================================
// 4. Durable reaction that emits ReactionDeliverSideEffect before checkpointing
// ============================================================================

struct TracingDurableReaction {
    base: ReactionBase,
    trace: TraceWriter,
    crash_after_effect_seq: Option<u64>,
    last_delivered_seq: Arc<AtomicU64>,
}

impl TracingDurableReaction {
    fn new(
        trace: TraceWriter,
        crash_after_effect_seq: Option<u64>,
        last_delivered_seq: Arc<AtomicU64>,
    ) -> Self {
        let params = ReactionBaseParams::new(REACTION_ID, vec![QUERY_ID.to_string()])
            .with_auto_start(false)
            .with_recovery_policy(ReactionRecoveryPolicy::Strict);
        Self {
            base: ReactionBase::new(params),
            trace,
            crash_after_effect_seq,
            last_delivered_seq,
        }
    }
}

#[async_trait]
impl Reaction for TracingDurableReaction {
    fn id(&self) -> &str {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "tla-tracing-durable"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }

    fn query_ids(&self) -> Vec<String> {
        self.base.get_queries().to_vec()
    }

    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }

    async fn initialize(&self, context: ReactionRuntimeContext) {
        self.base.initialize(context).await;
    }

    async fn start(&self) -> Result<()> {
        self.base
            .set_status(ComponentStatus::Starting, Some("Starting".into()))
            .await;

        let shutdown = self.base.create_shutdown_channel().await;
        let initial = self.base.read_all_checkpoints().await.unwrap_or_default();
        let policy = self
            .base
            .resolved_recovery_policy(ReactionRecoveryPolicy::Strict);
        let base = self.base.clone_shared();
        let trace = self.trace.clone();
        let crash_seq = self.crash_after_effect_seq;
        let last_delivered = self.last_delivered_seq.clone();

        let task = tokio::spawn(async move {
            let result = base
                .run_standard_loop(shutdown, initial, policy, move |result| {
                    let trace = trace.clone();
                    let last_delivered = last_delivered.clone();
                    async move {
                        trace.emit(&TraceEvent::ReactionDeliverSideEffect {
                            seq: result.sequence,
                            gen: 0,
                        });
                        last_delivered.store(result.sequence, Ordering::SeqCst);

                        if crash_seq == Some(result.sequence) {
                            // Real crash in the at-least-once window: side effect
                            // executed, checkpoint NOT yet written to redb.
                            trace.emit(&TraceEvent::ProcessCrash);
                            std::process::exit(0);
                        }
                        Ok(())
                    }
                })
                .await;
            if let Err(err) = result {
                base.set_status(ComponentStatus::Error, Some(format!("{err:#}")))
                    .await;
            }
        });

        self.base.set_processing_task(task).await;
        self.base
            .set_status(ComponentStatus::Running, Some("Running".into()))
            .await;
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        self.base.stop_common().await
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    async fn enqueue_query_result(&self, result: QueryResult) -> Result<()> {
        self.base.enqueue_query_result(result).await
    }

    fn is_durable(&self) -> bool {
        true
    }

    fn needs_snapshot_on_fresh_start(&self) -> bool {
        false
    }

    fn default_recovery_policy(&self) -> ReactionRecoveryPolicy {
        ReactionRecoveryPolicy::Strict
    }

    async fn bootstrap(&self, _context: BootstrapContext) -> Result<()> {
        Ok(())
    }
}

// ============================================================================
// Helpers to build & drive a real DrasiLib runtime
// ============================================================================

async fn send_person(handle: &ApplicationSourceHandle, id: &str, name: &str) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("personId", id)
        .with_string("name", name)
        .build();
    handle
        .send_node_insert(id, vec!["Person"], props)
        .await
        .map_err(|e| anyhow::anyhow!("send_node_insert failed: {e}"))?;
    Ok(())
}

async fn wait_for_reaction_checkpoint(
    state_store: &dyn StateStoreProvider,
    expected_seq: u64,
) -> Result<()> {
    let key = format!("checkpoint:{QUERY_ID}");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(bytes) = state_store.get(REACTION_ID, &key).await? {
                let cp: ReactionCheckpoint = bincode::deserialize(&bytes)?;
                if cp.sequence >= expected_seq {
                    return Ok::<(), anyhow::Error>(());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("timed out waiting for reaction checkpoint >= {expected_seq}"))??;
    Ok(())
}

async fn build_runtime(
    root: &Path,
    trace: TraceWriter,
    is_restart: bool,
    crash_after_effect_seq: Option<u64>,
    fail_on_result_seq: u64,
    crash_after_rollback: bool,
) -> Result<(
    DrasiLib,
    ApplicationSourceHandle,
    Arc<TracingStateStoreProvider>,
    Arc<TracingWalProvider>,
)> {
    let wal_provider = Arc::new(TracingWalProvider::new(
        RedbWalProvider::new(root.join("wal")),
        trace.clone(),
    ));

    let index_state = Arc::new(SharedIndexTraceState::default());
    index_state
        .emit_restart_pending
        .store(is_restart, Ordering::SeqCst);
    index_state
        .fail_on_result_seq
        .store(fail_on_result_seq, Ordering::SeqCst);
    index_state
        .crash_after_rollback
        .store(crash_after_rollback, Ordering::SeqCst);

    let index_provider = Arc::new(TracingIndexProvider::new(
        RocksDbIndexProvider::new(root.join("rocksdb"), false, false),
        index_state,
        trace.clone(),
    ));

    let state_store = Arc::new(TracingStateStoreProvider::new(
        RedbStateStoreProvider::new(root.join("state.redb"))?,
        trace.clone(),
        is_restart,
    ));

    let source_cfg = ApplicationSourceConfig {
        properties: HashMap::new(),
        durability: Some(DurabilityConfig {
            enabled: true,
            max_events: WAL_CAPACITY,
            capacity_policy: CapacityPolicy::RejectIncoming,
        }),
    };
    let (source, handle) = ApplicationSource::new(SOURCE_ID, source_cfg)?;

    let last_delivered = Arc::new(AtomicU64::new(0));
    let reaction = TracingDurableReaction::new(trace, crash_after_effect_seq, last_delivered);

    let core = DrasiLib::builder()
        .with_id("tla-trace-validation")
        .with_wal_provider(wal_provider.clone())
        .with_index_provider("persistent", index_provider)
        .with_state_store_provider(state_store.clone())
        .with_source(source)
        .with_query(
            Query::cypher(QUERY_ID)
                .query(QUERY_TEXT)
                .from_source(SOURCE_ID)
                .auto_start(false)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .with_outbox_capacity(OUTBOX_CAPACITY)
                .build(),
        )
        .with_reaction(reaction)
        .build()
        .await?;

    core.start().await?;
    core.start_query(QUERY_ID).await?;
    core.start_reaction(REACTION_ID).await?;

    Ok((core, handle, state_store, wal_provider))
}

// ============================================================================
// Child-process phase runner
// ============================================================================

async fn run_strict_crash_phase(phase: &str, root: &Path, trace: TraceWriter) -> Result<()> {
    match phase {
        "seed" => {
            // Crash inside reaction right after executing side effect for seq=2
            // (before ReactionBase persists checkpoint 2 to redb).
            let (core, handle, state_store, wal) =
                build_runtime(root, trace, false, Some(2), 0, false).await?;

            // Event 1: full WAL -> Query -> Reaction -> Checkpoint -> WAL prune.
            send_person(&handle, "p1", "Alice").await?;
            wait_for_reaction_checkpoint(state_store.as_ref(), 1).await?;

            // Explicitly exercise WAL pruning up to confirmed sequence 1.
            wal.prune_up_to(SOURCE_ID, 1).await?;

            // Event 2: WAL + Query commit, Reaction delivers side effect, then exits!
            send_person(&handle, "p2", "Bob").await?;

            // Wait until the reaction task triggers std::process::exit(0).
            tokio::time::sleep(Duration::from_secs(10)).await;
            core.shutdown().await?;
            bail!("seed phase did not crash at reaction seq=2 as expected");
        }
        "recover" => {
            let (core, handle, state_store, _wal) =
                build_runtime(root, trace, true, None, 0, false).await?;

            // Reaction must replay seq=2 from RocksDB outbox and persist checkpoint=2.
            wait_for_reaction_checkpoint(state_store.as_ref(), 2).await?;

            // Event 3: normal post-recovery progress.
            send_person(&handle, "p3", "Carol").await?;
            wait_for_reaction_checkpoint(state_store.as_ref(), 3).await?;

            core.shutdown().await?;
            Ok(())
        }
        other => bail!("unknown phase '{other}'"),
    }
}

async fn run_rollback_crash_phase(phase: &str, root: &Path, trace: TraceWriter) -> Result<()> {
    match phase {
        "seed" => {
            // Inject failure inside SessionGuard at result seq 2 so RocksDB rolls back
            // atomically and crashes right after rollback.
            let (core, handle, state_store, _wal) =
                build_runtime(root, trace, false, None, 2, true).await?;

            send_person(&handle, "p1", "Alice").await?;
            wait_for_reaction_checkpoint(state_store.as_ref(), 1).await?;

            // Event 2 commits to WAL, enters SessionGuard, stages checkpoint 2,
            // fails on stage_result_sequence(2) -> SessionGuard drops & rolls back -> exits!
            send_person(&handle, "p2", "Bob").await?;

            tokio::time::sleep(Duration::from_secs(10)).await;
            core.shutdown().await?;
            bail!("rollback seed phase did not crash as expected");
        }
        "recover" => {
            let (core, handle, state_store, _wal) =
                build_runtime(root, trace, true, None, 0, false).await?;

            // Because RocksDB rolled back seq 2 while RedbWalProvider kept seq 2,
            // ApplicationSource replays seq 2 from WAL -> Query commits -> Reaction checkpoints 2!
            wait_for_reaction_checkpoint(state_store.as_ref(), 2).await?;

            // Event 3 confirms steady-state post-recovery operation.
            send_person(&handle, "p3", "Carol").await?;
            wait_for_reaction_checkpoint(state_store.as_ref(), 3).await?;

            core.shutdown().await?;
            Ok(())
        }
        other => bail!("unknown phase '{other}'"),
    }
}

#[tokio::test]
async fn tla_trace_phase_worker() -> Result<()> {
    let Ok(phase) = std::env::var(PHASE_ENV) else {
        return Ok(());
    };
    let scenario = std::env::var(SCENARIO_ENV)?;
    let root = PathBuf::from(std::env::var(ROOT_ENV)?);
    let trace_path = PathBuf::from(std::env::var(TRACE_PATH_ENV)?);
    let trace = TraceWriter::new(trace_path);

    match scenario.as_str() {
        "strict_crash" => run_strict_crash_phase(&phase, &root, trace).await,
        "rollback_crash" => run_rollback_crash_phase(&phase, &root, trace).await,
        other => bail!("unknown scenario '{other}'"),
    }
}

// ============================================================================
// Parent test orchestrator
// ============================================================================

fn run_scenario(scenario: &str) -> Result<String> {
    let root = tempfile::tempdir()?;
    let trace_path = match std::env::var_os(TRACE_DIR_ENV) {
        Some(dir) => {
            let dir_path = PathBuf::from(dir);
            std::fs::create_dir_all(&dir_path)?;
            let path = dir_path.join(format!("{scenario}.ndjson"));
            if path.exists() {
                std::fs::remove_file(&path)?;
            }
            path
        }
        None => root.path().join(format!("{scenario}.ndjson")),
    };

    for phase in ["seed", "recover"] {
        let output: Output = Command::new(std::env::current_exe()?)
            .args(["--exact", "tla_trace_phase_worker", "--nocapture"])
            .env(PHASE_ENV, phase)
            .env(SCENARIO_ENV, scenario)
            .env(ROOT_ENV, root.path())
            .env(TRACE_PATH_ENV, &trace_path)
            .output()?;
        if !output.status.success() {
            bail!(
                "scenario '{scenario}' phase '{phase}' failed (exit {:?}):\nSTDOUT:\n{}\nSTDERR:\n{}",
                output.status.code(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    let content = std::fs::read_to_string(&trace_path)
        .with_context(|| format!("read emitted trace {}", trace_path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    assert!(
        lines.len() >= 10,
        "expected rich multi-step trace for '{scenario}', got {} lines:\n{content}",
        lines.len()
    );
    Ok(content)
}

#[test]
fn strict_crash_recovery_emits_tla_trace() -> Result<()> {
    let content = run_scenario("strict_crash")?;
    assert!(content.contains("\"WalStartAppend\""));
    assert!(content.contains("\"WalCommitAppend\""));
    assert!(content.contains("\"WalPrune\""));
    assert!(content.contains("\"QueryCommit\""));
    assert!(content.contains("\"appliedSeqs\""));
    assert!(content.contains("\"liveCount\""));
    assert!(content.contains("\"ReactionDeliverSideEffect\""));
    assert!(content.contains("\"ReactionCommitCheckpoint\""));
    assert!(content.contains("\"ProcessCrash\""));
    assert!(content.contains("\"QueryRestart\""));
    assert!(content.contains("\"ReactionRestartOrReconcile\""));
    Ok(())
}

#[test]
fn rollback_crash_recovery_emits_tla_trace() -> Result<()> {
    let content = run_scenario("rollback_crash")?;
    assert!(content.contains("\"QueryRollback\""));
    assert!(content.contains("\"appliedSeqs\""));
    assert!(content.contains("\"liveCount\""));
    assert!(content.contains("\"ProcessCrash\""));
    assert!(content.contains("\"QueryRestart\""));
    Ok(())
}
