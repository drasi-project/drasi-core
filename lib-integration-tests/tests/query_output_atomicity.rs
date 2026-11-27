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

//! Fault-injection tests for #822: query output must commit atomically with
//! index writes and source checkpoints.

mod index_observation;

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_computation_contracts::QueryInputOrigin;
use drasi_core::interface::{
    CheckpointKey, CheckpointStore, CreatedIndexes, ElementIndex, IndexBackendPlugin, IndexError,
    LiveResultsWriter, OutboxWriter, RowMutation, SessionControl, SourceCheckpoint,
};
use drasi_core::models::ElementReference;
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::bootstrap::{
    BootstrapContext as SourceBootstrapContext, BootstrapProvider, BootstrapRequest,
    BootstrapResult,
};
use drasi_lib::channels::BootstrapEventSender;
use drasi_lib::channels::{ComponentStatus, QueryResult, ResultDiff};
use drasi_lib::computation::v1::{
    GraphChangeCodec, QueryChangeCodec, Record, RecordImage, ResultNodeProjector,
};
use drasi_lib::reactions::BootstrapContext;
use drasi_lib::{
    CapacityPolicy, DrasiLib, DurabilityConfig, Query, Reaction, ReactionBase, ReactionBaseParams,
    ReactionCheckpoint, ReactionRecoveryPolicy, ReactionRuntimeContext, RecoveryPolicy, Source,
    StateStoreProvider, StorageBackendRef,
};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_state_store_redb::RedbStateStoreProvider;
use drasi_wal_redb::RedbWalProvider;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;
use tokio::time::timeout;

const PHASE_ENV: &str = "DRASI_ATOMICITY_PHASE";
const ROCKS_ENV: &str = "DRASI_ATOMICITY_ROCKS";
const WAL_ENV: &str = "DRASI_ATOMICITY_WAL";
const STATE_ENV: &str = "DRASI_ATOMICITY_STATE";
const JOURNAL_ENV: &str = "DRASI_ATOMICITY_JOURNAL";
const READY_ENV: &str = "DRASI_ATOMICITY_READY";
const QUERY_KIND_ENV: &str = "DRASI_ATOMICITY_QUERY_KIND";
const DURABLE_ENV: &str = "DRASI_ATOMICITY_DURABLE_REACTION";
const STAGE_ENV: &str = "DRASI_ATOMICITY_STAGE";
const FAULT_READY_ENV: &str = "DRASI_ATOMICITY_FAULT_READY";
const BOOTSTRAP_ENV: &str = "DRASI_ATOMICITY_ENABLE_BOOTSTRAP";
const BOOTSTRAP_MARKER_ENV: &str = "DRASI_ATOMICITY_BOOTSTRAP_MARKER";
const ATTACH_PROVIDER_ENV: &str = "DRASI_ATOMICITY_ATTACH_PROVIDER";

const SOURCE_ID: &str = "people-source";
const SOURCE_UUID: &str = "00000000-0000-0000-0000-000000000342";
const QUERY_ID: &str = "people-query";
const QUERY_UUID: &str = "00000000-0000-0000-0000-000000000344";
const REACTION_ID: &str = "capturing-reaction";
const QUERY_TEXT: &str =
    "MATCH (p:Person) RETURN p.personId AS id, p.name AS name, p.active AS active";
const FUTURE_QUERY_TEXT: &str = "\
MATCH (p:Person)
WHERE drasi.trueFor(true, duration ({ milliseconds: 200 }))
RETURN p.personId AS id, p.name AS name, p.active AS active";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PersistStage {
    BeforeSourceCheckpoint,
    BeforeOutboxAppend,
    BeforeOutboxTrim,
    BeforeLiveResultsApply,
    BeforeResultSequence,
    AfterCommit,
}

impl PersistStage {
    fn as_str(self) -> &'static str {
        match self {
            Self::BeforeSourceCheckpoint => "BeforeSourceCheckpoint",
            Self::BeforeOutboxAppend => "BeforeOutboxAppend",
            Self::BeforeOutboxTrim => "BeforeOutboxTrim",
            Self::BeforeLiveResultsApply => "BeforeLiveResultsApply",
            Self::BeforeResultSequence => "BeforeResultSequence",
            Self::AfterCommit => "AfterCommit",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "BeforeSourceCheckpoint" => Ok(Self::BeforeSourceCheckpoint),
            "BeforeOutboxAppend" => Ok(Self::BeforeOutboxAppend),
            "BeforeOutboxTrim" => Ok(Self::BeforeOutboxTrim),
            "BeforeLiveResultsApply" => Ok(Self::BeforeLiveResultsApply),
            "BeforeResultSequence" => Ok(Self::BeforeResultSequence),
            "AfterCommit" => Ok(Self::AfterCommit),
            other => anyhow::bail!("unknown persist stage {other}"),
        }
    }
}

struct FaultInjector {
    stage: PersistStage,
    armed: AtomicBool,
    fired: AtomicBool,
}

impl FaultInjector {
    fn new(stage: PersistStage) -> Arc<Self> {
        Arc::new(Self {
            stage,
            armed: AtomicBool::new(false),
            fired: AtomicBool::new(false),
        })
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    fn should_fail(&self, stage: PersistStage) -> bool {
        if self.armed.load(Ordering::SeqCst) && self.stage == stage {
            self.fired.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    fn fired(&self) -> bool {
        self.fired.load(Ordering::SeqCst)
    }
}

fn injected(stage: PersistStage) -> IndexError {
    IndexError::other(std::io::Error::other(format!(
        "injected failure at {stage:?}"
    )))
}

struct FaultInjectingIndexProvider {
    inner: RocksDbIndexProvider,
    fault: Arc<FaultInjector>,
}

#[async_trait]
impl IndexBackendPlugin for FaultInjectingIndexProvider {
    async fn create_indexes(
        &self,
        query_id: &drasi_core::ComponentId,
    ) -> Result<CreatedIndexes, IndexError> {
        self.create_scoped_indexes(&drasi_core::interface::StorageScope::default(), query_id)
            .await
    }

    async fn create_scoped_indexes(
        &self,
        storage_scope: &drasi_core::interface::StorageScope,
        query_id: &drasi_core::ComponentId,
    ) -> Result<CreatedIndexes, IndexError> {
        let mut created = self
            .inner
            .create_scoped_indexes(storage_scope, query_id)
            .await?;
        created.set.session_control = Arc::new(FailingSessionControl {
            inner: created.set.session_control,
            fault: self.fault.clone(),
        });
        created.checkpoint_store = created.checkpoint_store.map(|store| {
            Arc::new(FailingCheckpointStore {
                inner: store,
                fault: self.fault.clone(),
            }) as Arc<dyn CheckpointStore>
        });
        created.outbox_writer = created.outbox_writer.map(|writer| {
            Arc::new(FailingOutboxWriter {
                inner: writer,
                fault: self.fault.clone(),
            }) as Arc<dyn OutboxWriter>
        });
        created.live_results_writer = created.live_results_writer.map(|writer| {
            Arc::new(FailingLiveResultsWriter {
                inner: writer,
                fault: self.fault.clone(),
            }) as Arc<dyn LiveResultsWriter>
        });
        Ok(created)
    }

    fn is_volatile(&self) -> bool {
        false
    }

    fn durability(&self) -> drasi_core::interface::StorageDurability {
        self.inner.durability()
    }

    fn supports_atomic_query_output(&self) -> bool {
        self.inner.supports_atomic_query_output()
    }
}

struct FailingSessionControl {
    inner: Arc<dyn SessionControl>,
    fault: Arc<FaultInjector>,
}

#[async_trait]
impl SessionControl for FailingSessionControl {
    async fn begin(&self) -> Result<(), IndexError> {
        self.inner.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        self.inner.commit().await?;
        if self.fault.should_fail(PersistStage::AfterCommit) {
            return Err(injected(PersistStage::AfterCommit));
        }
        Ok(())
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.inner.rollback()
    }
}

struct FailingCheckpointStore {
    inner: Arc<dyn CheckpointStore>,
    fault: Arc<FaultInjector>,
}

#[async_trait]
impl CheckpointStore for FailingCheckpointStore {
    fn is_persistent(&self) -> bool {
        self.inner.is_persistent()
    }

    async fn stage_checkpoint(
        &self,
        source_id: &drasi_core::interface::CheckpointKey,
        sequence: u64,
        source_position: Option<&bytes::Bytes>,
    ) -> Result<(), IndexError> {
        if self.fault.should_fail(PersistStage::BeforeSourceCheckpoint) {
            return Err(injected(PersistStage::BeforeSourceCheckpoint));
        }
        self.inner
            .stage_checkpoint(source_id, sequence, source_position)
            .await
    }

    async fn read_checkpoint(
        &self,
        source_id: &drasi_core::interface::CheckpointKey,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        self.inner.read_checkpoint(source_id).await
    }

    async fn read_all_checkpoints(
        &self,
    ) -> Result<HashMap<drasi_core::interface::CheckpointKey, SourceCheckpoint>, IndexError> {
        self.inner.read_all_checkpoints().await
    }

    async fn clear_checkpoints(&self) -> Result<(), IndexError> {
        self.inner.clear_checkpoints().await
    }

    async fn stage_clear_checkpoints(&self) -> Result<(), IndexError> {
        self.inner.stage_clear_checkpoints().await
    }

    async fn write_config_hash(&self, hash: u64) -> Result<(), IndexError> {
        self.inner.write_config_hash(hash).await
    }

    async fn read_config_hash(&self) -> Result<Option<u64>, IndexError> {
        self.inner.read_config_hash().await
    }

    async fn stage_result_sequence(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        sequence: u64,
    ) -> Result<(), IndexError> {
        if self.fault.should_fail(PersistStage::BeforeResultSequence) {
            return Err(injected(PersistStage::BeforeResultSequence));
        }
        self.inner.stage_result_sequence(query_id, sequence).await
    }

    async fn write_result_sequence(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        sequence: u64,
    ) -> Result<(), IndexError> {
        self.inner.write_result_sequence(query_id, sequence).await
    }

    async fn read_result_sequence(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        self.inner.read_result_sequence(query_id).await
    }

    async fn write_output_generation(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        generation: u64,
    ) -> Result<(), IndexError> {
        self.inner
            .write_output_generation(query_id, generation)
            .await
    }

    async fn read_output_generation(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        self.inner.read_output_generation(query_id).await
    }
}

struct FailingOutboxWriter {
    inner: Arc<dyn OutboxWriter>,
    fault: Arc<FaultInjector>,
}

#[async_trait]
impl OutboxWriter for FailingOutboxWriter {
    async fn append(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        sequence: u64,
        data: &[u8],
    ) -> Result<(), IndexError> {
        if self.fault.should_fail(PersistStage::BeforeOutboxAppend) {
            return Err(injected(PersistStage::BeforeOutboxAppend));
        }
        self.inner.append(query_id, sequence, data).await
    }

    async fn read_from(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        after_sequence: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.inner.read_from(query_id, after_sequence).await
    }

    async fn read_page(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        after_sequence: u64,
        limits: drasi_core::interface::OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.inner.read_page(query_id, after_sequence, limits).await
    }

    async fn read_latest_sequence(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        self.inner.read_latest_sequence(query_id).await
    }

    async fn clear(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
    ) -> Result<(), IndexError> {
        self.inner.clear(query_id).await
    }

    async fn trim_before(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        if self.fault.should_fail(PersistStage::BeforeOutboxTrim) {
            return Err(injected(PersistStage::BeforeOutboxTrim));
        }
        self.inner.trim_before(query_id, retain_from).await
    }

    async fn trim_to_capacity(
        &self,
        query_id: &drasi_core::interface::OutputPartition,
        capacity: usize,
    ) -> Result<usize, IndexError> {
        self.inner.trim_to_capacity(query_id, capacity).await
    }
}

struct FailingLiveResultsWriter {
    inner: Arc<dyn LiveResultsWriter>,
    fault: Arc<FaultInjector>,
}

#[async_trait]
impl LiveResultsWriter for FailingLiveResultsWriter {
    async fn apply_mutations(
        &self,
        query_id: &drasi_core::ComponentId,
        mutations: &[RowMutation<'_>],
    ) -> Result<(), IndexError> {
        if self.fault.should_fail(PersistStage::BeforeLiveResultsApply) {
            return Err(injected(PersistStage::BeforeLiveResultsApply));
        }
        self.inner.apply_mutations(query_id, mutations).await
    }

    async fn read_snapshot(
        &self,
        query_id: &drasi_core::ComponentId,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.inner.read_snapshot(query_id).await
    }

    async fn read_page(
        &self,
        query_id: &drasi_core::ComponentId,
        after_signature: Option<u64>,
        limits: drasi_core::interface::OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.inner
            .read_page(query_id, after_signature, limits)
            .await
    }

    async fn clear(&self, query_id: &drasi_core::ComponentId) -> Result<(), IndexError> {
        self.inner.clear(query_id).await
    }

    async fn row_count(&self, query_id: &drasi_core::ComponentId) -> Result<usize, IndexError> {
        self.inner.row_count(query_id).await
    }
}

struct CapturingReaction {
    base: ReactionBase,
    captured: Arc<RwLock<Vec<u64>>>,
}

impl CapturingReaction {
    fn new(captured: Arc<RwLock<Vec<u64>>>) -> Self {
        Self {
            base: ReactionBase::new(ReactionBaseParams::new(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000346")
                    .expect("fixture UUID"),
                vec![drasi_lib::config::ComponentReference::by_name(
                    drasi_core::ComponentName::try_new("people-query")
                        .expect("fixture component name"),
                )],
            )),
            captured,
        }
    }
}

#[async_trait]
impl Reaction for CapturingReaction {
    fn id(&self) -> &drasi_core::ComponentId {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "capturing"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }

    fn query_inputs(&self) -> Vec<drasi_lib::config::ComponentReference> {
        self.base.query_inputs().to_vec()
    }

    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }

    async fn bind_runtime_context(&self, context: ReactionRuntimeContext) {
        self.base.bind_runtime_context(context).await;
    }

    async fn start(&self) -> anyhow::Result<()> {
        self.base
            .set_status(ComponentStatus::Running, Some("Started".to_string()))
            .await;
        let queue = self.base.priority_queue.clone();
        let captured = self.captured.clone();
        let mut shutdown = self.base.create_shutdown_channel().await;
        let task = tokio::spawn(async move {
            loop {
                let result = tokio::select! {
                    biased;
                    _ = &mut shutdown => break,
                    result = queue.dequeue() => result,
                };
                captured.write().await.push(result.sequence);
            }
        });
        self.base.set_processing_task(task).await;
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        self.base.stop_common().await
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    async fn delete_owned_resources(&self) -> anyhow::Result<()> {
        Ok(())
    }

    async fn enqueue_query_result(&self, result: QueryResult) -> anyhow::Result<()> {
        self.base.enqueue_query_result(result).await
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JournalRecord {
    Snapshot {
        query_id: drasi_core::ComponentId,
        sequence: u64,
        rows: Vec<serde_json::Value>,
    },
    Result {
        result: QueryResult,
    },
}

#[derive(Clone)]
struct SideEffectJournal {
    path: Arc<PathBuf>,
}

impl SideEffectJournal {
    fn new(path: PathBuf) -> Self {
        Self {
            path: Arc::new(path),
        }
    }

    async fn append(&self, record: &JournalRecord) -> Result<()> {
        let path = self.path.as_ref().clone();
        let mut bytes = serde_json::to_vec(record).context("serialize journal")?;
        bytes.push(b'\n');
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .with_context(|| format!("open journal {}", path.display()))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })
        .await
        .context("join journal write")??;
        Ok(())
    }
}

struct DurableRecordingReaction {
    base: ReactionBase,
    journal: SideEffectJournal,
}

impl DurableRecordingReaction {
    fn new(journal: PathBuf) -> Self {
        Self {
            base: ReactionBase::new(ReactionBaseParams::new(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000346")
                    .expect("fixture UUID"),
                vec![drasi_lib::config::ComponentReference::by_name(
                    drasi_core::ComponentName::try_new("people-query")
                        .expect("fixture component name"),
                )],
            )),
            journal: SideEffectJournal::new(journal),
        }
    }
}

#[async_trait]
impl Reaction for DurableRecordingReaction {
    fn id(&self) -> &drasi_core::ComponentId {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "durable-recording"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }

    fn query_inputs(&self) -> Vec<drasi_lib::config::ComponentReference> {
        self.base.query_inputs().to_vec()
    }

    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }

    async fn bind_runtime_context(&self, context: ReactionRuntimeContext) {
        self.base.bind_runtime_context(context).await;
    }

    async fn start(&self) -> anyhow::Result<()> {
        self.base
            .set_status(ComponentStatus::Running, Some("Started".to_string()))
            .await;
        let mut shutdown = self.base.create_shutdown_channel().await;
        let queue = self.base.priority_queue.clone();
        let base = self.base.clone_shared();
        let journal = self.journal.clone();
        let task = tokio::spawn(async move {
            loop {
                let result = tokio::select! {
                    biased;
                    _ = &mut shutdown => break,
                    result = queue.dequeue() => result,
                };
                let record = JournalRecord::Result {
                    result: result.as_ref().clone(),
                };
                if journal.append(&record).await.is_err() {
                    break;
                }
                let checkpoint = match base.read_checkpoint(&result.query_id).await {
                    Ok(Some(previous)) => ReactionCheckpoint {
                        sequence: result.sequence,
                        config_hash: previous.config_hash,
                    },
                    Ok(None) => break,
                    Err(_) => break,
                };
                if base
                    .write_checkpoint(&result.query_id, &checkpoint)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        self.base.set_processing_task(task).await;
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        self.base.stop_common().await
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    async fn delete_owned_resources(&self) -> anyhow::Result<()> {
        Ok(())
    }

    async fn enqueue_query_result(&self, result: QueryResult) -> anyhow::Result<()> {
        self.base.enqueue_query_result(result).await
    }

    fn is_durable(&self) -> bool {
        true
    }

    fn needs_snapshot_on_fresh_start(&self) -> bool {
        true
    }

    fn default_recovery_policy(&self) -> ReactionRecoveryPolicy {
        ReactionRecoveryPolicy::Strict
    }

    async fn bootstrap(&self, context: BootstrapContext) -> anyhow::Result<()> {
        let snapshot = context
            .fetch_snapshot()
            .await
            .map_err(|error| anyhow::anyhow!("fetch snapshot: {error}"))?;
        let sequence = snapshot.as_of_sequence;
        let config_hash = snapshot.config_hash;
        let rows = snapshot.collect_vec().await;
        self.journal
            .append(&JournalRecord::Snapshot {
                query_id: context.query_id.clone(),
                sequence,
                rows,
            })
            .await?;
        context
            .write_checkpoint(&ReactionCheckpoint {
                sequence,
                config_hash,
            })
            .await?;
        Ok(())
    }
}

struct Paths {
    rocks: PathBuf,
    wal_a: PathBuf,
    wal_b: PathBuf,
    state: PathBuf,
    journal: PathBuf,
    ready: PathBuf,
    fault_ready: PathBuf,
    bootstrap_marker: PathBuf,
}

impl Paths {
    fn new(label: &str) -> Result<Self> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("clock")?
            .as_nanos();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("repo parent")?
            .join("target")
            .join("query-output-atomicity")
            .join(format!("{}-{}-{label}", std::process::id(), timestamp));
        let paths = Self {
            rocks: root.join("rocksdb"),
            wal_a: root.join("source-wal-a"),
            wal_b: root.join("source-wal-b"),
            state: root.join("reaction-state.redb"),
            journal: root.join("reaction-journal.jsonl"),
            ready: root.join("recover-ready.json"),
            fault_ready: root.join("fault-ready.json"),
            bootstrap_marker: root.join("bootstrap-calls"),
        };
        std::fs::create_dir_all(&paths.rocks)?;
        std::fs::create_dir_all(&paths.wal_a)?;
        std::fs::create_dir_all(&paths.wal_b)?;
        Ok(paths)
    }

    fn cleanup(&self) {
        if let Some(parent) = self.rocks.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    fn from_env() -> Result<Self> {
        Ok(Self {
            rocks: PathBuf::from(std::env::var(ROCKS_ENV).context("rocks path")?),
            wal_a: PathBuf::from(std::env::var(WAL_ENV).context("wal path")?),
            wal_b: PathBuf::from("unused-wal-b"),
            state: PathBuf::from(std::env::var(STATE_ENV).context("state path")?),
            journal: PathBuf::from(std::env::var(JOURNAL_ENV).context("journal path")?),
            ready: PathBuf::from(std::env::var(READY_ENV).context("ready path")?),
            fault_ready: PathBuf::from(std::env::var(FAULT_READY_ENV).context("fault ready path")?),
            bootstrap_marker: PathBuf::from(
                std::env::var(BOOTSTRAP_MARKER_ENV).unwrap_or_else(|_| "unused-bootstrap".into()),
            ),
        })
    }

    fn apply_to(&self, command: &mut Command) {
        command
            .env(ROCKS_ENV, &self.rocks)
            .env(WAL_ENV, &self.wal_a)
            .env(STATE_ENV, &self.state)
            .env(JOURNAL_ENV, &self.journal)
            .env(READY_ENV, &self.ready)
            .env(FAULT_READY_ENV, &self.fault_ready)
            .env(BOOTSTRAP_MARKER_ENV, &self.bootstrap_marker);
    }
}

fn in_recover_child() -> bool {
    std::env::var_os(PHASE_ENV).is_some()
}

#[derive(Debug, Deserialize, Serialize)]
struct RecoverObservation {
    snapshot_seq: u64,
    outbox_sequences: Vec<u64>,
}

fn spawn_phase_child(
    phase: &str,
    paths: &Paths,
    query_kind: &str,
    durable_reaction: bool,
    stage: Option<PersistStage>,
    enable_bootstrap: bool,
    attach_provider: bool,
) -> Result<()> {
    let executable = std::env::current_exe().context("resolve current test executable")?;
    let mut command = Command::new(executable);
    command
        .arg("--exact")
        .arg("query_output_atomicity_phase")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(PHASE_ENV, phase)
        .env(QUERY_KIND_ENV, query_kind)
        .env(DURABLE_ENV, if durable_reaction { "1" } else { "0" })
        .env(BOOTSTRAP_ENV, if enable_bootstrap { "1" } else { "0" })
        .env(ATTACH_PROVIDER_ENV, if attach_provider { "1" } else { "0" });
    if let Some(stage) = stage {
        command.env(STAGE_ENV, stage.as_str());
    }
    paths.apply_to(&mut command);
    let output: Output = command.output().context("spawn atomicity phase child")?;
    if !output.status.success() {
        anyhow::bail!(
            "{phase} child failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

fn read_recover_observation(path: &Path) -> Result<RecoverObservation> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_slice(&bytes).context("parse recover observation")
}

#[derive(Debug, Deserialize, Serialize)]
struct DurableObservation {
    source_sequence: Option<u64>,
    result_sequence: Option<u64>,
    outbox_sequences: Vec<u64>,
    live_row_count: usize,
    graph_has_person: bool,
    outbox_names: Vec<String>,
    live_names: Vec<String>,
    outbox_origins: Vec<QueryInputOrigin>,
}

fn person_name_from_diff(diff: &ResultDiff) -> Option<String> {
    let data = match diff {
        ResultDiff::Add { data, .. }
        | ResultDiff::Update { after: data, .. }
        | ResultDiff::Aggregation { after: data, .. } => data,
        ResultDiff::Delete { data, .. } => data,
        ResultDiff::Noop => return None,
    };
    data.get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Input progress a graph input without a source producer identity commits,
/// keyed by its stream instead of its source.
async fn stream_input_checkpoints(store: &dyn CheckpointStore) -> Result<Vec<SourceCheckpoint>> {
    Ok(store
        .read_all_checkpoints()
        .await?
        .into_iter()
        .filter_map(|(key, checkpoint)| match key {
            CheckpointKey::Associated {
                checkpoint: identity,
                name,
            } if matches!(*identity, CheckpointKey::Stream(_))
                && name.starts_with("\0computation:processing-input:v1:") =>
            {
                Some(checkpoint)
            }
            _ => None,
        })
        .collect())
}

async fn inspect_durable(rocks: &Path) -> Result<DurableObservation> {
    let created = index_observation::open_query_indexes(
        rocks,
        &drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
    )
    .await?;
    let store = created
        .checkpoint_store
        .as_ref()
        .context("checkpoint store")?;
    let mut source_progress: Vec<_> = index_observation::native_source_checkpoints(store.as_ref())
        .await?
        .into_values()
        .collect();
    source_progress.extend(stream_input_checkpoints(store.as_ref()).await?);
    anyhow::ensure!(
        source_progress.len() <= 1,
        "single-source fixture has unexpected source checkpoints: {source_progress:?}"
    );
    let source_sequence = source_progress
        .first()
        .map(|checkpoint| checkpoint.sequence);
    let result_sequence = store
        .read_result_sequence(&drasi_core::interface::OutputPartition::Component(
            drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
        ))
        .await?;
    let raw_outbox = created
        .outbox_writer
        .as_ref()
        .context("outbox")?
        .read_from(
            &drasi_core::interface::OutputPartition::Component(
                drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
            ),
            0,
        )
        .await?;
    let outbox_sequences: Vec<u64> = raw_outbox.iter().map(|(seq, _)| *seq).collect();
    let mut outbox_names = Vec::new();
    let mut outbox_origins = Vec::new();
    let codec = drasi_computation_plugin_sdk::wire::codec(&[QueryChangeCodec::schema()])?;
    let mut output_scope: Option<ResultNodeProjector> = None;
    for (_seq, data) in &raw_outbox {
        let envelope = codec
            .decode(data)
            .context("decode durable query envelope")?;
        let projection =
            QueryChangeCodec::projection(&envelope).context("durable query projection")?;
        match &output_scope {
            Some(scope) => assert_eq!(scope, projection.projector()),
            None => output_scope = Some(projection.projector().clone()),
        }
        let result = QueryChangeCodec::to_legacy_result(&envelope)
            .context("project the durable query envelope")?;
        let metadata = QueryChangeCodec::result_metadata(&envelope)
            .context("read durable query input origin")?;
        outbox_origins.push(
            metadata
                .input_origin
                .context("durable query output must retain its input origin")?,
        );
        for diff in &result.results {
            if let Some(name) = person_name_from_diff(diff) {
                outbox_names.push(name);
            }
        }
    }
    let live_rows = created
        .live_results_writer
        .as_ref()
        .context("live results")?
        .read_snapshot(&drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"))
        .await?;
    let live_row_count = live_rows.len();
    let mut live_names = Vec::new();
    for (signature, data) in live_rows {
        let scope = output_scope
            .as_ref()
            .context("live rows require a durable output envelope that supplies their scope")?;
        let identity = GraphChangeCodec::element_reference(
            &scope.reference(&ResultNodeProjector::signature_identity(signature))?,
        )?
        .identity()
        .clone();
        let record = Record::try_new(
            &QueryChangeCodec::schema(),
            identity,
            RecordImage::Full,
            bytes::Bytes::from(data),
        )?;
        let row =
            QueryChangeCodec::decode_row_in(scope, &record).context("decode durable live row")?;
        assert_eq!(row.dataset, scope.dataset());
        assert_eq!(row.signature, Some(signature));
        if let Some(name) = row.values.get("name") {
            live_names.push(name.to_string());
        }
    }
    created.set.session_control.begin().await?;
    let graph_has_person = created
        .set
        .element_index
        .get_element(&ElementReference::new(SOURCE_UUID, "p1"))
        .await?
        .is_some();
    created.set.session_control.rollback()?;
    drop(created);
    Ok(DurableObservation {
        source_sequence,
        result_sequence,
        outbox_sequences,
        live_row_count,
        graph_has_person,
        outbox_names,
        live_names,
        outbox_origins,
    })
}

#[derive(Clone)]
struct FixtureOpts {
    query_text: &'static str,
    recovery: RecoveryPolicy,
    fault: Option<Arc<FaultInjector>>,
    include_reaction: bool,
    durable_reaction: bool,
    captured: Arc<RwLock<Vec<u64>>>,
    wal: PathBuf,
}

async fn build_core(
    paths: &Paths,
    opts: FixtureOpts,
) -> Result<(DrasiLib, ApplicationSourceHandle)> {
    let source_config = ApplicationSourceConfig {
        properties: HashMap::new(),
        durability: Some(DurabilityConfig {
            enabled: true,
            max_events: 128,
            capacity_policy: CapacityPolicy::RejectIncoming,
        }),
    };
    let (source, handle) = ApplicationSource::new(
        drasi_core::ComponentId::try_new(SOURCE_UUID).expect("fixture UUID"),
        source_config,
    )?;
    if std::env::var(ATTACH_PROVIDER_ENV).ok().as_deref() == Some("1") {
        source
            .set_bootstrap_provider(Box::new(RecordingSourceBootstrap {
                marker: paths.bootstrap_marker.clone(),
            }))
            .await;
    }
    let wal = Arc::new(RedbWalProvider::new(&opts.wal));
    let mut builder = lib_integration_tests::query_builder()
        .with_id("query-output-atomicity")
        .with_source(
            drasi_core::ComponentName::try_new("people-source").expect("fixture component name"),
            source,
        )
        .with_query(
            Query::cypher(
                drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
            )
            .with_id(drasi_core::ComponentId::try_new(QUERY_UUID)?)
            .query(opts.query_text)
            .from_input_by_name(
                drasi_core::ComponentName::try_new("people-source")
                    .expect("fixture component name"),
            )
            .auto_start(true)
            .enable_bootstrap(std::env::var(BOOTSTRAP_ENV).ok().as_deref() == Some("1"))
            .with_outbox_capacity(32)
            .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
            .with_recovery_policy(opts.recovery)
            .build()?,
        )
        .with_wal_provider(wal);

    let provider: Arc<dyn IndexBackendPlugin> = if let Some(fault) = opts.fault {
        Arc::new(FaultInjectingIndexProvider {
            inner: RocksDbIndexProvider::new(&paths.rocks, false, false),
            fault,
        })
    } else {
        Arc::new(RocksDbIndexProvider::new(&paths.rocks, false, false))
    };
    builder = builder.with_index_provider(
        "rocks",
        Arc::new(index_observation::ObservedIndexProvider::new(
            provider,
            &paths.rocks,
            drasi_core::ComponentId::try_new(QUERY_UUID)?,
        )),
    );

    if opts.durable_reaction {
        let state_store = Arc::new(RedbStateStoreProvider::new(&paths.state)?);
        builder = builder
            .with_state_store_provider(state_store)
            .with_reaction(
                drasi_core::ComponentName::try_new("capturing-reaction")
                    .expect("fixture component name"),
                DurableRecordingReaction::new(paths.journal.clone()),
            );
    } else if opts.include_reaction {
        builder = builder.with_reaction(
            drasi_core::ComponentName::try_new("capturing-reaction")
                .expect("fixture component name"),
            CapturingReaction::new(opts.captured),
        );
    }

    Ok((builder.build().await?, handle))
}

/// Graph input emitting change envelopes without a producer identity, so
/// persistent queries accept it (the built-in application channel declares a
/// volatile producer, which persistent query storage refuses).
struct Feed {
    descriptor: drasi_lib::computation::v1::ComponentDescriptor,
    stream: drasi_lib::computation::v1::StreamId,
    receiver: tokio::sync::mpsc::Receiver<drasi_core::models::SourceChange>,
    sequence: u64,
}

#[async_trait]
impl drasi_lib::computation::v1::ComputationComponent for Feed {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &drasi_lib::computation::v1::ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl drasi_lib::computation::v1::EnvelopeSource for Feed {
    async fn next(&mut self) -> Result<Option<drasi_lib::computation::v1::OutputEnvelope>> {
        let Some(change) = self.receiver.recv().await else {
            return Ok(None);
        };
        self.sequence += 1;
        Ok(Some(drasi_lib::computation::v1::OutputEnvelope {
            execution_context: Default::default(),
            port: drasi_lib::computation::v1::PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_changes(
                std::slice::from_ref(&change),
                self.stream.clone(),
                self.sequence,
                Some(chrono::Utc::now()),
            )?,
        }))
    }
}

/// The happy-path fixture: a [`Feed`] named `people-source` feeding the
/// persistent query, observed by a capturing reaction.
async fn build_feed_core(
    paths: &Paths,
    captured: Arc<RwLock<Vec<u64>>>,
) -> Result<(
    DrasiLib,
    tokio::sync::mpsc::Sender<drasi_core::models::SourceChange>,
)> {
    use drasi_lib::computation::v1::{
        ComponentBatch, ComponentDescriptor, ComponentSemanticKind, Endpoint, PipeRequirements,
        PortDescriptor, PortDirection, PortId, StreamId,
    };
    let id = drasi_core::ComponentId::try_new(SOURCE_UUID)?;
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let port = PortId::try_new("out")?;
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    let feed = Feed {
        descriptor: ComponentDescriptor::try_new(
            id.clone(),
            vec![PortDescriptor::new(
                port.clone(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?
        .with_semantic_kind(ComponentSemanticKind::Source),
        stream: stream.clone(),
        receiver,
        sequence: 0,
    };
    let source = ComponentBatch::builder()
        .source(
            drasi_core::ComponentName::try_new(SOURCE_ID)?,
            Box::new(feed),
        )
        .bind_stream(Endpoint::new(id, port), stream)
        .build()?;
    let core = lib_integration_tests::query_builder()
        .with_id("query-output-atomicity")
        .with_components(source)
        .with_query(
            Query::cypher(drasi_core::ComponentName::try_new(QUERY_ID)?)
                .with_id(drasi_core::ComponentId::try_new(QUERY_UUID)?)
                .query(QUERY_TEXT)
                .from_input_by_name(drasi_core::ComponentName::try_new(SOURCE_ID)?)
                .auto_start(true)
                .enable_bootstrap(false)
                .with_outbox_capacity(32)
                .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build()?,
        )
        .with_index_provider(
            "rocks",
            Arc::new(index_observation::ObservedIndexProvider::new(
                Arc::new(RocksDbIndexProvider::new(&paths.rocks, false, false)),
                &paths.rocks,
                drasi_core::ComponentId::try_new(QUERY_UUID)?,
            )),
        )
        .with_reaction(
            drasi_core::ComponentName::try_new(REACTION_ID)?,
            CapturingReaction::new(captured),
        )
        .build()
        .await?;
    Ok((core, sender))
}

async fn shutdown_and_release(core: DrasiLib, source: ApplicationSourceHandle) -> Result<()> {
    core.shutdown().await?;
    drop(source);
    drop(core);
    Ok(())
}

async fn wait_for_status(core: &DrasiLib, id: &str, expected: ComponentStatus) -> Result<()> {
    let component_id = core
        .component_by_name(&drasi_core::ComponentName::try_new(id)?)?
        .id()
        .clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let graph = core.get_graph().await.expect("graph snapshot");
        if graph.nodes.iter().any(|node| {
            node.id == drasi_lib::computation::v1::GraphEntityId::Component(component_id.clone())
                && node.status == expected
        }) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("component '{id}' did not reach {expected:?}: {graph:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn insert_person(source: &ApplicationSourceHandle, id: &str, name: &str) -> Result<()> {
    let properties = PropertyMapBuilder::new()
        .with_string("personId", id)
        .with_string("name", name)
        .with_bool("active", true)
        .build();
    source
        .send_node_insert(id, vec!["Person"], properties)
        .await
}

async fn wait_for_fault(fault: &FaultInjector) -> Result<()> {
    timeout(Duration::from_secs(8), async {
        loop {
            if fault.fired() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("timed out waiting for injected failure")?;
    Ok(())
}

async fn wait_for_snapshot_seq(core: &DrasiLib, min_seq: u64) -> Result<u64> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let query = core
            .query_manager()
            .get_query_instance_by_name(
                &drasi_core::ComponentName::try_new("people-query")
                    .expect("fixture component name"),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        let snapshot = query.fetch_snapshot().await?;
        if snapshot.as_of_sequence >= min_seq && !snapshot.to_vec().is_empty() {
            return Ok(snapshot.as_of_sequence);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "snapshot did not reach seq {min_seq}; got seq={} rows={:?}",
                snapshot.as_of_sequence,
                snapshot.to_vec()
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn read_journal(path: &Path) -> Result<Vec<JournalRecord>> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("read journal"),
    };
    contents
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).context("parse journal"))
        .collect()
}

fn journal_has_sequence(records: &[JournalRecord], expected: u64) -> bool {
    records.iter().any(|record| match record {
        JournalRecord::Snapshot { sequence, .. } => *sequence == expected,
        JournalRecord::Result { result } => result.sequence == expected,
    })
}

async fn wait_for_journal_sequence(path: &Path, expected: u64) -> Result<Vec<JournalRecord>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let records = read_journal(path)?;
        if journal_has_sequence(&records, expected) {
            return Ok(records);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("journal sequence {expected} not found: {records:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn read_reaction_checkpoint(state: &Path) -> Result<ReactionCheckpoint> {
    let store = RedbStateStoreProvider::new(state)?;
    let bytes = store
        .get(
            &drasi_core::interface::StorePartition::component(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000346")
                    .expect("fixture UUID"),
            ),
            &format!("checkpoint:{QUERY_UUID}"),
        )
        .await?
        .context("durable reaction checkpoint is missing")?;
    bincode::deserialize(&bytes).context("deserialize reaction checkpoint")
}

async fn start_running(core: &DrasiLib) -> Result<()> {
    core.start().await?;
    wait_for_status(core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(core, QUERY_ID, ComponentStatus::Running).await?;
    Ok(())
}

fn assert_output_absent(obs: &DurableObservation, context: &str) {
    assert_eq!(
        obs.result_sequence.unwrap_or(0),
        0,
        "{context}: result sequence must not advance"
    );
    assert!(
        obs.outbox_sequences.is_empty(),
        "{context}: outbox must be empty, got {:?}",
        obs.outbox_sequences
    );
    assert_eq!(
        obs.live_row_count, 0,
        "{context}: live results must be empty"
    );
    assert!(
        !obs.graph_has_person,
        "{context}: rolled-back graph must not contain p1"
    );
    assert!(
        obs.outbox_names.is_empty() && obs.live_names.is_empty(),
        "{context}: output payloads must be empty"
    );
}

async fn run_mid_txn_failure(stage: PersistStage) -> Result<()> {
    if in_recover_child() {
        return Ok(());
    }
    let paths = Paths::new(&format!("{stage:?}"))?;
    spawn_phase_child("fault", &paths, "normal", false, Some(stage), false, false)?;
    let failed: DurableObservation = serde_json::from_slice(
        &std::fs::read(&paths.fault_ready).context("read fault observation")?,
    )
    .context("parse fault observation")?;
    assert!(
        failed.source_sequence.unwrap_or(0) == 0,
        "{stage:?}: source checkpoint must not advance, got {:?}",
        failed.source_sequence
    );
    assert_output_absent(&failed, &format!("{stage:?} after rollback"));

    spawn_phase_child("recover", &paths, "normal", false, None, false, false)?;
    let recovered = read_recover_observation(&paths.ready)?;
    assert_eq!(
        recovered.snapshot_seq, 1,
        "{stage:?}: restart must reprocess the source event"
    );
    assert_eq!(
        recovered.outbox_sequences,
        vec![1],
        "{stage:?}: restart outbox should contain sequence 1"
    );

    let durable = inspect_durable(&paths.rocks).await?;
    assert_eq!(durable.source_sequence, Some(1));
    assert_eq!(durable.result_sequence, Some(1));
    assert_eq!(durable.outbox_sequences, vec![1]);
    assert_eq!(durable.live_row_count, 1);
    assert!(durable.graph_has_person, "{stage:?}: graph must contain p1");
    assert_eq!(durable.outbox_names, vec!["Alice"]);
    assert_eq!(durable.live_names, vec!["Alice"]);
    assert_eq!(
        durable.outbox_origins,
        vec![QueryInputOrigin::Source(drasi_core::ComponentId::try_new(
            SOURCE_UUID
        )?)]
    );
    paths.cleanup();
    Ok(())
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_after_index_before_source_checkpoint_rolls_back() -> Result<()> {
    run_mid_txn_failure(PersistStage::BeforeSourceCheckpoint).await
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn zero_checkpoint_recovery_with_bootstrap_enabled_replays_wal() -> Result<()> {
    if in_recover_child() {
        return Ok(());
    }
    let paths = Paths::new("bootstrap-enabled")?;
    spawn_phase_child(
        "fault",
        &paths,
        "normal",
        false,
        Some(PersistStage::BeforeSourceCheckpoint),
        true,
        false,
    )?;
    let failed: DurableObservation = serde_json::from_slice(
        &std::fs::read(&paths.fault_ready).context("read fault observation")?,
    )
    .context("parse fault observation")?;
    assert_eq!(failed.source_sequence.unwrap_or(0), 0);
    assert_output_absent(&failed, "bootstrap-enabled after rollback");

    spawn_phase_child("recover", &paths, "normal", false, None, true, false)?;
    let recovered = read_recover_observation(&paths.ready)?;
    assert_eq!(
        recovered.snapshot_seq, 1,
        "restart with bootstrap enabled must still replay the rolled-back WAL event"
    );
    paths.cleanup();
    Ok(())
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn completed_empty_bootstrap_restarts_without_rebootstrapping() -> Result<()> {
    if in_recover_child() {
        return Ok(());
    }
    let paths = Paths::new("bootstrap-restart")?;
    spawn_phase_child("bootstrap_idle", &paths, "normal", false, None, true, true)?;
    let first = bootstrap_call_count(&paths.bootstrap_marker)?;
    assert_eq!(first, 1, "first start must invoke bootstrap");
    spawn_phase_child("bootstrap_idle", &paths, "normal", false, None, true, true)?;
    let second = bootstrap_call_count(&paths.bootstrap_marker)?;
    assert_eq!(
        second, 1,
        "durably completed empty bootstrap must resume WAL at zero instead of bootstrapping again, got {second}"
    );
    paths.cleanup();
    Ok(())
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_after_source_checkpoint_before_outbox_rolls_back() -> Result<()> {
    run_mid_txn_failure(PersistStage::BeforeOutboxAppend).await
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_after_outbox_append_before_trim_rolls_back() -> Result<()> {
    run_mid_txn_failure(PersistStage::BeforeOutboxTrim).await
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_after_outbox_before_live_results_rolls_back() -> Result<()> {
    run_mid_txn_failure(PersistStage::BeforeLiveResultsApply).await
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_after_live_results_before_result_sequence_rolls_back() -> Result<()> {
    run_mid_txn_failure(PersistStage::BeforeResultSequence).await
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_after_commit_before_in_memory_update_hydrates_on_restart() -> Result<()> {
    if in_recover_child() {
        return Ok(());
    }
    let paths = Paths::new("after-commit")?;
    spawn_phase_child(
        "fault",
        &paths,
        "normal",
        true,
        Some(PersistStage::AfterCommit),
        false,
        false,
    )?;
    let committed: DurableObservation = serde_json::from_slice(
        &std::fs::read(&paths.fault_ready).context("read fault observation")?,
    )
    .context("parse fault observation")?;
    assert_eq!(committed.source_sequence, Some(1));
    assert_eq!(committed.result_sequence, Some(1));
    assert_eq!(committed.outbox_sequences, vec![1]);
    assert_eq!(committed.live_row_count, 1);
    assert_eq!(committed.outbox_names, vec!["Alice"]);
    assert!(
        !journal_has_sequence(&read_journal(&paths.journal)?, 1),
        "dispatch must not happen after a post-commit failure"
    );

    spawn_phase_child("recover", &paths, "normal", true, None, false, false)?;
    let recovered = read_recover_observation(&paths.ready)?;
    assert_eq!(
        recovered.snapshot_seq, 1,
        "restart must hydrate the committed output"
    );
    let records = read_journal(&paths.journal)?;
    assert!(
        journal_has_sequence(&records, 1),
        "durable reaction must process the missed result after restart"
    );
    let checkpoint = read_reaction_checkpoint(&paths.state).await?;
    assert_eq!(
        checkpoint.sequence, 1,
        "reaction checkpoint must advance only after the snapshot side effect"
    );
    paths.cleanup();
    Ok(())
}

#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn fail_during_process_due_futures_output_persist_rolls_back() -> Result<()> {
    if in_recover_child() {
        return Ok(());
    }
    let paths = Paths::new("due-futures")?;
    spawn_phase_child(
        "fault",
        &paths,
        "future",
        false,
        Some(PersistStage::BeforeOutboxAppend),
        false,
        false,
    )?;
    let failed: DurableObservation = serde_json::from_slice(
        &std::fs::read(&paths.fault_ready).context("read fault observation")?,
    )
    .context("parse fault observation")?;
    assert_eq!(
        failed.source_sequence,
        Some(1),
        "insert checkpoint should commit; futures persist is a later txn"
    );
    assert_eq!(
        failed.result_sequence.unwrap_or(0),
        0,
        "due-futures after rollback: result sequence must not advance"
    );
    assert!(failed.outbox_sequences.is_empty());
    assert_eq!(failed.live_row_count, 0);

    spawn_phase_child("recover", &paths, "future", false, None, false, false)?;
    let recovered = read_recover_observation(&paths.ready)?;
    assert_eq!(
        recovered.snapshot_seq, 1,
        "rolled-back future must be reprocessed"
    );

    let durable = inspect_durable(&paths.rocks).await?;
    assert_eq!(durable.result_sequence, Some(1));
    assert_eq!(durable.outbox_sequences, vec![1]);
    assert_eq!(durable.live_row_count, 1);
    assert_eq!(
        durable.outbox_origins,
        vec![QueryInputOrigin::Scheduled(ElementReference::new(
            SOURCE_UUID,
            "p1"
        ))]
    );
    assert_eq!(durable.outbox_names, vec!["Alice"]);
    paths.cleanup();
    Ok(())
}

#[tokio::test]
async fn happy_path_commits_source_checkpoint_result_sequence_outbox_and_live_rows() -> Result<()> {
    if in_recover_child() {
        return Ok(());
    }
    let paths = Paths::new("happy")?;
    let captured = Arc::new(RwLock::new(Vec::new()));
    {
        let (core, source) = build_feed_core(&paths, captured.clone()).await?;
        start_running(&core).await?;
        wait_for_status(&core, REACTION_ID, ComponentStatus::Running).await?;
        source
            .send(drasi_core::models::SourceChange::Insert {
                element: drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: ElementReference::new(SOURCE_UUID, "p1"),
                        labels: Arc::from([Arc::from("Person")]),
                        effective_from: chrono::Utc::now().timestamp_millis() as u64,
                    },
                    properties: PropertyMapBuilder::new()
                        .with_string("personId", "p1")
                        .with_string("name", "Alice")
                        .with_bool("active", true)
                        .build(),
                },
            })
            .await
            .map_err(|_| anyhow::anyhow!("feed closed"))?;
        let seq = wait_for_snapshot_seq(&core, 1).await?;
        assert_eq!(seq, 1);

        let query = core
            .query_manager()
            .get_query_instance_by_name(
                &drasi_core::ComponentName::try_new("people-query")
                    .expect("fixture component name"),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        let snapshot = query.fetch_snapshot().await?;
        let outbox = query.fetch_outbox(0).await?;
        assert_eq!(snapshot.as_of_sequence, 1);
        assert_eq!(snapshot.to_vec().len(), 1);
        assert!(
            snapshot
                .to_vec()
                .iter()
                .any(|row| row.get("name").and_then(serde_json::Value::as_str) == Some("Alice")),
            "snapshot row must contain Alice"
        );
        assert_eq!(
            outbox
                .results
                .iter()
                .map(|r| r.sequence)
                .collect::<Vec<_>>(),
            vec![1]
        );
        let profiling = outbox
            .results
            .first()
            .and_then(|result| result.profiling.as_ref())
            .expect("staged result must keep query profiling");
        assert!(
            profiling.query_receive_ns.is_some() && profiling.query_core_call_ns.is_some(),
            "pre-commit query timings must survive staging: {profiling:?}"
        );
        assert!(
            profiling.query_core_return_ns.is_some() && profiling.query_send_ns.is_some(),
            "post-commit query timings must be overlaid on the staged result: {profiling:?}"
        );
        core.shutdown().await?;
    }

    let durable = inspect_durable(&paths.rocks).await?;
    assert_eq!(durable.source_sequence, Some(1), "source checkpoint S");
    assert_eq!(durable.result_sequence, Some(1), "result sequence N");
    assert_eq!(durable.outbox_sequences, vec![1], "outbox key N");
    assert_eq!(durable.live_row_count, 1, "live row set at N");

    let sequences = captured.read().await.clone();
    assert!(
        sequences.contains(&1),
        "reaction should receive sequence 1, got {sequences:?}"
    );
    paths.cleanup();
    Ok(())
}

/// Child-process phases for crash recovery. Redb exclusive locks cannot be
/// released in-process, so fault injection and same-WAL restart each run in
/// a child that fully exits (same pattern as the reconstruction suite).
#[tokio::test]
async fn query_output_atomicity_phase() -> Result<()> {
    match std::env::var(PHASE_ENV).ok().as_deref() {
        Some("fault") => run_fault_phase().await,
        Some("recover") => run_recover_phase().await,
        Some("bootstrap_idle") => run_bootstrap_idle_phase().await,
        _ => Ok(()),
    }
}

struct RecordingSourceBootstrap {
    marker: PathBuf,
}

#[async_trait]
impl BootstrapProvider for RecordingSourceBootstrap {
    async fn bootstrap(
        &self,
        _request: BootstrapRequest,
        _context: &SourceBootstrapContext,
        _event_tx: BootstrapEventSender,
        _settings: Option<&drasi_lib::config::SourceSubscriptionSettings>,
    ) -> anyhow::Result<BootstrapResult> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.marker)
            .context("open bootstrap marker")?;
        file.write_all(b"call\n")?;
        file.sync_all()?;
        Ok(BootstrapResult::default())
    }
}

fn bootstrap_call_count(path: &Path) -> Result<usize> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(contents.lines().filter(|line| !line.is_empty()).count()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error).context("read bootstrap marker"),
    }
}

async fn run_bootstrap_idle_phase() -> Result<()> {
    let paths = Paths::from_env()?;
    let (core, source) = build_core(
        &paths,
        FixtureOpts {
            query_text: QUERY_TEXT,
            recovery: RecoveryPolicy::AutoReset,
            fault: None,
            include_reaction: false,
            durable_reaction: false,
            captured: Arc::new(RwLock::new(Vec::new())),
            wal: paths.wal_a.clone(),
        },
    )
    .await?;
    start_running(&core).await?;
    wait_for_status(&core, QUERY_ID, ComponentStatus::Running).await?;
    shutdown_and_release(core, source).await?;
    Ok(())
}

async fn run_fault_phase() -> Result<()> {
    let paths = Paths::from_env()?;
    let stage = PersistStage::parse(&std::env::var(STAGE_ENV).context("stage")?)?;
    let query_text = match std::env::var(QUERY_KIND_ENV).as_deref() {
        Ok("future") => FUTURE_QUERY_TEXT,
        _ => QUERY_TEXT,
    };
    let durable_reaction = std::env::var(DURABLE_ENV).ok().as_deref() == Some("1");
    let fault = FaultInjector::new(stage);
    let (core, source) = build_core(
        &paths,
        FixtureOpts {
            query_text,
            fault: Some(fault.clone()),
            recovery: RecoveryPolicy::Strict,
            include_reaction: false,
            durable_reaction,
            captured: Arc::new(RwLock::new(Vec::new())),
            wal: paths.wal_a.clone(),
        },
    )
    .await?;
    start_running(&core).await?;
    if durable_reaction {
        wait_for_status(&core, REACTION_ID, ComponentStatus::Running).await?;
    }
    fault.arm();
    insert_person(&source, "p1", "Alice").await?;
    wait_for_fault(&fault).await?;
    wait_for_status(&core, QUERY_ID, ComponentStatus::Error).await?;
    shutdown_and_release(core, source).await?;
    let observation = inspect_durable(&paths.rocks).await?;
    std::fs::write(
        &paths.fault_ready,
        serde_json::to_vec(&observation).context("serialize fault observation")?,
    )
    .context("write fault observation")?;
    Ok(())
}

async fn run_recover_phase() -> Result<()> {
    let paths = Paths::from_env()?;
    let query_text = match std::env::var(QUERY_KIND_ENV).as_deref() {
        Ok("future") => FUTURE_QUERY_TEXT,
        _ => QUERY_TEXT,
    };
    let durable_reaction = std::env::var(DURABLE_ENV).ok().as_deref() == Some("1");
    let (core, source) = build_core(
        &paths,
        FixtureOpts {
            query_text,
            fault: None,
            recovery: RecoveryPolicy::Strict,
            include_reaction: false,
            durable_reaction,
            captured: Arc::new(RwLock::new(Vec::new())),
            wal: paths.wal_a.clone(),
        },
    )
    .await?;
    start_running(&core).await?;
    if durable_reaction {
        wait_for_status(&core, REACTION_ID, ComponentStatus::Running).await?;
    }
    let seq = wait_for_snapshot_seq(&core, 1).await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let outbox = query.fetch_outbox(0).await?;
    let observation = RecoverObservation {
        snapshot_seq: seq,
        outbox_sequences: outbox
            .results
            .iter()
            .map(|result| result.sequence)
            .collect(),
    };
    if durable_reaction {
        wait_for_journal_sequence(&paths.journal, 1).await?;
    }
    std::fs::write(
        &paths.ready,
        serde_json::to_vec(&observation).context("serialize recover observation")?,
    )
    .context("write recover observation")?;
    shutdown_and_release(core, source).await?;
    Ok(())
}
