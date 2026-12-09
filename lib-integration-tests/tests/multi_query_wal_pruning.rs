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

//! End-to-end regression tests for multi-query WAL pruning, startup fencing,
//! unconfirmed/bootstrapping subscriber protection, and stopped-query retention
//! (bugs discovered via `specs/tla/MultiQueryWalPruning.tla`).

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::bootstrap::{
    BootstrapContext, BootstrapProvider, BootstrapRequest, BootstrapResult,
};
use drasi_lib::channels::{
    BootstrapEventSender, ComponentStatus, DispatchMode, SubscriptionResponse,
};
use drasi_lib::config::SourceSubscriptionSettings;
use drasi_lib::context::SourceRuntimeContext;
use drasi_lib::wal::{CapacityPolicy, WalProvider};
use drasi_lib::{DrasiLib, DurabilityConfig, Query, RecoveryPolicy, Source, StorageBackendRef};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_wal_redb::RedbWalProvider;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

const SOURCE_ID: &str = "multi-q-source";
const QUERY_1: &str = "q1";
const QUERY_2: &str = "q2";
const QUERY_TEXT: &str = "MATCH (p:Person) RETURN p.personId AS id, p.name AS name";

fn durability_config() -> DurabilityConfig {
    DurabilityConfig {
        enabled: true,
        max_events: 64,
        capacity_policy: CapacityPolicy::RejectIncoming,
    }
}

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

async fn wait_for_query_count(core: &DrasiLib, query_id: &str, expected: usize) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(results) = core.get_query_results(query_id).await {
                if results.len() >= expected {
                    return Ok::<(), anyhow::Error>(());
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("timed out waiting for query '{query_id}' to reach {expected} rows"))?
}

/// Regression for Bug 1 (Silent Data Loss under Strict when WAL is pruned empty):
/// If the WAL was pruned past a resuming query's checkpoint leaving `events`
/// empty (`len == 0`, `counter > 0`), `start_query` under `Strict` MUST fail
/// with `PositionUnavailable` rather than returning `Ok(vec![])` and silently
/// skipping the pruned events. Under `AutoReset`, it must cleanly reset.
#[tokio::test]
async fn fully_pruned_wal_fails_strict_instead_of_silent_loss() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let wal_dir = tmp.path().join("wal");
    let rocks_dir = tmp.path().join("rocks");

    // Phase 1: Start query, commit seq 1, then shut down.
    {
        let wal = Arc::new(RedbWalProvider::new(&wal_dir));
        let rocks = Arc::new(RocksDbIndexProvider::new(&rocks_dir, false, false));
        let (source, handle) = ApplicationSource::new(
            SOURCE_ID,
            ApplicationSourceConfig {
                properties: HashMap::new(),
                durability: Some(durability_config()),
            },
        )?;
        let core = DrasiLib::builder()
            .with_id("bug1-strict-p1")
            .with_wal_provider(wal)
            .with_index_provider("persistent", rocks)
            .with_source(source)
            .with_query(
                Query::cypher(QUERY_1)
                    .query(QUERY_TEXT)
                    .from_source(SOURCE_ID)
                    .auto_start(false)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .build()
            .await?;

        core.start().await?;
        core.start_query(QUERY_1).await?;
        send_person(&handle, "p1", "Alice").await?;
        wait_for_query_count(&core, QUERY_1, 1).await?;
        core.shutdown().await?;
    }

    // Phase 2: Append seq 2 to WAL and prune ALL events (1..=2) so events table is empty.
    {
        let wal = RedbWalProvider::new(&wal_dir);
        wal.register(SOURCE_ID, durability_config().to_wal_config())
            .await?;
        let mut props = ElementPropertyMap::new();
        props.insert("personId", ElementValue::String("p2".into()));
        props.insert("name", ElementValue::String("Bob".into()));
        let change = SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(SOURCE_ID, "p2"),
                    labels: Arc::from(vec![Arc::from("Person")]),
                    effective_from: 0,
                },
                properties: props,
            },
        };
        assert_eq!(wal.append(SOURCE_ID, &change).await?, 2);
        wal.prune_up_to(SOURCE_ID, 2).await?;
        assert_eq!(wal.event_count(SOURCE_ID).await?, 0);
    }

    // Phase 3: Reopen with Strict recovery — starting QUERY_1 (checkpoint=1, WAL head=2,
    // events empty) MUST fail with PositionUnavailable, NOT silently succeed!
    {
        let wal = Arc::new(RedbWalProvider::new(&wal_dir));
        let rocks = Arc::new(RocksDbIndexProvider::new(&rocks_dir, false, false));
        let (source, _handle) = ApplicationSource::new(
            SOURCE_ID,
            ApplicationSourceConfig {
                properties: HashMap::new(),
                durability: Some(durability_config()),
            },
        )?;
        let core = DrasiLib::builder()
            .with_id("bug1-strict-p3")
            .with_wal_provider(wal)
            .with_index_provider("persistent", rocks)
            .with_source(source)
            .with_query(
                Query::cypher(QUERY_1)
                    .query(QUERY_TEXT)
                    .from_source(SOURCE_ID)
                    .auto_start(false)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .build()
            .await?;

        core.start().await?;
        let err = core
            .start_query(QUERY_1)
            .await
            .expect_err("Strict query MUST fail when WAL was pruned empty past its checkpoint");
        let msg = err.to_string();
        assert!(
            msg.contains("PositionUnavailable") || msg.contains("Strict"),
            "expected PositionUnavailable/Strict error, got: {msg}"
        );
        core.shutdown().await?;
    }

    // Phase 4: Reopen same state with AutoReset — because subscribe_with_replay now maps
    // WalError::PositionUnavailable -> SourceError::PositionUnavailable, AutoReset fires
    // cleanly and recovers the query!
    {
        let wal = Arc::new(RedbWalProvider::new(&wal_dir));
        let rocks = Arc::new(RocksDbIndexProvider::new(&rocks_dir, false, false));
        let (source, handle) = ApplicationSource::new(
            SOURCE_ID,
            ApplicationSourceConfig {
                properties: HashMap::new(),
                durability: Some(durability_config()),
            },
        )?;
        let core = DrasiLib::builder()
            .with_id("bug1-autoreset-p4")
            .with_wal_provider(wal)
            .with_index_provider("persistent", rocks)
            .with_source(source)
            .with_query(
                Query::cypher(QUERY_1)
                    .query(QUERY_TEXT)
                    .from_source(SOURCE_ID)
                    .auto_start(false)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                    .with_recovery_policy(RecoveryPolicy::AutoReset)
                    .build(),
            )
            .build()
            .await?;

        core.start().await?;
        core.start_query(QUERY_1).await?;
        send_person(&handle, "p3", "Carol").await?;
        wait_for_query_count(&core, QUERY_1, 1).await?;
        core.shutdown().await?;
    }

    Ok(())
}

/// Thin `Source` wrapper around `Arc<ApplicationSource>` so tests can retain a
/// handle to synchronously invoke `prune_confirmed_wal()` at deterministic points.
struct SharedApplicationSource(Arc<ApplicationSource>);

#[async_trait]
impl Source for SharedApplicationSource {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn type_name(&self) -> &str {
        self.0.type_name()
    }
    fn properties(&self) -> HashMap<String, serde_json::Value> {
        self.0.properties()
    }
    fn dispatch_mode(&self) -> DispatchMode {
        self.0.dispatch_mode()
    }
    fn auto_start(&self) -> bool {
        self.0.auto_start()
    }
    fn supports_replay(&self) -> bool {
        self.0.supports_replay()
    }
    async fn start(&self) -> Result<()> {
        self.0.start().await
    }
    async fn stop(&self) -> Result<()> {
        self.0.stop().await
    }
    async fn status(&self) -> ComponentStatus {
        self.0.status().await
    }
    async fn subscribe(
        &self,
        settings: SourceSubscriptionSettings,
    ) -> Result<SubscriptionResponse> {
        self.0.subscribe(settings).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self.0.as_any()
    }
    async fn deprovision(&self) -> Result<()> {
        self.0.deprovision().await
    }
    async fn initialize(&self, context: SourceRuntimeContext) {
        self.0.initialize(context).await;
    }
    async fn set_bootstrap_provider(&self, provider: Box<dyn BootstrapProvider + 'static>) {
        self.0.set_bootstrap_provider(provider).await;
    }
    async fn remove_position_handle(&self, query_id: &str) {
        self.0.remove_position_handle(query_id).await;
    }
    async fn on_startup_begin(&self) {
        self.0.on_startup_begin().await;
    }
    async fn on_subscriptions_complete(&self) {
        self.0.on_subscriptions_complete().await;
    }
}

/// Regression for Bug 4 (Stopped Persistent Query Loses WAL Protection):
/// Pausing `q2` via `stop_query` while `q1` continues processing must keep `q2`'s
/// position handle pinned in the source watermark so a synchronized WAL prune pass
/// may delete sequence 1 (confirmed by both) while preserving sequences 2 and 3.
/// Removing `q2` via `remove_query` must release the handle so a subsequent prune
/// pass advances past `q2`'s old checkpoint.
#[tokio::test]
async fn stopped_persistent_query_protects_wal_and_remove_releases_it() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let wal = Arc::new(RedbWalProvider::new(tmp.path().join("wal")));
    let rocks = Arc::new(RocksDbIndexProvider::new(
        tmp.path().join("rocks"),
        false,
        false,
    ));

    let (source, handle) = ApplicationSource::new(
        SOURCE_ID,
        ApplicationSourceConfig {
            properties: HashMap::new(),
            durability: Some(durability_config()),
        },
    )?;
    let source = Arc::new(source);

    let core = DrasiLib::builder()
        .with_id("bug4-stopped-query")
        .with_wal_provider(wal.clone())
        .with_index_provider("persistent", rocks)
        .with_source(SharedApplicationSource(source.clone()))
        .with_query(
            Query::cypher(QUERY_1)
                .query(QUERY_TEXT)
                .from_source(SOURCE_ID)
                .auto_start(true)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build(),
        )
        .with_query(
            Query::cypher(QUERY_2)
                .query(QUERY_TEXT)
                .from_source(SOURCE_ID)
                .auto_start(true)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build(),
        )
        .build()
        .await?;

    core.start().await?;

    // Both queries process event 1.
    send_person(&handle, "p1", "Alice").await?;
    wait_for_query_count(&core, QUERY_1, 1).await?;
    wait_for_query_count(&core, QUERY_2, 1).await?;

    // Pause q2 while q1 keeps running.
    core.stop_query(QUERY_2).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if core.get_query_status(QUERY_2).await? == ComponentStatus::Stopped {
                return Ok::<(), anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;

    // Events 2 and 3 arrive; q1 processes them.
    send_person(&handle, "p2", "Bob").await?;
    send_person(&handle, "p3", "Carol").await?;
    wait_for_query_count(&core, QUERY_1, 3).await?;

    // Force a real WAL prune pass while q2 is stopped: seq 1 (confirmed by both
    // q1 and q2) may be deleted, but seqs 2 and 3 MUST survive for q2's replay.
    let _ = source.prune_confirmed_wal().await?;
    let remaining: Vec<u64> = wal
        .read_from(SOURCE_ID, 2)
        .await?
        .into_iter()
        .map(|(s, _)| s)
        .collect();
    assert_eq!(
        remaining,
        vec![2, 3],
        "WAL prune must preserve sequences 2..=3 while q2 is stopped at seq 1"
    );

    // Restart q2 — must replay events 2 and 3 cleanly without PositionUnavailable!
    core.start_query(QUERY_2).await?;
    wait_for_query_count(&core, QUERY_2, 3).await?;

    // Now stop and REMOVE q2; advance q1 to seq 4; verify a forced prune pass
    // advances all the way through seq 4 because q2's handle was released.
    core.stop_query(QUERY_2).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if core.get_query_status(QUERY_2).await? == ComponentStatus::Stopped {
                return Ok::<(), anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await??;
    core.remove_query(QUERY_2).await?;
    send_person(&handle, "p4", "Dave").await?;
    wait_for_query_count(&core, QUERY_1, 4).await?;

    let pruned_after_remove = source.prune_confirmed_wal().await?;
    assert!(
        pruned_after_remove >= 1,
        "pruning must advance after removed query releases its handle"
    );
    assert_eq!(
        wal.event_count(SOURCE_ID).await?,
        0,
        "WAL must be fully prunable up to q1's seq 4 after q2 is removed"
    );

    core.shutdown().await?;
    Ok(())
}

/// Gate-controlled bootstrap provider to hold `q2` in `Bootstrapping` (handle = u64::MAX)
/// while `q1` commits live events.
struct GatedBootstrap {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl BootstrapProvider for GatedBootstrap {
    async fn bootstrap(
        &self,
        _request: BootstrapRequest,
        _context: &BootstrapContext,
        _event_tx: BootstrapEventSender,
        _settings: Option<&SourceSubscriptionSettings>,
    ) -> Result<BootstrapResult> {
        self.started.notify_one();
        self.release.notified().await;
        Ok(BootstrapResult {
            event_count: 0,
            source_position: None,
        })
    }
}

/// Regression for Bug 3 (Bootstrapping / Unconfirmed Sibling Query Invisible to Watermark):
/// While `q2` is held inside bootstrap (position handle = `u64::MAX`), `q1` advancing to
/// seq 2 and running a synchronized prune pass must NOT delete seq 1..=2. Once `q2`
/// finishes bootstrap and confirms seq 2, a subsequent prune pass must advance.
#[tokio::test]
async fn bootstrapping_sibling_query_blocks_wal_pruning() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let wal = Arc::new(RedbWalProvider::new(tmp.path().join("wal")));
    let rocks = Arc::new(RocksDbIndexProvider::new(
        tmp.path().join("rocks"),
        false,
        false,
    ));

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let (source, handle) = ApplicationSource::new(
        SOURCE_ID,
        ApplicationSourceConfig {
            properties: HashMap::new(),
            durability: Some(durability_config()),
        },
    )?;
    source
        .set_bootstrap_provider(Box::new(GatedBootstrap {
            started: started.clone(),
            release: release.clone(),
        }))
        .await;
    let source = Arc::new(source);

    let core = DrasiLib::builder()
        .with_id("bug3-bootstrapping-sibling")
        .with_wal_provider(wal.clone())
        .with_index_provider("persistent", rocks)
        .with_source(SharedApplicationSource(source.clone()))
        .with_query(
            Query::cypher(QUERY_1)
                .query(QUERY_TEXT)
                .from_source(SOURCE_ID)
                .auto_start(false)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build(),
        )
        .with_query(
            Query::cypher(QUERY_2)
                .query(QUERY_TEXT)
                .from_source(SOURCE_ID)
                .auto_start(false)
                .enable_bootstrap(true)
                .with_storage_backend(StorageBackendRef::Named("persistent".into()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build(),
        )
        .build()
        .await?;

    core.start().await?;
    // Start q1 (non-bootstrapping) and q2 (bootstrapping, gated).
    core.start_query(QUERY_1).await?;
    core.start_query(QUERY_2).await?;
    tokio::time::timeout(Duration::from_secs(5), started.notified()).await?;

    // q1 processes 2 events while q2 is still held in bootstrap (handle == u64::MAX).
    send_person(&handle, "p1", "Alice").await?;
    send_person(&handle, "p2", "Bob").await?;
    wait_for_query_count(&core, QUERY_1, 2).await?;

    // Synchronize a real prune attempt BEFORE releasing q2's bootstrap gate:
    // q2's unconfirmed u64::MAX handle MUST block all pruning.
    let pruned_while_bootstrapping = source.prune_confirmed_wal().await?;
    assert_eq!(
        pruned_while_bootstrapping, 0,
        "WAL pruning must not delete events while sibling q2 is bootstrapping (u64::MAX)"
    );
    assert_eq!(wal.event_count(SOURCE_ID).await?, 2);
    assert_eq!(wal.oldest_sequence(SOURCE_ID).await?, Some(1));

    // Release q2's bootstrap; q2 must receive both buffered events cleanly.
    release.notify_one();
    wait_for_query_count(&core, QUERY_2, 2).await?;

    // Once both q1 and q2 have confirmed seq 2, a synchronized prune pass succeeds.
    let pruned_after_confirm = source.prune_confirmed_wal().await?;
    assert_eq!(pruned_after_confirm, 2);
    assert_eq!(wal.event_count(SOURCE_ID).await?, 0);

    core.shutdown().await?;
    Ok(())
}
