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

//! Full-process reaction recovery conformance.
//!
//! Unlike the in-process suite in `lib/tests/reaction_recovery_e2e.rs`, this
//! test re-executes the current binary as a child (`DRASI_RECOVERY_CONFORMANCE_PHASE`
//! = `seed` then `recover`) so RocksDB/redb state is reconstructed after a real
//! process exit. `run_phase` / `seed_phase` / `recover_phase` implement that
//! handshake. ComputationGraph is the sole runtime. The former
//! `DRASI_TEST_EXECUTION=component` selector is rejected rather than silently
//! relabeled. Every child attests graph ownership and its actual process ID.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::interface::{CreatedIndexes, IndexError};
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::channels::{ComponentStatus, QueryResult, ResultDiff, SubscriptionResponse};
use drasi_lib::queries::{FetchError, OutboxGap};
use drasi_lib::reactions::BootstrapContext;
use drasi_lib::wal::WalProvider;
use drasi_lib::{
    CapacityPolicy, DrasiLib, DurabilityConfig, IndexBackendPlugin, Reaction, ReactionBase,
    ReactionBaseParams, ReactionCheckpoint, ReactionRecoveryPolicy, ReactionRuntimeContext,
    RecoveryPolicy, Source, SourceRuntimeContext, SourceSubscriptionSettings, StateStoreProvider,
    StorageBackendRef,
};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_state_store_redb::RedbStateStoreProvider;
use drasi_wal_redb::RedbWalProvider;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex, Weak,
};
use std::time::Duration;

const PHASE_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_PHASE";
#[allow(dead_code)]
mod index_observation;
const EXECUTION_ENV: &str = "DRASI_TEST_EXECUTION";
const RUNTIME_NAME: &str = "computation";
const ROCKS_PATH_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_ROCKS_PATH";
const STATE_PATH_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_STATE_PATH";
const WAL_PATH_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_WAL_PATH";
const JOURNAL_PATH_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_JOURNAL_PATH";
const READY_PATH_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_READY_PATH";
const INDEX_LOCATION_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_INDEX_LOCATION";
const CRASH_AFTER_EFFECT_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_CRASH_AFTER_EFFECT_SEQ";
const FAIL_EFFECT_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_FAIL_EFFECT_SEQ";
const QUERY_POLICY_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_QUERY_POLICY";
const RESET_HIGH_WATER_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_RESET_HIGH_WATER";
const IDENTITY_CASE_ENV: &str = "DRASI_RECOVERY_CONFORMANCE_IDENTITY_CASE";

const SOURCE_ID: &str = "people-source";
const SOURCE_UUID: &str = "00000000-0000-0000-0000-000000000342";
const INSTANCE_ID: &str = "reaction-recovery-conformance";
const QUERY_ID: &str = "people-query";
const QUERY_UUID: &str = "00000000-0000-0000-0000-000000000344";
const REACTION_ID: &str = "durable-recording-reaction";
const REACTION_UUID: &str = "00000000-0000-0000-0000-000000000343";
const QUERY_TEXT: &str =
    "MATCH (p:Person) RETURN p.personId AS id, p.name AS name, p.active AS active";
const RECONFIGURED_QUERY_TEXT: &str =
    "MATCH (p:Person) RETURN p.personId AS id, p.name AS name, p.active AS active, true AS revision";

fn validate_runtime_selector(value: &str) -> Result<()> {
    match value {
        RUNTIME_NAME => Ok(()),
        "component" => {
            anyhow::bail!("{EXECUTION_ENV}=component selects the removed ComponentGraph runtime")
        }
        other => {
            anyhow::bail!("invalid {EXECUTION_ENV}={other:?}; only computation is supported")
        }
    }
}

fn validate_runtime_environment() -> Result<()> {
    match std::env::var(EXECUTION_ENV) {
        Ok(value) => validate_runtime_selector(&value),
        Err(std::env::VarError::NotPresent) => Ok(()),
        Err(error) => Err(error).context("read test runtime selector"),
    }
}

#[derive(Clone, Debug)]
struct FixturePaths {
    rocks: PathBuf,
    state: PathBuf,
    wal: PathBuf,
    journal: PathBuf,
    ready: PathBuf,
    index_location: PathBuf,
}

impl FixturePaths {
    fn under(root: &Path) -> Self {
        Self {
            rocks: root.join("rocksdb"),
            state: root.join("reaction-state.redb"),
            wal: root.join("source-wal"),
            journal: root.join("reaction-journal.jsonl"),
            ready: root.join("seed-ready.json"),
            index_location: root.join("query-index-location.json"),
        }
    }

    fn from_env() -> Result<Self> {
        Ok(Self {
            rocks: required_path_env(ROCKS_PATH_ENV)?,
            state: required_path_env(STATE_PATH_ENV)?,
            wal: required_path_env(WAL_PATH_ENV)?,
            journal: required_path_env(JOURNAL_PATH_ENV)?,
            ready: required_path_env(READY_PATH_ENV)?,
            index_location: required_path_env(INDEX_LOCATION_ENV)?,
        })
    }

    fn apply_to(&self, command: &mut Command) {
        command
            .env(ROCKS_PATH_ENV, &self.rocks)
            .env(STATE_PATH_ENV, &self.state)
            .env(WAL_PATH_ENV, &self.wal)
            .env(JOURNAL_PATH_ENV, &self.journal)
            .env(READY_PATH_ENV, &self.ready)
            .env(INDEX_LOCATION_ENV, &self.index_location);
    }

    fn runtime_attestation(&self, phase: &str) -> PathBuf {
        self.ready.with_file_name(format!("execution-{phase}.json"))
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct RuntimeAttestation {
    phase: String,
    runtime: String,
    process_id: u32,
}

#[derive(Debug, Deserialize, Serialize)]
struct IndexLocation {
    storage_scope: drasi_core::interface::StorageScope,
    query_id: drasi_core::ComponentId,
    runtime: String,
}

struct ObservedRocksDb {
    inner: RocksDbIndexProvider,
    location: PathBuf,
}

#[async_trait]
impl IndexBackendPlugin for ObservedRocksDb {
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
        let indexes = self
            .inner
            .create_scoped_indexes(storage_scope, query_id)
            .await?;
        if query_id == &drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID") {
            let location = IndexLocation {
                storage_scope: storage_scope.clone(),
                query_id: query_id.clone(),
                runtime: RUNTIME_NAME.to_string(),
            };
            let bytes = serde_json::to_vec(&location).map_err(IndexError::other)?;
            write_synced_file(&self.location, &bytes)
                .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        }
        Ok(indexes)
    }

    fn is_volatile(&self) -> bool {
        self.inner.is_volatile()
    }

    fn durability(&self) -> drasi_core::interface::StorageDurability {
        self.inner.durability()
    }

    fn supports_atomic_query_output(&self) -> bool {
        self.inner.supports_atomic_query_output()
    }
}

fn read_index_location(paths: &FixturePaths) -> Result<IndexLocation> {
    let location: IndexLocation = serde_json::from_slice(
        &std::fs::read(&paths.index_location).context("read observed query index location")?,
    )
    .context("decode observed query index location")?;
    anyhow::ensure!(
        location.query_id == drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID")
            && location.runtime == RUNTIME_NAME,
        "query index location belongs to another query or runtime: {location:?}"
    );
    Ok(location)
}

async fn open_query_indexes(paths: &FixturePaths) -> Result<CreatedIndexes> {
    let location = read_index_location(paths)?;
    RocksDbIndexProvider::new(&paths.rocks, false, false)
        .create_scoped_indexes(&location.storage_scope, &location.query_id)
        .await
        .context("open the runtime's observed query index partition")
}

#[derive(Clone)]
struct SourceSubscription {
    settings: SourceSubscriptionSettings,
    position: Option<Weak<AtomicU64>>,
}

#[derive(Default)]
struct SourceObservations {
    subscriptions: Mutex<Vec<SourceSubscription>>,
}

impl SourceObservations {
    fn subscriptions(&self) -> Vec<SourceSubscription> {
        self.subscriptions
            .lock()
            .expect("source observations")
            .clone()
    }

    fn confirmed_position(&self) -> Option<u64> {
        self.subscriptions()
            .last()
            .and_then(|subscription| subscription.position.as_ref())
            .and_then(Weak::upgrade)
            .map(|position| position.load(Ordering::Acquire))
    }
}

struct ObservedApplication {
    inner: ApplicationSource,
    observations: Arc<SourceObservations>,
}

#[async_trait]
impl Source for ObservedApplication {
    fn id(&self) -> &drasi_core::ComponentId {
        self.inner.id()
    }

    fn type_name(&self) -> &str {
        self.inner.type_name()
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        self.inner.properties()
    }

    fn dispatch_mode(&self) -> drasi_lib::DispatchMode {
        self.inner.dispatch_mode()
    }

    fn supports_replay(&self) -> bool {
        self.inner.supports_replay()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn bind_runtime_context(&self, context: SourceRuntimeContext) {
        self.inner.bind_runtime_context(context).await;
    }

    async fn start(&self) -> Result<()> {
        self.inner.start().await
    }

    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }

    async fn status(&self) -> ComponentStatus {
        self.inner.status().await
    }

    async fn subscribe(
        &self,
        settings: SourceSubscriptionSettings,
    ) -> Result<SubscriptionResponse> {
        let response = self.inner.subscribe(settings.clone()).await?;
        self.observations
            .subscriptions
            .lock()
            .expect("source observations")
            .push(SourceSubscription {
                settings,
                position: response.position_handle.as_ref().map(Arc::downgrade),
            });
        Ok(response)
    }

    async fn remove_position_handle(&self, query_id: &drasi_core::ComponentId) {
        self.inner.remove_position_handle(query_id).await;
    }

    async fn on_subscriptions_complete(&self) {
        self.inner.on_subscriptions_complete().await;
    }
}

fn required_path_env(name: &str) -> Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .with_context(|| format!("missing required environment variable {name}"))
}

fn parse_seq_env(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum JournalRecord {
    Snapshot {
        query_id: drasi_core::ComponentId,
        sequence: u64,
        is_reset: bool,
        rows: Vec<serde_json::Value>,
    },
    Result {
        result: QueryResult,
    },
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SeedReadiness {
    query_sequence: u64,
    reaction_checkpoint: u64,
    outbox_sequences: Vec<u64>,
    journal_sequences: Vec<u64>,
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
        let mut bytes =
            serde_json::to_vec(record).context("serialize side-effect journal entry")?;
        bytes.push(b'\n');

        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .with_context(|| format!("open side-effect journal {}", path.display()))?;
            file.write_all(&bytes)
                .with_context(|| format!("append side-effect journal {}", path.display()))?;
            file.sync_all()
                .with_context(|| format!("sync side-effect journal {}", path.display()))?;
            Ok(())
        })
        .await
        .context("join side-effect journal writer")??;

        Ok(())
    }
}

struct DurableRecordingReaction {
    base: ReactionBase,
    journal: SideEffectJournal,
    recovery_policy: ReactionRecoveryPolicy,
    snapshot_on_fresh: bool,
}

impl DurableRecordingReaction {
    fn new(journal_path: PathBuf, recovery_policy: ReactionRecoveryPolicy) -> Self {
        Self::with_snapshot(journal_path, recovery_policy, true)
    }

    fn trigger(journal_path: PathBuf, recovery_policy: ReactionRecoveryPolicy) -> Self {
        Self::with_snapshot(journal_path, recovery_policy, false)
    }

    fn with_snapshot(
        journal_path: PathBuf,
        recovery_policy: ReactionRecoveryPolicy,
        snapshot_on_fresh: bool,
    ) -> Self {
        let params = ReactionBaseParams::new(
            drasi_core::ComponentId::try_new(REACTION_UUID).expect("fixture UUID"),
            vec![drasi_lib::config::ComponentReference::by_name(
                drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
            )],
        )
        .with_recovery_policy(recovery_policy);
        Self {
            base: ReactionBase::new(params),
            journal: SideEffectJournal::new(journal_path),
            recovery_policy,
            snapshot_on_fresh,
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
        HashMap::from([(
            "journalPath".to_string(),
            serde_json::Value::String(self.journal.path.to_string_lossy().into_owned()),
        )])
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

    async fn start(&self) -> Result<()> {
        self.base
            .set_status(
                ComponentStatus::Starting,
                Some("Starting durable recording reaction".to_string()),
            )
            .await;

        let shutdown = self.base.create_shutdown_channel().await;
        // The host seeds/rebases checkpoints after start. Load them lazily in
        // the standard loop, after bootstrap and its delivery gate complete.
        let initial = HashMap::new();
        let policy = self.base.resolved_recovery_policy(self.recovery_policy);
        let base = self.base.clone_shared();
        let journal = self.journal.clone();
        let crash_after_effect = parse_seq_env(CRASH_AFTER_EFFECT_ENV);
        let fail_effect = parse_seq_env(FAIL_EFFECT_ENV);
        let task = tokio::spawn(async move {
            let result = base
                .run_standard_loop(shutdown, initial, policy, move |result| {
                    let journal = journal.clone();
                    async move {
                        if fail_effect == Some(result.sequence) {
                            anyhow::bail!(
                                "injected side-effect failure for sequence {}",
                                result.sequence
                            );
                        }
                        let record = JournalRecord::Result {
                            result: result.as_ref().clone(),
                        };
                        journal.append(&record).await?;
                        if crash_after_effect == Some(result.sequence) {
                            // Journal is synced. Exit before the helper writes
                            // the durable checkpoint (at-least-once crash window).
                            std::process::exit(0);
                        }
                        Ok(())
                    }
                })
                .await;
            if let Err(error) = result {
                base.set_status(
                    ComponentStatus::Error,
                    Some(format!("Standard loop failed: {error:#}")),
                )
                .await;
            }
        });
        self.base.set_processing_task(task).await;

        self.base
            .set_status(
                ComponentStatus::Running,
                Some("Durable recording reaction started".to_string()),
            )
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
        self.snapshot_on_fresh
    }

    fn default_recovery_policy(&self) -> ReactionRecoveryPolicy {
        self.recovery_policy
    }

    async fn bootstrap(&self, context: BootstrapContext) -> Result<()> {
        let snapshot = context
            .fetch_snapshot()
            .await
            .map_err(|error| anyhow::anyhow!("fetch reaction bootstrap snapshot: {error}"))?;
        let sequence = snapshot.as_of_sequence;
        let config_hash = snapshot.config_hash;
        let rows = snapshot.collect_vec().await;

        self.journal
            .append(&JournalRecord::Snapshot {
                query_id: context.query_id.clone(),
                sequence,
                is_reset: context.is_reset,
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

struct RecoveryFixture {
    core: DrasiLib,
    source: ApplicationSourceHandle,
    state_store: Arc<RedbStateStoreProvider>,
    wal: Arc<RedbWalProvider>,
    source_observations: Arc<SourceObservations>,
}

struct FixtureOpts {
    query_text: &'static str,
    query_policy: RecoveryPolicy,
    include_reaction: bool,
    snapshot_on_fresh: bool,
    reaction_policy: ReactionRecoveryPolicy,
    outbox_capacity: usize,
}

impl Default for FixtureOpts {
    fn default() -> Self {
        Self {
            query_text: QUERY_TEXT,
            query_policy: RecoveryPolicy::Strict,
            include_reaction: true,
            snapshot_on_fresh: true,
            reaction_policy: ReactionRecoveryPolicy::Strict,
            outbox_capacity: 32,
        }
    }
}

async fn build_fixture(paths: &FixturePaths) -> Result<RecoveryFixture> {
    build_fixture_opts(paths, FixtureOpts::default()).await
}

async fn build_fixture_opts(paths: &FixturePaths, opts: FixtureOpts) -> Result<RecoveryFixture> {
    validate_runtime_environment()?;
    std::fs::create_dir_all(&paths.rocks)
        .with_context(|| format!("create RocksDB directory {}", paths.rocks.display()))?;
    std::fs::create_dir_all(&paths.wal)
        .with_context(|| format!("create WAL directory {}", paths.wal.display()))?;
    if let Some(parent) = paths.state.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create fixture directory {}", parent.display()))?;
    }

    let source_config = ApplicationSourceConfig {
        properties: HashMap::new(),
        durability: Some(DurabilityConfig {
            enabled: true,
            max_events: 128,
            capacity_policy: CapacityPolicy::RejectIncoming,
        }),
    };
    let (source, source_handle) = ApplicationSource::new(
        drasi_core::ComponentId::try_new(SOURCE_UUID).expect("fixture UUID"),
        source_config,
    )?;
    let source_observations = Arc::new(SourceObservations::default());
    let source = ObservedApplication {
        inner: source,
        observations: source_observations.clone(),
    };
    let rocks = Arc::new(ObservedRocksDb {
        inner: RocksDbIndexProvider::new(&paths.rocks, false, false),
        location: paths.index_location.clone(),
    });
    let state_store = Arc::new(RedbStateStoreProvider::new(&paths.state)?);
    let wal = Arc::new(RedbWalProvider::new(&paths.wal));

    let mut builder = lib_integration_tests::query_builder()
        .with_id(INSTANCE_ID)
        .with_source(
            drasi_core::ComponentName::try_new(SOURCE_ID).expect("fixture component name"),
            source,
        )
        .with_query(
            drasi_lib::Query::cypher(
                drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
            )
            .with_id(drasi_core::ComponentId::try_new(QUERY_UUID)?)
            .query(opts.query_text)
            .from_input_by_name(
                drasi_core::ComponentName::try_new("people-source")
                    .expect("fixture component name"),
            )
            .auto_start(true)
            .enable_bootstrap(false)
            .with_outbox_capacity(opts.outbox_capacity)
            .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
            .with_recovery_policy(opts.query_policy)
            .build()?,
        )
        .with_index_provider("rocks", rocks)
        .with_state_store_provider(state_store.clone())
        .with_wal_provider(wal.clone());

    if opts.include_reaction {
        let reaction = DurableRecordingReaction::with_snapshot(
            paths.journal.clone(),
            opts.reaction_policy,
            opts.snapshot_on_fresh,
        );
        builder = builder.with_reaction(
            drasi_core::ComponentName::try_new(REACTION_ID).expect("fixture component name"),
            reaction,
        );
    }

    let core = builder.build().await?;
    core.computation_control()
        .context("fixture must construct a computation controller")?;
    core.component_by_name(
        &drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
    )
    .context("fixture query must belong to the computation graph")?;
    let phase = std::env::var(PHASE_ENV).context("fixture requires a child conformance phase")?;
    write_synced_file(
        &paths.runtime_attestation(&phase),
        &serde_json::to_vec(&RuntimeAttestation {
            phase,
            runtime: RUNTIME_NAME.to_string(),
            process_id: std::process::id(),
        })?,
    )?;

    Ok(RecoveryFixture {
        core,
        source: source_handle,
        state_store,
        wal,
        source_observations,
    })
}

async fn insert_person(
    source: &ApplicationSourceHandle,
    id: &str,
    name: &str,
    active: bool,
) -> Result<()> {
    let properties = PropertyMapBuilder::new()
        .with_string("personId", id)
        .with_string("name", name)
        .with_bool("active", active)
        .build();
    source
        .send_node_insert(id, vec!["Person"], properties)
        .await
}

async fn update_person(
    source: &ApplicationSourceHandle,
    id: &str,
    name: &str,
    active: bool,
) -> Result<()> {
    let properties = PropertyMapBuilder::new()
        .with_string("personId", id)
        .with_string("name", name)
        .with_bool("active", active)
        .build();
    source
        .send_node_update(id, vec!["Person"], properties)
        .await
}

async fn wait_for_status(
    core: &DrasiLib,
    component_name: &str,
    expected: ComponentStatus,
) -> Result<()> {
    let component_id = core
        .component_by_name(&drasi_core::ComponentName::try_new(component_name)?)?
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
            anyhow::bail!("component '{component_name}' did not reach {expected:?}: {graph:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn query_instance(core: &DrasiLib) -> Result<Arc<dyn drasi_lib::queries::Query>> {
    core.query_manager()
        .get_query_instance_by_name(
            &drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)
}

async fn read_reaction_checkpoint(
    state_store: &dyn StateStoreProvider,
) -> Result<ReactionCheckpoint> {
    let bytes = state_store
        .get(
            &drasi_core::interface::StorePartition::component(
                drasi_core::ComponentId::try_new(REACTION_UUID).expect("fixture UUID"),
            ),
            &format!("checkpoint:{QUERY_UUID}"),
        )
        .await?
        .context("durable reaction checkpoint is missing")?;
    bincode::deserialize(&bytes).context("deserialize durable reaction checkpoint")
}

fn read_journal(path: &Path) -> Result<Vec<JournalRecord>> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("read side-effect journal {}", path.display()));
        }
    };

    contents
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).context("parse side-effect journal record"))
        .collect()
}

fn journal_sequences(records: &[JournalRecord]) -> Vec<u64> {
    records
        .iter()
        .filter_map(|record| match record {
            JournalRecord::Result { result } => Some(result.sequence),
            JournalRecord::Snapshot { .. } => None,
        })
        .collect()
}

async fn wait_for_journal_sequences(
    path: &Path,
    expected_count: usize,
) -> Result<Vec<JournalRecord>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let records = read_journal(path)?;
        if journal_sequences(&records).len() >= expected_count {
            return Ok(records);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "timed out waiting for {expected_count} journal records, got {}",
                journal_sequences(&records).len()
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn sequence_occurrences(records: &[JournalRecord], sequence: u64) -> usize {
    journal_sequences(records)
        .into_iter()
        .filter(|value| *value == sequence)
        .count()
}

async fn wait_for_journal_sequence_occurrences(
    path: &Path,
    sequence: u64,
    min_count: usize,
) -> Result<Vec<JournalRecord>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let records = read_journal(path)?;
        if sequence_occurrences(&records, sequence) >= min_count {
            return Ok(records);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "timed out waiting for sequence {sequence} to appear {min_count} time(s), got {:?}",
                journal_sequences(&records)
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_checkpoint_sequence(
    state_store: &dyn StateStoreProvider,
    expected: u64,
) -> Result<ReactionCheckpoint> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match read_reaction_checkpoint(state_store).await {
            Ok(checkpoint) if checkpoint.sequence >= expected => return Ok(checkpoint),
            Ok(_) | Err(_) => {}
        }
        if tokio::time::Instant::now() >= deadline {
            let observed = read_reaction_checkpoint(state_store).await.ok();
            anyhow::bail!(
                "timed out waiting for checkpoint sequence {expected}, last={observed:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PersonRow {
    id: String,
    name: String,
    active: bool,
}

impl PersonRow {
    fn from_value(value: &serde_json::Value) -> Result<Self> {
        Ok(Self {
            id: value
                .get("id")
                .and_then(serde_json::Value::as_str)
                .context("result row is missing string field 'id'")?
                .to_string(),
            name: value
                .get("name")
                .and_then(serde_json::Value::as_str)
                .context("result row is missing string field 'name'")?
                .to_string(),
            active: value
                .get("active")
                .and_then(serde_json::Value::as_bool)
                .context("result row is missing boolean field 'active'")?,
        })
    }
}

fn sorted_people(values: &[serde_json::Value]) -> Result<Vec<PersonRow>> {
    let mut people = values
        .iter()
        .map(PersonRow::from_value)
        .collect::<Result<Vec<_>>>()?;
    people.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(people)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Emission {
    sequence: u64,
    diff: DiffObservation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum DiffObservation {
    Add(PersonRow),
    Delete(PersonRow),
    Update {
        before: PersonRow,
        after: PersonRow,
    },
    Aggregation {
        before: Option<PersonRow>,
        after: PersonRow,
    },
}

fn observe_diff(diff: &ResultDiff) -> Result<Option<DiffObservation>> {
    match diff {
        ResultDiff::Add { data, .. } => PersonRow::from_value(data)
            .map(DiffObservation::Add)
            .map(Some)
            .context("parse Add result"),
        ResultDiff::Delete { data, .. } => PersonRow::from_value(data)
            .map(DiffObservation::Delete)
            .map(Some)
            .context("parse Delete result"),
        ResultDiff::Update { before, after, .. } => Ok(Some(DiffObservation::Update {
            before: PersonRow::from_value(before).context("parse Update before row")?,
            after: PersonRow::from_value(after).context("parse Update after row")?,
        })),
        ResultDiff::Aggregation { before, after, .. } => Ok(Some(DiffObservation::Aggregation {
            before: before
                .as_ref()
                .map(PersonRow::from_value)
                .transpose()
                .context("parse Aggregation before row")?,
            after: PersonRow::from_value(after).context("parse Aggregation after row")?,
        })),
        ResultDiff::Noop => Ok(None),
    }
}

fn result_diffs(result: &QueryResult) -> Result<Vec<DiffObservation>> {
    result
        .results
        .iter()
        .map(observe_diff)
        .collect::<Result<Vec<_>>>()
        .map(|diffs| diffs.into_iter().flatten().collect())
}

fn outbox_emissions(results: &[Arc<QueryResult>]) -> Result<Vec<Emission>> {
    let mut emissions = Vec::new();
    for result in results {
        for diff in result_diffs(result)? {
            emissions.push(Emission {
                sequence: result.sequence,
                diff,
            });
        }
    }
    Ok(emissions)
}

fn journal_emissions(records: &[JournalRecord]) -> Result<Vec<Emission>> {
    let mut emissions = Vec::new();
    for record in records {
        if let JournalRecord::Result { result } = record {
            for diff in result_diffs(result)? {
                emissions.push(Emission {
                    sequence: result.sequence,
                    diff,
                });
            }
        }
    }
    Ok(emissions)
}

#[derive(Debug, Eq, PartialEq)]
struct SnapshotObservation {
    sequence: u64,
    people: Vec<PersonRow>,
}

#[derive(Debug, Eq, PartialEq)]
struct RecoveryObservation {
    checkpoint_before_start: u64,
    restart_snapshot: SnapshotObservation,
    restart_outbox: Vec<Emission>,
    restart_outbox_latest: u64,
    journal_after_restart: Vec<Emission>,
    final_snapshot: SnapshotObservation,
    final_outbox: Vec<Emission>,
    final_outbox_latest: u64,
    final_journal: Vec<Emission>,
    final_checkpoint: u64,
}

fn person(id: &str, name: &str, active: bool) -> PersonRow {
    PersonRow {
        id: id.to_string(),
        name: name.to_string(),
        active,
    }
}

fn add_emission(sequence: u64, id: &str, name: &str, active: bool) -> Emission {
    Emission {
        sequence,
        diff: DiffObservation::Add(person(id, name, active)),
    }
}

fn update_emission(
    sequence: u64,
    id: &str,
    old_name: &str,
    old_active: bool,
    new_name: &str,
    new_active: bool,
) -> Emission {
    Emission {
        sequence,
        diff: DiffObservation::Update {
            before: person(id, old_name, old_active),
            after: person(id, new_name, new_active),
        },
    }
}

async fn observe_snapshot(core: &DrasiLib) -> Result<SnapshotObservation> {
    let snapshot = query_instance(core).await?.fetch_snapshot().await?;
    Ok(SnapshotObservation {
        sequence: snapshot.as_of_sequence,
        people: sorted_people(&snapshot.to_vec())?,
    })
}

async fn wait_for_snapshot_row(
    core: &DrasiLib,
    expected: &PersonRow,
) -> Result<SnapshotObservation> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let observation = observe_snapshot(core).await?;
        if observation.people.contains(expected) {
            return Ok(observation);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for snapshot row {expected:?}, last={observation:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Runs in one child process: seed, terminal shutdown, then rebuild and recover
/// over the same files without leaving the process.
async fn terminal_shutdown_reopen_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;
    insert_person(&fixture.source, "p1", "Alice", true).await?;
    wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 1).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 2).await?;
    let snapshot = observe_snapshot(&fixture.core).await?;
    assert_eq!(
        snapshot.people,
        vec![person("p1", "Alice", true), person("p2", "Bob", false)]
    );
    let outbox = query_instance(&fixture.core).await?.fetch_outbox(0).await?;
    assert_eq!(outbox.results.len(), 2);
    let store = Arc::downgrade(&fixture.state_store);
    let wal = Arc::downgrade(&fixture.wal);
    tokio::time::timeout(Duration::from_secs(10), fixture.core.shutdown()).await??;
    fixture.core.shutdown().await?;
    drop(fixture);

    // Reopening all three providers immediately proves teardown, not a delayed
    // process exit or a sleep that happens to let detached tasks release locks.
    assert!(store.upgrade().is_none(), "old state provider is retained");
    assert!(wal.upgrade().is_none(), "old WAL provider is retained");
    let recovered = build_fixture(paths).await?;
    assert_eq!(
        read_reaction_checkpoint(recovered.state_store.as_ref()).await?,
        checkpoint
    );
    recovered.core.start().await?;
    wait_for_status(&recovered.core, REACTION_ID, ComponentStatus::Running).await?;
    assert_eq!(observe_snapshot(&recovered.core).await?, snapshot);
    assert_eq!(
        outbox_emissions(
            &query_instance(&recovered.core)
                .await?
                .fetch_outbox(0)
                .await?
                .results
        )?,
        outbox_emissions(&outbox.results)?
    );
    insert_person(&recovered.source, "p3", "Carol", true).await?;
    assert_eq!(
        wait_for_checkpoint_sequence(recovered.state_store.as_ref(), 3)
            .await?
            .sequence,
        3
    );
    assert_eq!(
        journal_emissions(&read_journal(&paths.journal)?)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
        ]
    );
    recovered.core.shutdown().await?;
    drop(recovered);
    let store = RedbStateStoreProvider::new(&paths.state)?;
    assert_eq!(read_reaction_checkpoint(&store).await?.sequence, 3);
    let partition = drasi_core::interface::StorePartition::named("fixture");
    store.set(&partition, "after-recovery", vec![4]).await?;
    assert_eq!(
        store.get(&partition, "after-recovery").await?,
        Some(vec![4])
    );
    Ok(())
}

async fn seed_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;

    let initial_records = wait_for_journal_sequences(&paths.journal, 2).await?;
    assert_eq!(
        journal_emissions(&initial_records)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
        ],
        "the durable reaction must record the first two side effects in sequence order"
    );

    let initial_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 2).await?;
    assert_eq!(
        initial_checkpoint.sequence, 2,
        "the reaction checkpoint must follow the synced side-effect journal"
    );
    assert_ne!(
        initial_checkpoint.config_hash, 0,
        "the reaction checkpoint must preserve the query configuration hash"
    );

    fixture
        .core
        .stop_reaction_by_name(
            &drasi_core::ComponentName::try_new("durable-recording-reaction")
                .expect("fixture component name"),
        )
        .await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Stopped).await?;

    insert_person(&fixture.source, "p3", "Carol", true).await?;

    let query = query_instance(&fixture.core).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let persisted_snapshot = loop {
        let snapshot = query.fetch_snapshot().await?;
        if snapshot.as_of_sequence == 3 && snapshot.len() == 3 {
            break snapshot;
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "timed out waiting for seed snapshot sequence 3 with 3 rows, got sequence {} len {}",
                snapshot.as_of_sequence,
                snapshot.len()
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(
        SnapshotObservation {
            sequence: persisted_snapshot.as_of_sequence,
            people: sorted_people(&persisted_snapshot.to_vec())?,
        },
        SnapshotObservation {
            sequence: 3,
            people: vec![
                person("p1", "Alice", true),
                person("p2", "Bob", false),
                person("p3", "Carol", true),
            ],
        },
        "the query snapshot must include the result produced while the reaction is unavailable"
    );

    let persisted_outbox = query.fetch_outbox(0).await?;
    assert_eq!(
        outbox_emissions(&persisted_outbox.results)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
        ],
        "the query outbox must retain every emission before the crash"
    );
    assert_eq!(persisted_outbox.latest_sequence, 3);

    let stopped_records = read_journal(&paths.journal)?;
    assert_eq!(
        journal_emissions(&stopped_records)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
        ],
        "the unavailable reaction must not observe p3 before reconstruction"
    );

    fixture.state_store.sync().await?;
    let index_location = read_index_location(paths)?;
    let database_path = RocksDbIndexProvider::new(&paths.rocks, false, false)
        .database_path(&index_location.storage_scope, &index_location.query_id);
    assert!(
        database_path.join("CURRENT").exists(),
        "RocksDB manifest is missing from {}",
        database_path.display()
    );
    assert!(paths.wal.join(format!("{SOURCE_UUID}.redb")).exists());
    assert!(paths.state.exists());
    assert!(paths.journal.exists());

    let readiness = SeedReadiness {
        query_sequence: persisted_outbox.latest_sequence,
        reaction_checkpoint: initial_checkpoint.sequence,
        outbox_sequences: persisted_outbox
            .results
            .iter()
            .map(|result| result.sequence)
            .collect(),
        journal_sequences: journal_sequences(&stopped_records),
    };
    write_synced_file(&paths.ready, &serde_json::to_vec(&readiness)?)?;

    std::process::exit(0);
}

async fn recover_phase(paths: &FixturePaths) -> Result<()> {
    anyhow::ensure!(
        paths.ready.exists(),
        "seed phase did not publish its durability marker"
    );

    let fixture = build_fixture(paths).await?;
    let checkpoint_before_start = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let restart_snapshot = observe_snapshot(&fixture.core).await?;
    let query = query_instance(&fixture.core).await?;
    let restart_outbox_response = query.fetch_outbox(0).await?;
    let restart_outbox = outbox_emissions(&restart_outbox_response.results)?;

    let journal_after_restart = wait_for_journal_sequences(&paths.journal, 3).await?;
    let journal_after_restart = journal_emissions(&journal_after_restart)?;

    update_person(&fixture.source, "p1", "Alicia", false).await?;
    let updated_p1 = person("p1", "Alicia", false);
    let final_snapshot = wait_for_snapshot_row(&fixture.core, &updated_p1).await?;
    let final_outbox_response = query.fetch_outbox(0).await?;
    let final_outbox = outbox_emissions(&final_outbox_response.results)?;
    let final_journal = wait_for_journal_sequences(&paths.journal, 4).await?;
    let final_journal = journal_emissions(&final_journal)?;

    let final_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 4).await?;
    fixture.state_store.sync().await?;

    let observed = RecoveryObservation {
        checkpoint_before_start: checkpoint_before_start.sequence,
        restart_snapshot,
        restart_outbox,
        restart_outbox_latest: restart_outbox_response.latest_sequence,
        journal_after_restart,
        final_snapshot,
        final_outbox,
        final_outbox_latest: final_outbox_response.latest_sequence,
        final_journal,
        final_checkpoint: final_checkpoint.sequence,
    };
    let expected = RecoveryObservation {
        checkpoint_before_start: 2,
        restart_snapshot: SnapshotObservation {
            sequence: 3,
            people: vec![
                person("p1", "Alice", true),
                person("p2", "Bob", false),
                person("p3", "Carol", true),
            ],
        },
        restart_outbox: vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
        ],
        restart_outbox_latest: 3,
        journal_after_restart: vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
        ],
        final_snapshot: SnapshotObservation {
            sequence: 4,
            people: vec![
                person("p1", "Alicia", false),
                person("p2", "Bob", false),
                person("p3", "Carol", true),
            ],
        },
        final_outbox: vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
            update_emission(4, "p1", "Alice", true, "Alicia", false),
        ],
        final_outbox_latest: 4,
        final_journal: vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
            update_emission(4, "p1", "Alice", true, "Alicia", false),
        ],
        final_checkpoint: 4,
    };

    fixture.core.shutdown().await?;
    assert_eq!(
        observed, expected,
        "fresh-process reconstruction must restore the complete snapshot and outbox, replay the unavailable result, and continue result sequences monotonically"
    );
    Ok(())
}

async fn seed_hwm_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    insert_person(&fixture.source, "p3", "Carol", true).await?;
    insert_person(&fixture.source, "p4", "Dave", false).await?;

    let records = wait_for_journal_sequences(&paths.journal, 4).await?;
    assert_eq!(
        journal_emissions(&records)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
            add_emission(4, "p4", "Dave", false),
        ]
    );
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 4).await?;
    assert_eq!(checkpoint.sequence, 4);

    let snapshot = wait_for_snapshot_row(&fixture.core, &person("p4", "Dave", false)).await?;
    assert_eq!(snapshot.sequence, 4);
    assert_eq!(
        snapshot.people,
        vec![
            person("p1", "Alice", true),
            person("p2", "Bob", false),
            person("p3", "Carol", true),
            person("p4", "Dave", false),
        ]
    );

    let query = query_instance(&fixture.core).await?;
    let outbox = query.fetch_outbox(0).await?;
    assert_eq!(
        outbox
            .results
            .iter()
            .map(|r| r.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(outbox.latest_sequence, 4);

    let readiness = SeedReadiness {
        query_sequence: 4,
        reaction_checkpoint: 4,
        outbox_sequences: vec![1, 2, 3, 4],
        journal_sequences: journal_sequences(&records),
    };
    write_synced_file(&paths.ready, &serde_json::to_vec(&readiness)?)?;
    std::process::exit(0);
}

async fn recover_hwm_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let restart_snapshot = observe_snapshot(&fixture.core).await?;
    assert_eq!(
        restart_snapshot,
        SnapshotObservation {
            sequence: 4,
            people: vec![
                person("p1", "Alice", true),
                person("p2", "Bob", false),
                person("p3", "Carol", true),
                person("p4", "Dave", false),
            ],
        },
        "snapshot after restart must match the pre-crash snapshot before any new event"
    );

    let query = query_instance(&fixture.core).await?;
    let restart_outbox = query.fetch_outbox(0).await?;
    let restart_sequences: Vec<u64> = restart_outbox
        .results
        .iter()
        .map(|result| result.sequence)
        .collect();
    assert_eq!(restart_sequences, vec![1, 2, 3, 4]);
    assert_eq!(restart_outbox.latest_sequence, 4);

    update_person(&fixture.source, "p1", "Alicia", false).await?;
    let final_snapshot =
        wait_for_snapshot_row(&fixture.core, &person("p1", "Alicia", false)).await?;
    assert_eq!(final_snapshot.sequence, 5);

    let final_outbox = query.fetch_outbox(0).await?;
    let final_sequences: Vec<u64> = final_outbox
        .results
        .iter()
        .map(|result| result.sequence)
        .collect();
    assert_eq!(
        final_sequences,
        vec![1, 2, 3, 4, 5],
        "outbox keys 1..=4 must be preserved; the new result is sequence 5"
    );
    assert_eq!(final_outbox.latest_sequence, 5);

    fixture.core.shutdown().await?;
    Ok(())
}

async fn recover_strict_fail_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    // DrasiLib::start() still returns Ok when a query fails; the query is left in Error.
    let _ = fixture.core.start().await;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Error).await?;

    let query_info = fixture
        .core
        .get_query_info_by_name(
            &drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
        )
        .await?;
    let message = query_info.error_message.clone().unwrap_or_default();
    let _ = fixture.core.shutdown().await;
    anyhow::ensure!(
        message.contains("durable output is inconsistent")
            || message.contains("inconsistent durable query output")
            || message.contains("outbox high-water")
            || message.contains("failed to deserialize durable outbox"),
        "query Error message did not describe durable output inconsistency: {message}"
    );
    Ok(())
}

async fn recover_autoreset_phase(paths: &FixturePaths) -> Result<()> {
    let retained_high_water: u64 = std::env::var(RESET_HIGH_WATER_ENV)
        .context("missing expected reset high-water mark")?
        .parse()
        .context("invalid expected reset high-water mark")?;
    let reset_sequence = retained_high_water;
    let fixture = build_fixture_opts(
        paths,
        FixtureOpts {
            query_policy: RecoveryPolicy::AutoReset,
            include_reaction: false,
            ..Default::default()
        },
    )
    .await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;

    let wiped = observe_snapshot(&fixture.core).await?;
    assert_eq!(
        wiped.sequence, reset_sequence,
        "AutoReset must clear rows while preserving the prior sequence high-water"
    );
    assert!(
        wiped.people.is_empty(),
        "AutoReset must wipe live rows and graph indexes; leftover seed rows would mean output-only wipe left ResultIndex populated. got {:?}",
        wiped.people
    );

    let query = query_instance(&fixture.core).await?;
    if reset_sequence > 0 {
        assert_outbox_gap(&fixture.core, 0, reset_sequence, reset_sequence).await?;
    }
    let outbox = query.fetch_outbox(reset_sequence).await?;
    assert!(
        outbox.results.is_empty(),
        "AutoReset must wipe the outbox; got sequences {:?}",
        outbox
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>()
    );
    assert_eq!(outbox.latest_sequence, reset_sequence);
    assert!(query.fetch_snapshot().await?.output_generation > 0);

    insert_person(&fixture.source, "p5", "Eve", true).await?;
    let after = wait_for_snapshot_row(&fixture.core, &person("p5", "Eve", true)).await?;
    assert_eq!(
        after.sequence,
        reset_sequence + 1,
        "the first result after AutoReset must follow the reset sequence baseline"
    );

    let final_outbox = query.fetch_outbox(reset_sequence).await?;
    assert_eq!(
        final_outbox
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>(),
        vec![reset_sequence + 1]
    );

    fixture.core.shutdown().await?;
    Ok(())
}

async fn append_outbox_ahead(paths: &FixturePaths) -> Result<()> {
    let created = open_query_indexes(paths).await?;
    let writer = created
        .outbox_writer
        .as_ref()
        .context("RocksDB outbox writer missing")?;
    writer
        .append(
            &drasi_core::interface::OutputPartition::Component(
                drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
            ),
            99,
            b"corrupt-outbox-payload",
        )
        .await
        .context("append outbox entry ahead of stored result sequence")?;
    drop(created);
    Ok(())
}

async fn overwrite_outbox_with_garbage(paths: &FixturePaths, sequence: u64) -> Result<()> {
    let created = open_query_indexes(paths).await?;
    let writer = created
        .outbox_writer
        .as_ref()
        .context("RocksDB outbox writer missing")?;
    writer
        .append(
            &drasi_core::interface::OutputPartition::Component(
                drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
            ),
            sequence,
            b"corrupt-outbox-payload",
        )
        .await
        .with_context(|| format!("overwrite outbox sequence {sequence} with garbage"))?;
    drop(created);
    Ok(())
}

const OVERFLOW_OUTBOX_CAPACITY: usize = 2;
const OVERFLOW_CHECKPOINT: u64 = 1;
const OVERFLOW_EARLIEST: u64 = 5;
const OVERFLOW_HWM: u64 = 6;

fn overflow_people() -> Vec<PersonRow> {
    vec![
        person("p1", "Alice", true),
        person("p2", "Bob", false),
        person("p3", "Carol", true),
        person("p4", "Dave", false),
        person("p5", "Eve", true),
        person("p6", "Frank", false),
    ]
}

fn overflow_snapshot() -> SnapshotObservation {
    SnapshotObservation {
        sequence: OVERFLOW_HWM,
        people: overflow_people(),
    }
}

fn overflow_fixture_opts(
    reaction_policy: ReactionRecoveryPolicy,
    snapshot_on_fresh: bool,
) -> FixtureOpts {
    FixtureOpts {
        reaction_policy,
        snapshot_on_fresh,
        outbox_capacity: OVERFLOW_OUTBOX_CAPACITY,
        ..Default::default()
    }
}

async fn durable_outbox_sequences(paths: &FixturePaths) -> Result<Vec<u64>> {
    let created = open_query_indexes(paths).await?;
    let writer = created
        .outbox_writer
        .as_ref()
        .context("RocksDB outbox writer missing")?;
    let entries = writer
        .read_from(
            &drasi_core::interface::OutputPartition::Component(
                drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
            ),
            0,
        )
        .await
        .context("read durable outbox after restart")?;
    Ok(entries.into_iter().map(|(sequence, _)| sequence).collect())
}

async fn wait_for_query_sequence(core: &DrasiLib, expected: u64) -> Result<SnapshotObservation> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let observation = observe_snapshot(core).await?;
        if observation.sequence >= expected {
            return Ok(observation);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for query sequence {expected}, last={observation:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn assert_outbox_gap(
    core: &DrasiLib,
    requested: u64,
    earliest_available: u64,
    latest_sequence: u64,
) -> Result<()> {
    let query = query_instance(core).await?;
    match query.fetch_outbox(requested).await {
        Err(FetchError::OutboxGap(OutboxGap {
            requested: got_requested,
            earliest_available: got_earliest,
            latest_sequence: got_latest,
            ..
        })) => {
            anyhow::ensure!(
                got_requested == requested
                    && got_earliest == earliest_available
                    && got_latest == latest_sequence,
                "OutboxGap mismatch: expected requested={requested} earliest={earliest_available} latest={latest_sequence}, got requested={got_requested} earliest={got_earliest} latest={got_latest}"
            );
            Ok(())
        }
        Ok(response) => anyhow::bail!(
            "expected OutboxGap after {requested}, got sequences {:?}",
            response
                .results
                .iter()
                .map(|result| result.sequence)
                .collect::<Vec<_>>()
        ),
        Err(error) => Err(anyhow::anyhow!("fetch_outbox({requested}) failed: {error}")),
    }
}

async fn seed_overflow_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture_opts(
        paths,
        overflow_fixture_opts(ReactionRecoveryPolicy::Strict, false),
    )
    .await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    let initial_records = wait_for_journal_sequences(&paths.journal, 1).await?;
    assert_eq!(
        journal_emissions(&initial_records)?,
        vec![add_emission(1, "p1", "Alice", true)]
    );
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 1).await?;
    assert_eq!(checkpoint.sequence, OVERFLOW_CHECKPOINT);

    fixture
        .core
        .stop_reaction_by_name(
            &drasi_core::ComponentName::try_new("durable-recording-reaction")
                .expect("fixture component name"),
        )
        .await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Stopped).await?;

    insert_person(&fixture.source, "p2", "Bob", false).await?;
    insert_person(&fixture.source, "p3", "Carol", true).await?;
    insert_person(&fixture.source, "p4", "Dave", false).await?;
    insert_person(&fixture.source, "p5", "Eve", true).await?;
    insert_person(&fixture.source, "p6", "Frank", false).await?;
    let seeded = wait_for_query_sequence(&fixture.core, OVERFLOW_HWM).await?;
    assert_eq!(
        seeded,
        overflow_snapshot(),
        "seed snapshot must retain all six people before the process exits"
    );

    assert_outbox_gap(
        &fixture.core,
        OVERFLOW_CHECKPOINT,
        OVERFLOW_EARLIEST,
        OVERFLOW_HWM,
    )
    .await?;

    let query = query_instance(&fixture.core).await?;
    let retained = query.fetch_outbox(OVERFLOW_EARLIEST - 1).await?;
    assert_eq!(
        retained
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>(),
        vec![OVERFLOW_EARLIEST, OVERFLOW_HWM]
    );
    assert_eq!(retained.latest_sequence, OVERFLOW_HWM);
    assert_eq!(retained.results.len(), OVERFLOW_OUTBOX_CAPACITY);

    let stopped_records = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&stopped_records),
        vec![1],
        "the stopped reaction must not observe overflow results before reconstruction"
    );

    fixture.state_store.sync().await?;
    let readiness = SeedReadiness {
        query_sequence: OVERFLOW_HWM,
        reaction_checkpoint: OVERFLOW_CHECKPOINT,
        outbox_sequences: vec![OVERFLOW_EARLIEST, OVERFLOW_HWM],
        journal_sequences: journal_sequences(&stopped_records),
    };
    write_synced_file(&paths.ready, &serde_json::to_vec(&readiness)?)?;
    std::process::exit(0);
}

async fn assert_overflow_ring_after_hydrate(core: &DrasiLib) -> Result<()> {
    wait_for_status(core, QUERY_ID, ComponentStatus::Running).await?;
    let snapshot = wait_for_query_sequence(core, OVERFLOW_HWM).await?;
    assert_eq!(
        snapshot,
        overflow_snapshot(),
        "hydrate must restore all six people, not a truncated live set"
    );
    assert_outbox_gap(core, OVERFLOW_CHECKPOINT, OVERFLOW_EARLIEST, OVERFLOW_HWM).await?;
    let query = query_instance(core).await?;
    let retained = query.fetch_outbox(OVERFLOW_EARLIEST - 1).await?;
    assert_eq!(
        retained
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>(),
        vec![OVERFLOW_EARLIEST, OVERFLOW_HWM]
    );
    assert_eq!(retained.latest_sequence, OVERFLOW_HWM);
    Ok(())
}

async fn assert_durable_overflow_ring(paths: &FixturePaths) -> Result<()> {
    let sequences = durable_outbox_sequences(paths).await?;
    anyhow::ensure!(
        sequences.len() <= OVERFLOW_OUTBOX_CAPACITY,
        "durable outbox exceeded capacity after restart: {sequences:?}"
    );
    anyhow::ensure!(
        sequences == vec![OVERFLOW_EARLIEST, OVERFLOW_HWM],
        "durable outbox must match the in-memory ring after restart, got {sequences:?}"
    );
    Ok(())
}

async fn recover_overflow_strict_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture_opts(
        paths,
        overflow_fixture_opts(ReactionRecoveryPolicy::Strict, false),
    )
    .await?;
    let _ = fixture.core.start().await;
    assert_overflow_ring_after_hydrate(&fixture.core).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Error).await?;

    let historical = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&historical),
        vec![1],
        "Strict must not replay the missing overflow range"
    );

    fixture.core.shutdown().await?;
    Ok(())
}

async fn recover_overflow_autoreset_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture_opts(
        paths,
        overflow_fixture_opts(ReactionRecoveryPolicy::AutoReset, true),
    )
    .await?;
    fixture.core.start().await?;
    assert_overflow_ring_after_hydrate(&fixture.core).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let checkpoint =
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), OVERFLOW_HWM).await?;
    assert_eq!(checkpoint.sequence, OVERFLOW_HWM);
    assert_ne!(checkpoint.config_hash, 0);

    let snapshot = observe_snapshot(&fixture.core).await?;
    assert_eq!(snapshot, overflow_snapshot());

    let records = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&records),
        vec![1],
        "AutoReset must not replay C+1..E-1 as live side effects; got {:?}",
        journal_sequences(&records)
    );
    let applied: Vec<&JournalRecord> = records
        .iter()
        .filter(|record| matches!(record, JournalRecord::Snapshot { sequence, .. } if *sequence == OVERFLOW_HWM))
        .collect();
    anyhow::ensure!(
        !applied.is_empty(),
        "AutoReset must apply a snapshot at HWM"
    );
    for record in applied {
        if let JournalRecord::Snapshot { rows, .. } = record {
            assert_eq!(
                sorted_people(rows)?,
                overflow_people(),
                "AutoReset snapshot side effect must include all six people"
            );
        }
    }
    let snapshot_seqs: Vec<u64> = records
        .iter()
        .filter_map(|record| match record {
            JournalRecord::Snapshot { sequence, .. } => Some(*sequence),
            JournalRecord::Result { .. } => None,
        })
        .collect();
    anyhow::ensure!(
        !snapshot_seqs
            .iter()
            .any(|sequence| (OVERFLOW_CHECKPOINT + 1..OVERFLOW_EARLIEST).contains(sequence)),
        "AutoReset must not snapshot-apply the missing range, got {snapshot_seqs:?}"
    );

    fixture.core.shutdown().await?;
    Ok(())
}

async fn recover_overflow_autoskip_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture_opts(
        paths,
        overflow_fixture_opts(ReactionRecoveryPolicy::AutoSkipGap, false),
    )
    .await?;
    fixture.core.start().await?;
    assert_overflow_ring_after_hydrate(&fixture.core).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let checkpoint =
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), OVERFLOW_HWM).await?;
    assert_eq!(checkpoint.sequence, OVERFLOW_HWM);

    tokio::time::sleep(Duration::from_millis(250)).await;
    let historical = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&historical),
        vec![1],
        "AutoSkipGap must not replay the missing overflow range; got {:?}",
        journal_sequences(&historical)
    );
    let snapshots: Vec<u64> = historical
        .iter()
        .filter_map(|record| match record {
            JournalRecord::Snapshot { sequence, .. } => Some(*sequence),
            JournalRecord::Result { .. } => None,
        })
        .collect();
    anyhow::ensure!(
        !snapshots.contains(&OVERFLOW_HWM),
        "AutoSkipGap must not snapshot-apply at HWM, got {snapshots:?}"
    );

    fixture.core.shutdown().await?;
    Ok(())
}

fn write_synced_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut file =
        File::create(path).with_context(|| format!("create synced file {}", path.display()))?;
    file.write_all(contents)
        .with_context(|| format!("write synced file {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("sync file {}", path.display()))?;
    Ok(())
}

fn read_seed_readiness(path: &Path) -> Result<SeedReadiness> {
    let bytes =
        std::fs::read(path).with_context(|| format!("read seed readiness {}", path.display()))?;
    serde_json::from_slice(&bytes)
        .with_context(|| format!("parse seed readiness {}", path.display()))
}

fn remove_test_root(root: &Path) {
    if let Err(error) = std::fs::remove_dir_all(root) {
        eprintln!("failed to clean up test root {}: {error}", root.display());
    }
}

fn test_root() -> Result<PathBuf> {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("lib-integration-tests must have a repository parent")?
        .to_path_buf();
    let parent = repository
        .join("target")
        .join("reaction-recovery-conformance");
    std::fs::create_dir_all(&parent)
        .with_context(|| format!("create test root parent {}", parent.display()))?;
    let dir = tempfile::Builder::new()
        .prefix("rrc-")
        .tempdir_in(&parent)
        .context("allocate unique test root")?;
    Ok(dir.keep())
}

fn run_phase(phase: &str, paths: &FixturePaths) -> Result<Output> {
    run_phase_with_env(phase, paths, &[])
}

fn run_phase_with_env(
    phase: &str,
    paths: &FixturePaths,
    extra_env: &[(&str, &str)],
) -> Result<Output> {
    validate_runtime_environment()?;
    let executable = std::env::current_exe().context("resolve current test executable")?;
    let mut command = Command::new(executable);
    command
        .arg("--exact")
        .arg("reaction_recovery_conformance_phase")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env_remove(CRASH_AFTER_EFFECT_ENV)
        .env_remove(FAIL_EFFECT_ENV)
        .env_remove(QUERY_POLICY_ENV)
        .env_remove(IDENTITY_CASE_ENV)
        .env(PHASE_ENV, phase)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    paths.apply_to(&mut command);
    for (key, value) in extra_env {
        anyhow::ensure!(
            *key != EXECUTION_ENV,
            "phase overrides must not change the runtime selector"
        );
        command.env(key, value);
    }
    command.env(EXECUTION_ENV, RUNTIME_NAME);
    let child = command.spawn().context("spawn conformance phase child")?;
    let process_id = child.id();
    let output = child
        .wait_with_output()
        .context("wait for conformance phase child")?;
    if output.status.success() {
        let observed: RuntimeAttestation = serde_json::from_slice(
            &std::fs::read(paths.runtime_attestation(phase))
                .with_context(|| format!("child {phase} omitted runtime attestation"))?,
        )
        .context("decode child runtime attestation")?;
        anyhow::ensure!(
            observed.phase == phase
                && observed.runtime == RUNTIME_NAME
                && observed.process_id == process_id
                && observed.process_id != std::process::id(),
            "child did not execute ComputationGraph in its own process: {observed:?}"
        );
    }
    Ok(output)
}

fn child_failure(phase: &str, output: &Output) -> String {
    format!(
        "{phase} child failed with {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Seed durable state in one child process, then recover it in a second child.
#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_full_process_reconstruction() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed", &seed);
        remove_test_root(&root);
        anyhow::bail!(message);
    }
    let readiness = match read_seed_readiness(&paths.ready) {
        Ok(readiness) => readiness,
        Err(error) => {
            remove_test_root(&root);
            return Err(error);
        }
    };
    let expected_readiness = SeedReadiness {
        query_sequence: 3,
        reaction_checkpoint: 2,
        outbox_sequences: vec![1, 2, 3],
        journal_sequences: vec![1, 2],
    };
    if readiness != expected_readiness {
        remove_test_root(&root);
        anyhow::bail!(
            "seed child durability observation did not match: expected {expected_readiness:?}, got {readiness:?}"
        );
    }

    let recover = run_phase("recover", &paths)?;
    let failure = (!recover.status.success()).then(|| child_failure("recover", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Err(error) = &cleanup {
        eprintln!("failed to clean up test root {}: {error}", root.display());
    }
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

/// Terminal shutdown must release every durable provider (RocksDB index, redb
/// state store, redb WAL) so one process can rebuild the same topology over the
/// same files immediately and recover it without replaying side effects.
#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn terminal_shutdown_recovers_durable_topology_in_same_process() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);
    let output = run_phase("terminal_shutdown_reopen", &paths)?;
    let failure =
        (!output.status.success()).then(|| child_failure("terminal_shutdown_reopen", &output));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_sequence_hwm_and_snapshot_parity() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed_hwm", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed_hwm", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    let recover = run_phase("recover_hwm", &paths)?;
    let failure = (!recover.status.success()).then(|| child_failure("recover_hwm", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_corrupt_output_strict_fails_start() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    if let Err(error) = append_outbox_ahead(&paths).await {
        let _ = std::fs::remove_dir_all(&root);
        return Err(error);
    }

    let recover = run_phase("recover_strict_fail", &paths)?;
    let failure =
        (!recover.status.success()).then(|| child_failure("recover_strict_fail", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_corrupt_output_autoreset_wipes() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    if let Err(error) = append_outbox_ahead(&paths).await {
        let _ = std::fs::remove_dir_all(&root);
        return Err(error);
    }

    let recover = run_phase_with_env("recover_autoreset", &paths, &[(RESET_HIGH_WATER_ENV, "99")])?;
    let failure = (!recover.status.success()).then(|| child_failure("recover_autoreset", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

async fn seed_trigger_fresh_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture_opts(
        paths,
        FixtureOpts {
            include_reaction: false,
            ..Default::default()
        },
    )
    .await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    let snapshot = wait_for_snapshot_row(&fixture.core, &person("p2", "Bob", false)).await?;
    assert_eq!(
        snapshot.sequence, 2,
        "seed query must reach sequence 2 before the process exits"
    );

    let query = query_instance(&fixture.core).await?;
    let outbox = query.fetch_outbox(0).await?;
    assert_eq!(
        outbox
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2],
        "seed outbox must retain sequences 1..=2 for the reconstructed process"
    );
    assert_eq!(outbox.latest_sequence, 2);

    fixture.state_store.sync().await?;
    let index_location = read_index_location(paths)?;
    let database_path = RocksDbIndexProvider::new(&paths.rocks, false, false)
        .database_path(&index_location.storage_scope, &index_location.query_id);
    assert!(
        database_path.join("CURRENT").exists(),
        "RocksDB manifest is missing from {}",
        database_path.display()
    );

    let readiness = SeedReadiness {
        query_sequence: outbox.latest_sequence,
        reaction_checkpoint: 0,
        outbox_sequences: outbox
            .results
            .iter()
            .map(|result| result.sequence)
            .collect(),
        journal_sequences: Vec::new(),
    };
    write_synced_file(&paths.ready, &serde_json::to_vec(&readiness)?)?;

    std::process::exit(0);
}

async fn recover_trigger_fresh_phase(paths: &FixturePaths) -> Result<()> {
    anyhow::ensure!(
        paths.ready.exists(),
        "seed_trigger_fresh phase did not publish its durability marker"
    );

    let fixture = build_fixture_opts(
        paths,
        FixtureOpts {
            include_reaction: true,
            snapshot_on_fresh: false,
            ..Default::default()
        },
    )
    .await?;

    let checkpoint_before_start = fixture
        .state_store
        .get(
            &drasi_core::interface::StorePartition::component(
                drasi_core::ComponentId::try_new(REACTION_UUID).expect("fixture UUID"),
            ),
            &format!("checkpoint:{QUERY_UUID}"),
        )
        .await?;
    anyhow::ensure!(
        checkpoint_before_start.is_none(),
        "reconstructed trigger must start with no checkpoint"
    );

    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let startup_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 2).await?;
    assert_eq!(
        startup_checkpoint.sequence, 2,
        "fresh trigger must checkpoint at the reconstructed query head, not replay 1..=N"
    );

    // History replay is synchronous in handle_fresh_start before start()
    // returns, so an empty journal after the head checkpoint is sufficient.
    let historical = read_journal(&paths.journal)?;
    assert!(
        journal_sequences(&historical).is_empty(),
        "fresh trigger must not replay retained sequences 1..=2, got {:?}",
        journal_sequences(&historical)
    );

    insert_person(&fixture.source, "p3", "Carol", true).await?;
    let live = wait_for_journal_sequences(&paths.journal, 1).await?;
    assert_eq!(
        journal_sequences(&live),
        vec![3],
        "the next live event after a reconstructed trigger must be sequence N+1 only"
    );

    let final_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 3).await?;
    assert_eq!(final_checkpoint.sequence, 3);

    fixture.core.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_fresh_trigger_no_history_replay() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed_trigger_fresh", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed_trigger_fresh", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    let recover = run_phase("recover_trigger_fresh", &paths)?;
    let failure =
        (!recover.status.success()).then(|| child_failure("recover_trigger_fresh", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

async fn seed_crash_after_effect_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    wait_for_journal_sequences(&paths.journal, 2).await?;
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 2).await?;
    assert_eq!(checkpoint.sequence, 2);
    fixture.state_store.sync().await?;

    insert_person(&fixture.source, "p3", "Carol", true).await?;
    // The reaction appends sequence 3 then process::exit(0) before checkpointing.
    tokio::time::sleep(Duration::from_secs(30)).await;
    anyhow::bail!("reaction did not crash-exit after the sequence-3 side effect")
}

async fn recover_crash_after_effect_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    let checkpoint_before_start = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(
        checkpoint_before_start.sequence, 2,
        "crash between side effect and checkpoint must leave the durable checkpoint at N-1"
    );

    let journal_before = read_journal(&paths.journal)?;
    let threes_before = sequence_occurrences(&journal_before, 3);
    assert!(
        threes_before >= 1,
        "the crashed process must have committed sequence 3 to the journal; got {:?}",
        journal_sequences(&journal_before)
    );

    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let journal_after_replay =
        wait_for_journal_sequence_occurrences(&paths.journal, 3, threes_before + 1).await?;
    let threes_after = sequence_occurrences(&journal_after_replay, 3);
    assert!(
        threes_after > threes_before,
        "recovery must deliver sequence 3 again (duplicates allowed); before={threes_before} after={threes_after} journal={:?}",
        journal_sequences(&journal_after_replay)
    );

    let recovered = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 3).await?;
    assert_eq!(
        recovered.sequence, 3,
        "recovery must replay N and then checkpoint N"
    );

    insert_person(&fixture.source, "p4", "Dave", false).await?;
    let final_journal = wait_for_journal_sequences(
        &paths.journal,
        journal_sequences(&journal_after_replay).len() + 1,
    )
    .await?;
    let final_seqs = journal_sequences(&final_journal);
    assert!(
        final_seqs.contains(&4),
        "live event after recovery must be sequence 4; got {final_seqs:?}"
    );
    let final_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 4).await?;
    assert_eq!(final_checkpoint.sequence, 4);

    fixture.core.shutdown().await?;
    Ok(())
}

async fn seed_crash_after_checkpoint_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    insert_person(&fixture.source, "p3", "Carol", true).await?;
    wait_for_journal_sequences(&paths.journal, 3).await?;
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 3).await?;
    assert_eq!(checkpoint.sequence, 3);
    fixture.state_store.sync().await?;
    std::process::exit(0);
}

async fn recover_crash_after_checkpoint_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    let checkpoint_before_start = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(checkpoint_before_start.sequence, 3);

    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    tokio::time::sleep(Duration::from_millis(500)).await;
    let historical = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&historical),
        vec![1, 2, 3],
        "restart after a checkpointed sequence N must not replay N"
    );

    insert_person(&fixture.source, "p4", "Dave", false).await?;
    let live = wait_for_journal_sequences(&paths.journal, 4).await?;
    assert_eq!(
        journal_sequences(&live),
        vec![1, 2, 3, 4],
        "the next live event after a checkpointed crash must be N+1 only"
    );
    let final_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 4).await?;
    assert_eq!(final_checkpoint.sequence, 4);

    fixture.core.shutdown().await?;
    Ok(())
}

async fn seed_fail_effect_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    wait_for_journal_sequences(&paths.journal, 2).await?;
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 2).await?;
    assert_eq!(checkpoint.sequence, 2);
    fixture.state_store.sync().await?;

    insert_person(&fixture.source, "p3", "Carol", true).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Error).await?;

    let journal = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&journal),
        vec![1, 2],
        "a failed side effect must not commit sequence N to the journal"
    );
    let checkpoint_after_error = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(
        checkpoint_after_error.sequence, 2,
        "a failed side effect must leave the durable checkpoint unchanged"
    );
    fixture.state_store.sync().await?;
    std::process::exit(0);
}

async fn recover_fail_effect_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    let checkpoint_before_start = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(checkpoint_before_start.sequence, 2);

    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;

    let retried = wait_for_journal_sequences(&paths.journal, 3).await?;
    assert_eq!(
        journal_sequences(&retried),
        vec![1, 2, 3],
        "sequence N must be retried on the next start, not skipped"
    );
    let recovered = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 3).await?;
    assert_eq!(recovered.sequence, 3);

    insert_person(&fixture.source, "p4", "Dave", false).await?;
    let final_journal = wait_for_journal_sequences(&paths.journal, 4).await?;
    assert_eq!(journal_sequences(&final_journal), vec![1, 2, 3, 4]);
    let final_checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 4).await?;
    assert_eq!(final_checkpoint.sequence, 4);

    fixture.core.shutdown().await?;
    Ok(())
}

async fn recover_fail_effect_again_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture(paths).await?;
    let checkpoint_before_start = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(checkpoint_before_start.sequence, 2);

    let _ = fixture.core.start().await;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Error).await?;

    let journal = read_journal(&paths.journal)?;
    assert_eq!(
        journal_sequences(&journal),
        vec![1, 2],
        "a side effect that still fails on restart must not journal sequence N"
    );
    let checkpoint_after = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(
        checkpoint_after.sequence, 2,
        "catch-up must not persist the enqueued position when the side effect still fails"
    );

    let _ = fixture.core.shutdown().await;
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
struct UncheckpointedReadiness {
    generation: u64,
    sequence: u64,
    wal_head: u64,
}

fn uncheckpointed_policy() -> Result<RecoveryPolicy> {
    match std::env::var(QUERY_POLICY_ENV).as_deref() {
        Ok("strict") => Ok(RecoveryPolicy::Strict),
        Ok("auto_reset") => Ok(RecoveryPolicy::AutoReset),
        other => anyhow::bail!("invalid or missing {QUERY_POLICY_ENV}: {other:?}"),
    }
}

async fn wait_for_source_position(fixture: &RecoveryFixture, sequence: u64) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture.source_observations.confirmed_position() != Some(sequence) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("source did not observe committed position {sequence}"))
}

fn assert_source_resume(fixture: &RecoveryFixture, sequence: u64) -> Result<()> {
    let subscriptions = fixture.source_observations.subscriptions();
    anyhow::ensure!(
        subscriptions.len() == 1,
        "recovery must not fall back to a fresh subscription or reset; observed {} subscriptions",
        subscriptions.len()
    );
    let settings = &subscriptions[0].settings;
    assert_eq!(settings.resume_sequence, Some(sequence));
    assert!(settings.request_position_handle);
    assert!(!settings.enable_bootstrap);
    if sequence == 0 {
        assert!(settings.resume_from.is_none());
    } else {
        assert_eq!(
            settings.resume_from.as_deref(),
            Some(sequence.to_be_bytes().as_slice())
        );
    }
    Ok(())
}

async fn seed_uncheckpointed_wal_phase(paths: &FixturePaths) -> Result<()> {
    let fixture = build_fixture_opts(
        paths,
        FixtureOpts {
            query_policy: uncheckpointed_policy()?,
            include_reaction: false,
            ..Default::default()
        },
    )
    .await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    let query = query_instance(&fixture.core).await?;
    let empty = query.fetch_snapshot().await?;
    assert!(empty.is_empty());
    assert_eq!(empty.as_of_sequence, 0);
    assert_eq!(
        fixture.source_observations.confirmed_position(),
        Some(u64::MAX),
        "the fresh query must not have confirmed a source checkpoint"
    );
    drop(query);
    fixture
        .core
        .stop_query_by_name(
            &drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
        )
        .await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Stopped).await?;
    insert_person(&fixture.source, "p1", "Alice", true).await?;
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    let source_id = drasi_core::ComponentId::try_new(SOURCE_UUID).expect("fixture UUID");
    let storage_scope = drasi_core::interface::StorageScope::default();
    assert_eq!(
        fixture
            .wal
            .head_sequence(&storage_scope, &source_id)
            .await?,
        2
    );
    assert_eq!(
        fixture.wal.event_count(&storage_scope, &source_id).await?,
        2
    );
    assert_eq!(
        fixture
            .wal
            .read_from(&storage_scope, &source_id, 1)
            .await?
            .iter()
            .map(|(sequence, _)| *sequence)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(read_journal(&paths.journal)?.is_empty());
    write_synced_file(
        &paths.ready,
        &serde_json::to_vec(&UncheckpointedReadiness {
            generation: empty.output_generation,
            sequence: empty.as_of_sequence,
            wal_head: 2,
        })?,
    )?;
    // Leave the source/WAL and query indexes owned by this process: no instance
    // shutdown or destructor flush is allowed to stand in for crash recovery.
    std::process::exit(0);
}

async fn recover_uncheckpointed_wal_phase(paths: &FixturePaths) -> Result<()> {
    let before: UncheckpointedReadiness = serde_json::from_slice(&std::fs::read(&paths.ready)?)?;
    let fixture = build_fixture_opts(
        paths,
        FixtureOpts {
            query_policy: uncheckpointed_policy()?,
            include_reaction: false,
            ..Default::default()
        },
    )
    .await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    let replayed = wait_for_snapshot_row(&fixture.core, &person("p2", "Bob", false)).await?;
    assert_eq!(
        replayed,
        SnapshotObservation {
            sequence: before.sequence + before.wal_head,
            people: vec![person("p1", "Alice", true), person("p2", "Bob", false)],
        }
    );
    let query = query_instance(&fixture.core).await?;
    assert_eq!(
        query.fetch_snapshot().await?.output_generation,
        before.generation,
        "a missing checkpoint with retained inputs must not cause an unnecessary reset"
    );
    assert_source_resume(&fixture, 0)?;
    wait_for_source_position(&fixture, 2).await?;
    assert_eq!(
        outbox_emissions(&query.fetch_outbox(0).await?.results)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
        ]
    );
    fixture
        .core
        .add_reaction(
            drasi_core::ComponentName::try_new("durable-recording-reaction")
                .expect("fixture component name"),
            DurableRecordingReaction::trigger(
                paths.journal.clone(),
                ReactionRecoveryPolicy::Strict,
            ),
        )
        .await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;
    assert_eq!(
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 2)
            .await?
            .sequence,
        2
    );
    assert!(read_journal(&paths.journal)?.is_empty());
    insert_person(&fixture.source, "p3", "Carol", true).await?;
    let records = wait_for_journal_sequences(&paths.journal, 1).await?;
    assert_eq!(
        journal_emissions(&records)?,
        vec![add_emission(3, "p3", "Carol", true)]
    );
    assert_eq!(
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 3)
            .await?
            .sequence,
        3
    );
    wait_for_source_position(&fixture, 3).await?;
    fixture.state_store.sync().await?;
    std::process::exit(0);
}

async fn reopen_checkpointed_wal_phase(paths: &FixturePaths) -> Result<()> {
    let before: UncheckpointedReadiness = serde_json::from_slice(&std::fs::read(&paths.ready)?)?;
    let fixture = build_fixture_opts(
        paths,
        FixtureOpts {
            query_policy: uncheckpointed_policy()?,
            snapshot_on_fresh: false,
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(
        read_reaction_checkpoint(fixture.state_store.as_ref())
            .await?
            .sequence,
        3
    );
    fixture.core.start().await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;
    assert_source_resume(&fixture, 3)?;
    let query = query_instance(&fixture.core).await?;
    let restored = query.fetch_snapshot().await?;
    assert_eq!(restored.output_generation, before.generation);
    assert_eq!(restored.as_of_sequence, 3);
    assert_eq!(
        sorted_people(&restored.to_vec())?,
        vec![
            person("p1", "Alice", true),
            person("p2", "Bob", false),
            person("p3", "Carol", true),
        ]
    );
    assert_eq!(journal_sequences(&read_journal(&paths.journal)?), vec![3]);
    insert_person(&fixture.source, "p4", "Dave", false).await?;
    let records = wait_for_journal_sequences(&paths.journal, 2).await?;
    assert_eq!(
        journal_emissions(&records)?,
        vec![
            add_emission(3, "p3", "Carol", true),
            add_emission(4, "p4", "Dave", false),
        ],
        "a reconstructed source must allocate the next sequence and not replay acknowledged effects"
    );
    assert_eq!(
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 4)
            .await?
            .sequence,
        4
    );
    wait_for_source_position(&fixture, 4).await?;
    assert_eq!(
        outbox_emissions(&query.fetch_outbox(0).await?.results)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(2, "p2", "Bob", false),
            add_emission(3, "p3", "Carol", true),
            add_emission(4, "p4", "Dave", false),
        ]
    );
    fixture.core.shutdown().await?;
    Ok(())
}

fn require_phase(phase: &str, paths: &FixturePaths, extra_env: &[(&str, &str)]) -> Result<()> {
    let output = run_phase_with_env(phase, paths, extra_env)?;
    anyhow::ensure!(output.status.success(), "{}", child_failure(phase, &output));
    Ok(())
}

async fn run_uncheckpointed_reconstruction(policy: &str) -> Result<()> {
    let root = test_root()?;
    let paths = FixturePaths::under(&root);
    let extra_env = [(QUERY_POLICY_ENV, policy)];
    let result = async {
        require_phase("seed_uncheckpointed_wal", &paths, &extra_env)?;
        {
            let indexes = open_query_indexes(&paths).await?;
            let store = indexes
                .checkpoint_store
                .context("missing checkpoint store")?;
            let checkpoints = index_observation::native_source_checkpoints(store.as_ref()).await?;
            assert!(
                checkpoints.is_empty(),
                "seed process unexpectedly persisted source progress: {checkpoints:?}"
            );
            assert_eq!(
                store
                    .read_result_sequence(&drasi_core::interface::OutputPartition::Component(
                        drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID")
                    ))
                    .await?
                    .unwrap_or(0),
                0
            );
        }
        require_phase("recover_uncheckpointed_wal", &paths, &extra_env)?;
        {
            let indexes = open_query_indexes(&paths).await?;
            let store = indexes
                .checkpoint_store
                .context("missing checkpoint store")?;
            let checkpoints = index_observation::native_source_checkpoints(store.as_ref()).await?;
            let source_progress: Vec<_> = checkpoints.iter().collect();
            assert_eq!(source_progress.len(), 1);
            assert_eq!(source_progress[0].1.sequence, 3);
            assert_eq!(
                source_progress[0].1.source_position.as_deref(),
                Some(3u64.to_be_bytes().as_slice())
            );
            assert_eq!(
                store
                    .read_result_sequence(&drasi_core::interface::OutputPartition::Component(
                        drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID")
                    ))
                    .await?,
                Some(3)
            );
        }
        require_phase("reopen_checkpointed_wal", &paths, &extra_env)
    }
    .await;
    let cleanup = std::fs::remove_dir_all(&root);
    result?;
    cleanup.context("remove uncheckpointed reconstruction fixture")
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_uncheckpointed_wal_strict_process_reconstruction() -> Result<()> {
    run_uncheckpointed_reconstruction("strict").await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_uncheckpointed_wal_autoreset_process_reconstruction() -> Result<()> {
    run_uncheckpointed_reconstruction("auto_reset").await
}

#[derive(Clone, Copy)]
enum IdentityChange {
    Reconfigure,
    Delete,
}

impl IdentityChange {
    fn from_env() -> Result<Self> {
        match std::env::var(IDENTITY_CASE_ENV).as_deref() {
            Ok("reconfigure") => Ok(Self::Reconfigure),
            Ok("delete") => Ok(Self::Delete),
            other => anyhow::bail!("invalid or missing {IDENTITY_CASE_ENV}: {other:?}"),
        }
    }

    fn query_text(self) -> &'static str {
        match self {
            Self::Reconfigure => RECONFIGURED_QUERY_TEXT,
            Self::Delete => QUERY_TEXT,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct IdentityReadiness {
    old_sequence: u64,
    old_config_hash: u64,
    old_generation: u64,
    sequence: u64,
    config_hash: u64,
    generation: u64,
}

fn read_identity_readiness(paths: &FixturePaths) -> Result<IdentityReadiness> {
    serde_json::from_slice(&std::fs::read(&paths.ready)?).context("read identity recovery marker")
}

fn identity_fixture_opts(policy: ReactionRecoveryPolicy) -> Result<FixtureOpts> {
    Ok(FixtureOpts {
        query_text: IdentityChange::from_env()?.query_text(),
        reaction_policy: policy,
        ..Default::default()
    })
}

async fn seed_query_identity_change_phase(paths: &FixturePaths) -> Result<()> {
    let change = IdentityChange::from_env()?;
    let fixture = build_fixture(paths).await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;
    insert_person(&fixture.source, "p1", "Alice", true).await?;
    let checkpoint = wait_for_checkpoint_sequence(fixture.state_store.as_ref(), 1).await?;
    wait_for_source_position(&fixture, 1).await?;
    let old = query_instance(&fixture.core)
        .await?
        .fetch_snapshot()
        .await?;
    assert_eq!(old.as_of_sequence, 1);
    assert_eq!(
        sorted_people(&old.to_vec())?,
        vec![person("p1", "Alice", true)]
    );
    fixture
        .core
        .remove_reaction_by_name(
            &drasi_core::ComponentName::try_new("durable-recording-reaction")
                .expect("fixture component name"),
            false,
        )
        .await?;

    let replacement = drasi_lib::Query::cypher(
        drasi_core::ComponentName::try_new("people-query").expect("fixture component name"),
    )
    .with_id(drasi_core::ComponentId::try_new(QUERY_UUID)?)
    .query(change.query_text())
    .from_input_by_name(
        drasi_core::ComponentName::try_new("people-source").expect("fixture component name"),
    )
    .auto_start(true)
    .enable_bootstrap(false)
    .with_outbox_capacity(32)
    .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
    .with_recovery_policy(RecoveryPolicy::Strict)
    .build()?;
    match change {
        IdentityChange::Reconfigure => {
            fixture
                .core
                .update_query_by_name(
                    &drasi_core::ComponentName::try_new("people-query")
                        .expect("fixture component name"),
                    replacement,
                )
                .await?;
        }
        IdentityChange::Delete => {
            fixture
                .core
                .remove_query_by_name(
                    &drasi_core::ComponentName::try_new("people-query")
                        .expect("fixture component name"),
                )
                .await?;
            fixture.core.add_query(replacement).await?;
        }
    }
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    let query = query_instance(&fixture.core).await?;
    let reset = query.fetch_snapshot().await?;
    assert!(
        reset.is_empty(),
        "identity change must discard old live rows"
    );
    assert!(reset.output_generation > old.output_generation);
    insert_person(&fixture.source, "p2", "Bob", false).await?;
    let new = wait_for_snapshot_row(&fixture.core, &person("p2", "Bob", false)).await?;
    assert_eq!(new.sequence, reset.as_of_sequence + 1);
    assert_eq!(new.people, vec![person("p2", "Bob", false)]);
    wait_for_source_position(&fixture, 2).await?;
    let snapshot = query.fetch_snapshot().await?;
    // Reactions persist the config hash directly and fence the output generation
    // in their separate recovery metadata.
    let checkpoint_hash = snapshot.config_hash;
    if matches!(change, IdentityChange::Reconfigure) {
        assert_ne!(snapshot.config_hash, old.config_hash);
        assert!(snapshot
            .to_vec()
            .iter()
            .all(|row| row["revision"] == serde_json::json!(true)));
    }
    assert_eq!(
        read_reaction_checkpoint(fixture.state_store.as_ref()).await?,
        checkpoint,
        "removal without cleanup must preserve the obsolete reaction cursor for the restart test"
    );
    assert_eq!(
        journal_emissions(&read_journal(&paths.journal)?)?,
        vec![add_emission(1, "p1", "Alice", true)]
    );
    fixture.state_store.sync().await?;
    write_synced_file(
        &paths.ready,
        &serde_json::to_vec(&IdentityReadiness {
            old_sequence: checkpoint.sequence,
            old_config_hash: checkpoint.config_hash,
            old_generation: old.output_generation,
            sequence: snapshot.as_of_sequence,
            config_hash: checkpoint_hash,
            generation: snapshot.output_generation,
        })?,
    )?;
    std::process::exit(0);
}

async fn recover_query_identity_strict_phase(paths: &FixturePaths) -> Result<()> {
    let before = read_identity_readiness(paths)?;
    let fixture = build_fixture_opts(
        paths,
        identity_fixture_opts(ReactionRecoveryPolicy::Strict)?,
    )
    .await?;
    let _ = fixture.core.start().await;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Error).await?;
    let snapshot = query_instance(&fixture.core)
        .await?
        .fetch_snapshot()
        .await?;
    assert_eq!(snapshot.as_of_sequence, before.sequence);
    assert_eq!(snapshot.output_generation, before.generation);
    assert!(snapshot.output_generation > before.old_generation);
    assert_eq!(
        sorted_people(&snapshot.to_vec())?,
        vec![person("p2", "Bob", false)]
    );
    let checkpoint = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(checkpoint.sequence, before.old_sequence);
    assert_eq!(checkpoint.config_hash, before.old_config_hash);
    assert_eq!(
        journal_emissions(&read_journal(&paths.journal)?)?,
        vec![add_emission(1, "p1", "Alice", true)]
    );
    let _ = fixture.core.shutdown().await;
    Ok(())
}

async fn recover_query_identity_autoreset_phase(paths: &FixturePaths) -> Result<()> {
    let before = read_identity_readiness(paths)?;
    let fixture = build_fixture_opts(
        paths,
        identity_fixture_opts(ReactionRecoveryPolicy::AutoReset)?,
    )
    .await?;
    fixture.core.start().await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;
    let checkpoint =
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), before.sequence).await?;
    assert_eq!(checkpoint.sequence, before.sequence);
    assert_eq!(checkpoint.config_hash, before.config_hash);
    let records = read_journal(&paths.journal)?;
    let resets: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            JournalRecord::Snapshot {
                sequence,
                is_reset: true,
                rows,
                ..
            } => Some((*sequence, rows)),
            _ => None,
        })
        .collect();
    assert_eq!(
        resets.len(),
        1,
        "changed output identity requires one snapshot reset"
    );
    assert_eq!(resets[0].0, before.sequence);
    assert_eq!(
        sorted_people(resets[0].1)?,
        vec![person("p2", "Bob", false)]
    );
    let query = query_instance(&fixture.core).await?;
    assert_eq!(
        query.fetch_snapshot().await?.output_generation,
        before.generation
    );
    insert_person(&fixture.source, "p3", "Carol", true).await?;
    let records = wait_for_journal_sequences(&paths.journal, 2).await?;
    assert_eq!(
        journal_emissions(&records)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(before.sequence + 1, "p3", "Carol", true),
        ]
    );
    let completed =
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), before.sequence + 1).await?;
    assert_eq!(completed.sequence, before.sequence + 1);
    assert_eq!(completed.config_hash, before.config_hash);
    wait_for_source_position(&fixture, 3).await?;
    fixture.state_store.sync().await?;
    std::process::exit(0);
}

async fn reopen_query_identity_phase(paths: &FixturePaths) -> Result<()> {
    let before = read_identity_readiness(paths)?;
    let fixture = build_fixture_opts(
        paths,
        identity_fixture_opts(ReactionRecoveryPolicy::Strict)?,
    )
    .await?;
    let checkpoint = read_reaction_checkpoint(fixture.state_store.as_ref()).await?;
    assert_eq!(checkpoint.sequence, before.sequence + 1);
    assert_eq!(checkpoint.config_hash, before.config_hash);
    fixture.core.start().await?;
    wait_for_status(&fixture.core, QUERY_ID, ComponentStatus::Running).await?;
    wait_for_status(&fixture.core, REACTION_ID, ComponentStatus::Running).await?;
    assert_source_resume(&fixture, 3)?;
    let query = query_instance(&fixture.core).await?;
    let snapshot = query.fetch_snapshot().await?;
    assert_eq!(snapshot.output_generation, before.generation);
    assert_eq!(snapshot.as_of_sequence, before.sequence + 1);
    assert_eq!(
        sorted_people(&snapshot.to_vec())?,
        vec![person("p2", "Bob", false), person("p3", "Carol", true)]
    );
    insert_person(&fixture.source, "p4", "Dave", false).await?;
    let records = wait_for_journal_sequences(&paths.journal, 3).await?;
    assert_eq!(
        journal_emissions(&records)?,
        vec![
            add_emission(1, "p1", "Alice", true),
            add_emission(before.sequence + 1, "p3", "Carol", true),
            add_emission(before.sequence + 2, "p4", "Dave", false),
        ]
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record, JournalRecord::Snapshot { is_reset: true, .. }))
            .count(),
        1,
        "the successfully checkpointed replacement must not reset again on another process restart"
    );
    let final_checkpoint =
        wait_for_checkpoint_sequence(fixture.state_store.as_ref(), before.sequence + 2).await?;
    assert_eq!(final_checkpoint.sequence, before.sequence + 2);
    assert_eq!(final_checkpoint.config_hash, before.config_hash);
    wait_for_source_position(&fixture, 4).await?;
    fixture.core.shutdown().await?;
    Ok(())
}

async fn run_identity_reconstruction(change: &str) -> Result<()> {
    let root = test_root()?;
    let paths = FixturePaths::under(&root);
    let extra_env = [(IDENTITY_CASE_ENV, change)];
    let result = (|| {
        require_phase("seed_query_identity_change", &paths, &extra_env)?;
        require_phase("recover_query_identity_strict", &paths, &extra_env)?;
        require_phase("recover_query_identity_autoreset", &paths, &extra_env)?;
        require_phase("reopen_query_identity", &paths, &extra_env)
    })();
    let cleanup = std::fs::remove_dir_all(&root);
    result?;
    cleanup.context("remove query-identity reconstruction fixture")
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_configuration_identity_process_reconstruction() -> Result<()> {
    run_identity_reconstruction("reconfigure").await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_deleted_query_identity_process_reconstruction() -> Result<()> {
    run_identity_reconstruction("delete").await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_crash_after_effect_before_checkpoint() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase_with_env(
        "seed_crash_after_effect",
        &paths,
        &[(CRASH_AFTER_EFFECT_ENV, "3")],
    )?;
    if !seed.status.success() {
        let message = child_failure("seed_crash_after_effect", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    let journal = match read_journal(&paths.journal) {
        Ok(journal) => journal,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&root);
            return Err(error);
        }
    };
    let seqs = journal_sequences(&journal);
    if !seqs.contains(&3) {
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!("seed crash child did not journal sequence 3; got {seqs:?}");
    }

    let recover = run_phase("recover_crash_after_effect", &paths)?;
    let failure =
        (!recover.status.success()).then(|| child_failure("recover_crash_after_effect", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_crash_after_checkpoint_no_replay() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed_crash_after_checkpoint", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed_crash_after_checkpoint", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    let recover = run_phase("recover_crash_after_checkpoint", &paths)?;
    let failure = (!recover.status.success())
        .then(|| child_failure("recover_crash_after_checkpoint", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_side_effect_error_does_not_skip() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase_with_env("seed_fail_effect", &paths, &[(FAIL_EFFECT_ENV, "3")])?;
    if !seed.status.success() {
        let message = child_failure("seed_fail_effect", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    let recover = run_phase("recover_fail_effect", &paths)?;
    let failure =
        (!recover.status.success()).then(|| child_failure("recover_fail_effect", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_side_effect_error_again_does_not_advance_checkpoint() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase_with_env("seed_fail_effect", &paths, &[(FAIL_EFFECT_ENV, "3")])?;
    if !seed.status.success() {
        let message = child_failure("seed_fail_effect", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    let recover = run_phase_with_env(
        "recover_fail_effect_again",
        &paths,
        &[(FAIL_EFFECT_ENV, "3")],
    )?;
    let failure =
        (!recover.status.success()).then(|| child_failure("recover_fail_effect_again", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_corrupt_outbox_payload_strict_fails_start() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    if let Err(error) = overwrite_outbox_with_garbage(&paths, 3).await {
        let _ = std::fs::remove_dir_all(&root);
        return Err(error);
    }

    let recover = run_phase("recover_strict_fail", &paths)?;
    let failure =
        (!recover.status.success()).then(|| child_failure("recover_strict_fail", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_corrupt_outbox_payload_autoreset_wipes() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }

    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    if let Err(error) = overwrite_outbox_with_garbage(&paths, 3).await {
        let _ = std::fs::remove_dir_all(&root);
        return Err(error);
    }

    let recover = run_phase_with_env("recover_autoreset", &paths, &[(RESET_HIGH_WATER_ENV, "3")])?;
    let failure = (!recover.status.success()).then(|| child_failure("recover_autoreset", &recover));
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = failure {
        anyhow::bail!(message);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

async fn run_overflow_reconstruction(recover_phase: &str) -> Result<()> {
    let root = test_root()?;
    std::fs::create_dir_all(&root)
        .with_context(|| format!("create test root {}", root.display()))?;
    let paths = FixturePaths::under(&root);

    let seed = run_phase("seed_overflow", &paths)?;
    if !seed.status.success() {
        let message = child_failure("seed_overflow", &seed);
        let _ = std::fs::remove_dir_all(&root);
        anyhow::bail!(message);
    }

    if let Err(error) = assert_durable_overflow_ring(&paths).await {
        let _ = std::fs::remove_dir_all(&root);
        return Err(error);
    }

    let recover = run_phase(recover_phase, &paths)?;
    let recover_error = (!recover.status.success()).then(|| child_failure(recover_phase, &recover));
    let ring_error = assert_durable_overflow_ring(&paths).await.err();
    let cleanup = std::fs::remove_dir_all(&root);
    if let Some(message) = recover_error {
        anyhow::bail!(message);
    }
    if let Some(error) = ring_error {
        return Err(error);
    }
    cleanup.with_context(|| format!("remove test root {}", root.display()))?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_overflow_gap_strict() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }
    run_overflow_reconstruction("recover_overflow_strict").await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_overflow_gap_autoreset() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }
    run_overflow_reconstruction("recover_overflow_autoreset").await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn rocksdb_redb_overflow_gap_autoskip() -> Result<()> {
    if std::env::var_os(PHASE_ENV).is_some() {
        return Ok(());
    }
    run_overflow_reconstruction("recover_overflow_autoskip").await
}

fn recovery_phase<'a>(
    phase: &str,
    paths: &'a FixturePaths,
) -> Result<std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'a>>> {
    // Drop the temporary stack space used to construct the selected boxed
    // future before polling it on the current-thread runtime.
    Ok(match phase {
        "seed" => Box::pin(seed_phase(paths)),
        "terminal_shutdown_reopen" => Box::pin(terminal_shutdown_reopen_phase(paths)),
        "recover" => Box::pin(recover_phase(paths)),
        "seed_hwm" => Box::pin(seed_hwm_phase(paths)),
        "recover_hwm" => Box::pin(recover_hwm_phase(paths)),
        "recover_strict_fail" => Box::pin(recover_strict_fail_phase(paths)),
        "recover_autoreset" => Box::pin(recover_autoreset_phase(paths)),
        "seed_trigger_fresh" => Box::pin(seed_trigger_fresh_phase(paths)),
        "recover_trigger_fresh" => Box::pin(recover_trigger_fresh_phase(paths)),
        "seed_crash_after_effect" => Box::pin(seed_crash_after_effect_phase(paths)),
        "recover_crash_after_effect" => Box::pin(recover_crash_after_effect_phase(paths)),
        "seed_crash_after_checkpoint" => Box::pin(seed_crash_after_checkpoint_phase(paths)),
        "recover_crash_after_checkpoint" => Box::pin(recover_crash_after_checkpoint_phase(paths)),
        "seed_fail_effect" => Box::pin(seed_fail_effect_phase(paths)),
        "recover_fail_effect" => Box::pin(recover_fail_effect_phase(paths)),
        "recover_fail_effect_again" => Box::pin(recover_fail_effect_again_phase(paths)),
        "seed_uncheckpointed_wal" => Box::pin(seed_uncheckpointed_wal_phase(paths)),
        "recover_uncheckpointed_wal" => Box::pin(recover_uncheckpointed_wal_phase(paths)),
        "reopen_checkpointed_wal" => Box::pin(reopen_checkpointed_wal_phase(paths)),
        "seed_query_identity_change" => Box::pin(seed_query_identity_change_phase(paths)),
        "recover_query_identity_strict" => Box::pin(recover_query_identity_strict_phase(paths)),
        "recover_query_identity_autoreset" => {
            Box::pin(recover_query_identity_autoreset_phase(paths))
        }
        "reopen_query_identity" => Box::pin(reopen_query_identity_phase(paths)),
        "seed_overflow" => Box::pin(seed_overflow_phase(paths)),
        "recover_overflow_strict" => Box::pin(recover_overflow_strict_phase(paths)),
        "recover_overflow_autoreset" => Box::pin(recover_overflow_autoreset_phase(paths)),
        "recover_overflow_autoskip" => Box::pin(recover_overflow_autoskip_phase(paths)),
        other => anyhow::bail!("unknown conformance phase '{other}'"),
    })
}

#[tokio::test(flavor = "current_thread")]
async fn reaction_recovery_conformance_phase() -> Result<()> {
    validate_runtime_environment()?;
    let phase = match std::env::var(PHASE_ENV) {
        Ok(phase) => phase,
        Err(std::env::VarError::NotPresent) => return Ok(()),
        Err(error) => return Err(error).context("read conformance phase environment variable"),
    };
    let paths = FixturePaths::from_env()?;
    let operation = recovery_phase(&phase, &paths)?;
    operation.await
}

#[test]
fn removed_runtime_selector_is_rejected() {
    assert!(validate_runtime_selector("component")
        .unwrap_err()
        .to_string()
        .contains("removed ComponentGraph runtime"));
    assert!(validate_runtime_selector("unknown").is_err());
    assert!(validate_runtime_selector("").is_err());
    validate_runtime_selector("computation").unwrap();
}
