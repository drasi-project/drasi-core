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

//! End-to-end durability tests running DrasiLib with ONLY Redis or Microsoft Garnet
//! as the durability provider (`GarnetIndexProvider`, `GarnetStateStoreProvider`,
//! and `GarnetWalProvider` — no RocksDB, no Redb, no local disk state).

#![allow(clippy::unwrap_used)]

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_bootstrap_noop::NoOpBootstrapProvider;
use drasi_core::interface::{
    CreatedIndexes, IndexBackendPlugin, IndexError, LiveResultsWriter, RowMutation,
};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_index_garnet::GarnetIndexProvider;
use drasi_lib::bootstrap::{
    BootstrapContext as SourceBootstrapContext, BootstrapProvider, BootstrapRequest,
    BootstrapResult,
};
use drasi_lib::channels::{BootstrapEventSender, ComponentStatus, QueryResult};
use drasi_lib::config::SourceSubscriptionSettings;
use drasi_lib::reactions::BootstrapContext;
use drasi_lib::wal::WalProvider;
use drasi_lib::{
    CapacityPolicy, DrasiLib, DurabilityConfig, Query, Reaction, ReactionBase, ReactionBaseParams,
    ReactionCheckpoint, ReactionRecoveryPolicy, ReactionRuntimeContext, RecoveryPolicy, Source,
    StateStoreProvider, StorageBackendRef,
};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_source_http::HttpSourceBuilder;
use drasi_state_store_garnet::GarnetStateStoreProvider;
use drasi_wal_garnet::GarnetWalProvider;
use shared_tests::redis_helpers::{setup_garnet, setup_redis, GarnetGuard, RedisGuard};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, OnceCell};
use tokio::time::timeout;
use uuid::Uuid;

static SHARED_REDIS: OnceCell<RedisGuard> = OnceCell::const_new();
static SHARED_GARNET: OnceCell<GarnetGuard> = OnceCell::const_new();

async fn redis_url() -> String {
    SHARED_REDIS
        .get_or_init(|| async { setup_redis().await })
        .await
        .url()
        .to_string()
}

async fn garnet_url() -> String {
    SHARED_GARNET
        .get_or_init(|| async { setup_garnet().await })
        .await
        .url()
        .to_string()
}

const QUERY_V1: &str = "MATCH (p:Person) RETURN p.personId AS id, p.name AS name";
const QUERY_V2: &str =
    "MATCH (p:Person) RETURN p.personId AS id, p.name AS name, p.active AS active";

struct CountingBootstrap {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl BootstrapProvider for CountingBootstrap {
    async fn bootstrap(
        &self,
        request: BootstrapRequest,
        context: &SourceBootstrapContext,
        event_tx: BootstrapEventSender,
        settings: Option<&SourceSubscriptionSettings>,
    ) -> Result<BootstrapResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        NoOpBootstrapProvider::new()
            .bootstrap(request, context, event_tx, settings)
            .await
    }
}

struct DurableRecordingReaction {
    base: ReactionBase,
    tx: mpsc::UnboundedSender<QueryResult>,
    recovery_policy: ReactionRecoveryPolicy,
    snapshot_on_fresh: bool,
    bootstrap_count: Arc<AtomicUsize>,
    bootstrap_as_of: Arc<Mutex<Option<u64>>>,
}

struct ReactionProbe {
    rx: mpsc::UnboundedReceiver<QueryResult>,
    bootstrap_count: Arc<AtomicUsize>,
    bootstrap_as_of: Arc<Mutex<Option<u64>>>,
}

impl ReactionProbe {
    async fn wait_for_count(&mut self, count: usize, dur: Duration) -> Vec<QueryResult> {
        let mut results = Vec::new();
        let deadline = tokio::time::Instant::now() + dur;
        while results.len() < count {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match timeout(remaining, self.rx.recv()).await {
                Ok(Some(r)) => results.push(r),
                _ => break,
            }
        }
        results
    }

    fn bootstrap_count(&self) -> usize {
        self.bootstrap_count.load(Ordering::SeqCst)
    }

    fn bootstrap_as_of(&self) -> Option<u64> {
        *self.bootstrap_as_of.lock().unwrap()
    }
}

fn make_durable_reaction(
    reaction_id: &str,
    query_id: &str,
    policy: ReactionRecoveryPolicy,
    snapshot_on_fresh: bool,
) -> (DurableRecordingReaction, ReactionProbe) {
    let (tx, rx) = mpsc::unbounded_channel();
    let params = ReactionBaseParams::new(reaction_id, vec![query_id.to_string()])
        .with_recovery_policy(policy)
        .with_auto_start(true);
    let bootstrap_count = Arc::new(AtomicUsize::new(0));
    let bootstrap_as_of = Arc::new(Mutex::new(None));
    (
        DurableRecordingReaction {
            base: ReactionBase::new(params),
            tx,
            recovery_policy: policy,
            snapshot_on_fresh,
            bootstrap_count: bootstrap_count.clone(),
            bootstrap_as_of: bootstrap_as_of.clone(),
        },
        ReactionProbe {
            rx,
            bootstrap_count,
            bootstrap_as_of,
        },
    )
}

#[async_trait]
impl Reaction for DurableRecordingReaction {
    fn id(&self) -> &str {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "garnet-e2e-recording"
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
            .set_status(ComponentStatus::Running, Some("started".into()))
            .await;
        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        self.base
            .set_status(ComponentStatus::Stopped, Some("stopped".into()))
            .await;
        Ok(())
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    async fn enqueue_query_result(&self, result: QueryResult) -> Result<()> {
        let query_id = result.query_id.clone();
        let sequence = result.sequence;
        let config_hash = self
            .base
            .read_checkpoint(&query_id)
            .await?
            .map(|cp| cp.config_hash)
            .unwrap_or(0);
        self.base
            .write_checkpoint(
                &query_id,
                &ReactionCheckpoint {
                    sequence,
                    config_hash,
                },
            )
            .await?;
        let _ = self.tx.send(result);
        Ok(())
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
            .map_err(|e| anyhow::anyhow!("fetch snapshot: {e}"))?;
        self.bootstrap_count.fetch_add(1, Ordering::SeqCst);
        *self.bootstrap_as_of.lock().unwrap() = Some(snapshot.as_of_sequence);
        Ok(())
    }
}

fn durable_source_config() -> ApplicationSourceConfig {
    ApplicationSourceConfig {
        properties: HashMap::new(),
        durability: Some(DurabilityConfig {
            enabled: true,
            max_events: 128,
            capacity_policy: CapacityPolicy::RejectIncoming,
        }),
    }
}

fn make_person_insert(source_id: &str, id: &str, name: &str) -> SourceChange {
    let mut props = ElementPropertyMap::new();
    props.insert("personId", ElementValue::String(Arc::from(id)));
    props.insert("name", ElementValue::String(Arc::from(name)));
    props.insert("active", ElementValue::Bool(true));
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source_id, id),
                labels: Arc::from(vec![Arc::from("Person")]),
                effective_from: 1000,
            },
            properties: props,
        },
    }
}

async fn send_person(handle: &ApplicationSourceHandle, id: &str, name: &str) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("personId", id)
        .with_string("name", name)
        .with_bool("active", true)
        .build();
    handle
        .send_node_insert(id, vec!["Person"], props)
        .await
        .map_err(|e| anyhow::anyhow!("send_node_insert: {e}"))
}

// ─── Scenario 1: Full durable pipeline + WAL replay + reaction checkpoint recovery ───

async fn run_durable_pipeline_restart_recovery(url: &str) -> Result<()> {
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("e2e-pipe-{run_id}");
    let source_id = format!("src-{}", run_id.replace('-', ""));
    let query_id = format!("q-{run_id}");
    let reaction_id = format!("rx-{run_id}");

    let bootstrap_calls = Arc::new(AtomicUsize::new(0));

    // Phase 1: Initial start, insert 2 people, verify durable reaction checkpoints
    {
        let (source, handle) = ApplicationSource::new(&source_id, durable_source_config())?;
        source
            .set_bootstrap_provider(Box::new(CountingBootstrap {
                calls: bootstrap_calls.clone(),
            }))
            .await;
        let (reaction, mut probe) = make_durable_reaction(
            &reaction_id,
            &query_id,
            ReactionRecoveryPolicy::Strict,
            true,
        );

        let core = DrasiLib::builder()
            .with_id("garnet-only-phase1")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(true)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_reaction(reaction)
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, Some(128), false)),
            )
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;

        send_person(&handle, "p1", "Alice").await?;
        send_person(&handle, "p2", "Bob").await?;

        let received = probe.wait_for_count(2, Duration::from_secs(10)).await;
        assert_eq!(received.len(), 2, "expected 2 query results in phase 1");
        assert_eq!(received[0].sequence, 1);
        assert_eq!(received[1].sequence, 2);
        assert_eq!(probe.bootstrap_count(), 1);
        assert_eq!(bootstrap_calls.load(Ordering::SeqCst), 1);

        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    // Phase 2: While DrasiLib is down, append a 3rd event directly into the Garnet WAL
    {
        let wal = GarnetWalProvider::connect(url)
            .await?
            .with_key_prefix(&prefix);
        wal.register(
            &source_id,
            durable_source_config().durability.unwrap().to_wal_config(),
        )
        .await?;
        let seq = wal
            .append(&source_id, &make_person_insert(&source_id, "p3", "Carol"))
            .await?;
        assert_eq!(seq, 3);
    }

    // Phase 3: Restart DrasiLib against the same Redis/Garnet server — verify replay without re-bootstrap
    {
        let (source, _handle) = ApplicationSource::new(&source_id, durable_source_config())?;
        source
            .set_bootstrap_provider(Box::new(CountingBootstrap {
                calls: bootstrap_calls.clone(),
            }))
            .await;
        let (reaction, mut probe) = make_durable_reaction(
            &reaction_id,
            &query_id,
            ReactionRecoveryPolicy::Strict,
            true,
        );

        let core = DrasiLib::builder()
            .with_id("garnet-only-phase3")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(true)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_reaction(reaction)
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, Some(128), false)),
            )
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;

        // Durable reaction resumes from checkpoint seq 2 and receives ONLY seq 3 (Carol)
        let replayed = probe.wait_for_count(1, Duration::from_secs(10)).await;
        assert_eq!(replayed.len(), 1, "expected exactly 1 replayed result");
        assert_eq!(replayed[0].sequence, 3);
        assert_eq!(
            probe.bootstrap_count(),
            0,
            "resumed durable reaction must not re-bootstrap from snapshot"
        );
        assert_eq!(
            bootstrap_calls.load(Ordering::SeqCst),
            1,
            "query resumed from checkpoint must not re-bootstrap source"
        );

        let query = core
            .query_manager()
            .get_query_instance(&query_id)
            .await
            .map_err(anyhow::Error::msg)?;
        let snapshot = query.fetch_snapshot().await?;
        assert_eq!(snapshot.as_of_sequence, 3);
        assert_eq!(snapshot.to_vec().len(), 3);

        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    Ok(())
}

// ─── Scenario 2: Shutdown & reopen state store persistence ───

async fn run_shutdown_reopen_state_store(url: &str) -> Result<()> {
    let prefix = format!("e2e-reopen-{}", Uuid::new_v4());

    let store = Arc::new(GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix));
    store.set("fixture", "retained", vec![1, 2, 3]).await?;
    let core = DrasiLib::builder()
        .with_state_store_provider(store)
        .build()
        .await?;
    core.start().await?;
    timeout(Duration::from_secs(10), core.shutdown()).await??;
    core.shutdown().await?;
    assert!(core.start().await.is_err());
    drop(core);

    let reopened = Arc::new(GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix));
    assert_eq!(
        reopened.get("fixture", "retained").await?,
        Some(vec![1, 2, 3])
    );
    reopened.set("fixture", "new", vec![4, 5]).await?;
    let core2 = DrasiLib::builder()
        .with_state_store_provider(reopened)
        .build()
        .await?;
    core2.start().await?;
    core2.shutdown().await?;
    drop(core2);

    let check = GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix);
    assert!(check.contains_key("fixture", "new").await?);
    let _ = check.clear_store("fixture").await;
    Ok(())
}

// ─── Scenario 3: Query output wipe on reconfigure with durable AutoReset reaction ───

async fn run_query_output_wipe_on_reconfigure(url: &str) -> Result<()> {
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("e2e-wipe-{run_id}");
    let source_id = format!("src-{}", run_id.replace('-', ""));
    let query_id = format!("q-{run_id}");
    let reaction_id = format!("rx-{run_id}");

    // Phase 1: Seed with QUERY_V1
    {
        let (source, handle) = ApplicationSource::new(&source_id, durable_source_config())?;
        let (reaction, mut probe) = make_durable_reaction(
            &reaction_id,
            &query_id,
            ReactionRecoveryPolicy::AutoReset,
            true,
        );

        let core = DrasiLib::builder()
            .with_id("garnet-wipe-v1")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_reaction(reaction)
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, None, false)),
            )
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;
        send_person(&handle, "p1", "Alice").await?;
        let r = probe.wait_for_count(1, Duration::from_secs(10)).await;
        assert_eq!(r.len(), 1);
        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    // Phase 2: Restart with modified QUERY_V2 -> old output wiped, reaction AutoResets cleanly
    {
        let (source, handle) = ApplicationSource::new(&source_id, durable_source_config())?;
        let (reaction, mut probe) = make_durable_reaction(
            &reaction_id,
            &query_id,
            ReactionRecoveryPolicy::AutoReset,
            true,
        );

        let core = DrasiLib::builder()
            .with_id("garnet-wipe-v2")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V2)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_reaction(reaction)
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, None, false)),
            )
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;

        // AutoReset reaction re-bootstrapped from the wiped snapshot (as_of_sequence == 0)
        assert_eq!(probe.bootstrap_count(), 1);
        assert_eq!(probe.bootstrap_as_of(), Some(0));

        // New event emits sequence 1 of the new output generation with the new `active` column
        send_person(&handle, "p2", "Bob").await?;
        let r = probe.wait_for_count(1, Duration::from_secs(10)).await;
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].sequence, 1);

        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    Ok(())
}

// ─── Scenario 4: Atomic rollback on fault during query output persistence ───

struct FaultingLiveResults {
    inner: Arc<dyn LiveResultsWriter>,
    fail_next: Arc<AtomicBool>,
}

#[async_trait]
impl LiveResultsWriter for FaultingLiveResults {
    async fn apply_mutations(
        &self,
        query_id: &str,
        mutations: &[RowMutation<'_>],
    ) -> std::result::Result<(), IndexError> {
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(IndexError::other(std::io::Error::other(
                "injected live-results failure",
            )));
        }
        self.inner.apply_mutations(query_id, mutations).await
    }

    async fn read_snapshot(
        &self,
        query_id: &str,
    ) -> std::result::Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.inner.read_snapshot(query_id).await
    }

    async fn clear(&self, query_id: &str) -> std::result::Result<(), IndexError> {
        self.inner.clear(query_id).await
    }

    async fn row_count(&self, query_id: &str) -> std::result::Result<usize, IndexError> {
        self.inner.row_count(query_id).await
    }
}

struct FaultingGarnetProvider {
    inner: GarnetIndexProvider,
    fail_next: Arc<AtomicBool>,
}

#[async_trait]
impl IndexBackendPlugin for FaultingGarnetProvider {
    async fn create_indexes(
        &self,
        query_id: &str,
    ) -> std::result::Result<CreatedIndexes, IndexError> {
        let mut created = self.inner.create_indexes(query_id).await?;
        if let Some(live) = created.live_results_writer.take() {
            created.live_results_writer = Some(Arc::new(FaultingLiveResults {
                inner: live,
                fail_next: self.fail_next.clone(),
            }));
        }
        Ok(created)
    }

    fn is_volatile(&self) -> bool {
        self.inner.is_volatile()
    }
}

async fn run_query_output_atomicity_on_fault(url: &str) -> Result<()> {
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("e2e-atom-{run_id}");
    let source_id = format!("src-{}", run_id.replace('-', ""));
    let query_id = format!("q-{run_id}");
    let fail_next = Arc::new(AtomicBool::new(false));

    // Phase 1: Commit seq 1, then inject fault on seq 2 -> session rolls back cleanly
    {
        let (source, handle) = ApplicationSource::new(&source_id, durable_source_config())?;
        let faulting = FaultingGarnetProvider {
            inner: GarnetIndexProvider::new(url, Some(64), false),
            fail_next: fail_next.clone(),
        };

        let core = DrasiLib::builder()
            .with_id("garnet-atomicity-1")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_index_provider("garnet", Arc::new(faulting))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;
        let query = core
            .query_manager()
            .get_query_instance(&query_id)
            .await
            .map_err(anyhow::Error::msg)?;

        send_person(&handle, "p1", "Alice").await?;
        timeout(Duration::from_secs(10), async {
            loop {
                if query.fetch_snapshot().await.unwrap().as_of_sequence == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("p1 never committed")?;

        // Arm fault for p2 — WAL accepts it, but query persistence fails & rolls back
        fail_next.store(true, Ordering::SeqCst);
        send_person(&handle, "p2", "Bob").await?;

        // Wait for the fault to fire
        timeout(Duration::from_secs(10), async {
            while fail_next.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        })
        .await
        .context("fault never fired")?;

        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    // Verify durable state before restart: checkpoint, result_sequence, outbox, and live_results
    // must ALL still be at sequence 1 (no partial write from rolled-back p2).
    {
        let inspect = GarnetIndexProvider::new(url, None, false)
            .create_indexes(&query_id)
            .await?;
        let cp = inspect.checkpoint_store.as_ref().unwrap();
        assert_eq!(cp.read_checkpoint(&source_id).await?.unwrap().sequence, 1);
        assert_eq!(cp.read_result_sequence(&query_id).await?, Some(1));
        let outbox = inspect
            .outbox_writer
            .as_ref()
            .unwrap()
            .read_from(&query_id, 0)
            .await?;
        assert_eq!(outbox.len(), 1);
        assert_eq!(
            inspect
                .live_results_writer
                .as_ref()
                .unwrap()
                .row_count(&query_id)
                .await?,
            1
        );
    }

    // Phase 2: Restart without fault -> p2 replays from Garnet WAL and commits cleanly
    {
        let (source, _handle) = ApplicationSource::new(&source_id, durable_source_config())?;
        let core = DrasiLib::builder()
            .with_id("garnet-atomicity-2")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, Some(64), false)),
            )
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;
        let query = core
            .query_manager()
            .get_query_instance(&query_id)
            .await
            .map_err(anyhow::Error::msg)?;

        timeout(Duration::from_secs(10), async {
            loop {
                let snap = query.fetch_snapshot().await.unwrap();
                if snap.as_of_sequence == 2 {
                    assert_eq!(snap.to_vec().len(), 2);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("p2 was not replayed after rollback recovery")?;

        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    Ok(())
}

// ─── Scenario 5: Transient HTTP source WAL recovery on Garnet/Redis ───

async fn run_http_source_wal_recovery(url: &str) -> Result<()> {
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("e2e-http-{run_id}");
    let source_id = format!("http-{}", run_id.replace('-', ""));
    let query_id = format!("q-http-{run_id}");
    let bootstrap_calls = Arc::new(AtomicUsize::new(0));

    let durability = DurabilityConfig {
        enabled: true,
        max_events: 128,
        capacity_policy: CapacityPolicy::RejectIncoming,
    };

    // Phase 1: Establish query checkpoint at 0 via initial bootstrap
    {
        let source = HttpSourceBuilder::new(&source_id)
            .with_host("127.0.0.1")
            .with_port(0)
            .with_durability(durability.clone())
            .with_bootstrap_provider(CountingBootstrap {
                calls: bootstrap_calls.clone(),
            })
            .build()?;

        let core = DrasiLib::builder()
            .with_id("garnet-http-1")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(true)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, None, false)),
            )
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;
        let query = core
            .query_manager()
            .get_query_instance(&query_id)
            .await
            .map_err(anyhow::Error::msg)?;
        timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(snap) = query.fetch_snapshot().await {
                    assert_eq!(snap.as_of_sequence, 0);
                    assert!(snap.to_vec().is_empty());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("initial HTTP bootstrap did not complete")?;
        assert_eq!(bootstrap_calls.load(Ordering::SeqCst), 1);
        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    // Phase 2: Append an unconsumed event directly into the Garnet WAL
    {
        let wal = GarnetWalProvider::connect(url)
            .await?
            .with_key_prefix(&prefix);
        wal.register(&source_id, durability.to_wal_config()).await?;
        wal.append(&source_id, &make_person_insert(&source_id, "h1", "Grace"))
            .await?;
    }

    // Phase 3: Restart HTTP source & query — replays Grace without re-bootstrapping
    {
        let source = HttpSourceBuilder::new(&source_id)
            .with_host("127.0.0.1")
            .with_port(0)
            .with_durability(durability)
            .with_bootstrap_provider(CountingBootstrap {
                calls: bootstrap_calls.clone(),
            })
            .build()?;

        let core = DrasiLib::builder()
            .with_id("garnet-http-2")
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(QUERY_V1)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(true)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(url, None, false)),
            )
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(url)?.with_key_prefix(&prefix),
            ))
            .build()
            .await?;

        core.start().await?;
        let query = core
            .query_manager()
            .get_query_instance(&query_id)
            .await
            .map_err(anyhow::Error::msg)?;

        timeout(Duration::from_secs(10), async {
            loop {
                let snap = query.fetch_snapshot().await.unwrap();
                if snap.as_of_sequence == 1 {
                    assert_eq!(
                        snap.to_vec(),
                        vec![serde_json::json!({"id": "h1", "name": "Grace"})]
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("HTTP WAL event was not replayed")?;

        assert_eq!(bootstrap_calls.load(Ordering::SeqCst), 1);
        timeout(Duration::from_secs(10), core.shutdown()).await??;
    }

    Ok(())
}

// ─── Redis test entry points ───

#[tokio::test]
async fn redis_only_durable_pipeline_restart_recovery() -> Result<()> {
    let url = redis_url().await;
    run_durable_pipeline_restart_recovery(&url).await
}

#[tokio::test]
async fn redis_only_shutdown_reopen_state_store() -> Result<()> {
    let url = redis_url().await;
    run_shutdown_reopen_state_store(&url).await
}

#[tokio::test]
async fn redis_only_query_output_wipe_on_reconfigure() -> Result<()> {
    let url = redis_url().await;
    run_query_output_wipe_on_reconfigure(&url).await
}

#[tokio::test]
async fn redis_only_query_output_atomicity_on_fault() -> Result<()> {
    let url = redis_url().await;
    run_query_output_atomicity_on_fault(&url).await
}

#[tokio::test]
async fn redis_only_http_source_wal_recovery() -> Result<()> {
    let url = redis_url().await;
    run_http_source_wal_recovery(&url).await
}

// ─── Microsoft Garnet test entry points ───

#[tokio::test]
async fn garnet_only_durable_pipeline_restart_recovery() -> Result<()> {
    let url = garnet_url().await;
    run_durable_pipeline_restart_recovery(&url).await
}

#[tokio::test]
async fn garnet_only_shutdown_reopen_state_store() -> Result<()> {
    let url = garnet_url().await;
    run_shutdown_reopen_state_store(&url).await
}

#[tokio::test]
async fn garnet_only_query_output_wipe_on_reconfigure() -> Result<()> {
    let url = garnet_url().await;
    run_query_output_wipe_on_reconfigure(&url).await
}

#[tokio::test]
async fn garnet_only_query_output_atomicity_on_fault() -> Result<()> {
    let url = garnet_url().await;
    run_query_output_atomicity_on_fault(&url).await
}

#[tokio::test]
async fn garnet_only_http_source_wal_recovery() -> Result<()> {
    let url = garnet_url().await;
    run_http_source_wal_recovery(&url).await
}
