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

//! High-concurrency and adversarial stress tests for running Drasi with ONLY
//! Redis or Microsoft Garnet as the durability provider.
//!
//! Run with:
//! `cargo test -p lib-integration-tests --test garnet_durability_stress -- --ignored --nocapture`

#![allow(clippy::unwrap_used)]

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::evaluation::functions::aggregation::ValueAccumulator;
use drasi_core::interface::{
    CreatedIndexes, IndexBackendPlugin, IndexError, LiveResultsWriter, ResultKey, ResultOwner,
    RowMutation, SessionGuard,
};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_index_garnet::GarnetIndexProvider;
use drasi_lib::channels::{ComponentStatus, QueryResult, ResultDiff};
use drasi_lib::reactions::BootstrapContext;
use drasi_lib::wal::WalProvider;
use drasi_lib::{
    CapacityPolicy, DrasiLib, DurabilityConfig, Query, Reaction, ReactionBase, ReactionBaseParams,
    ReactionCheckpoint, ReactionRecoveryPolicy, ReactionRuntimeContext, RecoveryPolicy,
    StateStoreProvider, StorageBackendRef, WriteAheadLogConfig,
};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_state_store_garnet::GarnetStateStoreProvider;
use drasi_wal_garnet::GarnetWalProvider;
use shared_tests::redis_helpers::{setup_garnet, setup_redis, GarnetGuard, RedisGuard};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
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

fn make_order_change(
    source_id: &str,
    id: &str,
    customer: &str,
    amount: i64,
    op: &str,
) -> SourceChange {
    let mut props = ElementPropertyMap::new();
    props.insert("orderId", ElementValue::String(Arc::from(id)));
    props.insert("customer", ElementValue::String(Arc::from(customer)));
    props.insert("amount", ElementValue::Integer(amount));
    let metadata = ElementMetadata {
        reference: ElementReference::new(source_id, id),
        labels: Arc::from(vec![Arc::from("Order")]),
        effective_from: 1000,
    };
    match op {
        "insert" => SourceChange::Insert {
            element: Element::Node {
                metadata,
                properties: props,
            },
        },
        "update" => SourceChange::Update {
            element: Element::Node {
                metadata,
                properties: props,
            },
        },
        "delete" => SourceChange::Delete { metadata },
        other => panic!("unexpected op {other}"),
    }
}

// ─── Stress 1: High-concurrency WAL storm + large chunked replay + leak check ───

async fn stress_wal_concurrency_and_large_replay(label: &str, url: &str) -> Result<()> {
    let started = Instant::now();
    let prefix = format!("stress-wal-{}", Uuid::new_v4());
    let provider: Arc<dyn WalProvider> = Arc::new(
        GarnetWalProvider::connect(url)
            .await?
            .with_key_prefix(&prefix),
    );

    // 1A. Large replay (> 4x READ_CHUNK_SIZE = 512) + massive single prune
    let large_src = "large_replay";
    provider
        .register(
            large_src,
            WriteAheadLogConfig {
                max_events: 5_000,
                capacity_policy: CapacityPolicy::RejectIncoming,
            },
        )
        .await?;

    let total_events: usize = 2_400;
    let writers = 12;
    let per_writer = total_events / writers;
    let mut handles = Vec::new();
    for w in 0..writers {
        let p = provider.clone();
        handles.push(tokio::spawn(async move {
            let mut seqs = Vec::with_capacity(per_writer);
            for i in 0..per_writer {
                let id = format!("w{w}-e{i}");
                let seq = p
                    .append(
                        large_src,
                        &make_order_change(large_src, &id, "c1", i as i64, "insert"),
                    )
                    .await
                    .unwrap();
                seqs.push(seq);
            }
            seqs
        }));
    }

    let mut all_seqs = Vec::with_capacity(total_events);
    for h in handles {
        all_seqs.extend(h.await?);
    }
    all_seqs.sort();
    assert_eq!(all_seqs.len(), total_events);
    assert_eq!(*all_seqs.first().unwrap(), 1);
    assert_eq!(*all_seqs.last().unwrap(), total_events as u64);
    all_seqs.dedup();
    assert_eq!(
        all_seqs.len(),
        total_events,
        "duplicate WAL sequences allocated!"
    );

    // Read all 2,400 events across multiple HMGET chunks
    let replayed = provider.read_from(large_src, 1).await?;
    assert_eq!(replayed.len(), total_events);
    for (idx, (seq, _)) in replayed.iter().enumerate() {
        assert_eq!(*seq, (idx + 1) as u64);
    }

    // Prune first 1,800 in one call and verify Hash vs Sorted Set stay strictly in sync
    let pruned = provider.prune_up_to(large_src, 1_800).await?;
    assert_eq!(pruned, 1_800);
    assert_eq!(provider.event_count(large_src).await?, 600);
    assert_eq!(provider.oldest_sequence(large_src).await?, Some(1_801));

    // Verify no orphaned fields leaked in Redis/Garnet hash
    let client = redis::Client::open(url)?;
    let mut raw_conn = client.get_multiplexed_async_connection().await?;
    let zcard: usize = redis::cmd("ZCARD")
        .arg(format!("{prefix}:wal:{{{large_src}}}:index"))
        .query_async(&mut raw_conn)
        .await?;
    let hlen: usize = redis::cmd("HLEN")
        .arg(format!("{prefix}:wal:{{{large_src}}}:events"))
        .query_async(&mut raw_conn)
        .await?;
    assert_eq!(zcard, 600);
    assert_eq!(
        hlen, 600,
        "WAL events hash leaked orphaned entries after prune"
    );

    // 1B. Concurrent writers + readers + pruners under OverwriteOldest cap
    let storm_src = "storm_overwrite";
    let cap: u64 = 64;
    provider
        .register(
            storm_src,
            WriteAheadLogConfig {
                max_events: cap,
                capacity_policy: CapacityPolicy::OverwriteOldest,
            },
        )
        .await?;

    let done = Arc::new(AtomicBool::new(false));
    let mut writer_handles = Vec::new();
    for w in 0..8 {
        let p = provider.clone();
        writer_handles.push(tokio::spawn(async move {
            for i in 0..100 {
                let id = format!("s{w}-{i}");
                let seq = p
                    .append(
                        storm_src,
                        &make_order_change(storm_src, &id, "c2", i, "insert"),
                    )
                    .await
                    .unwrap();
                assert!(seq > 0);
            }
        }));
    }

    let reader_p = provider.clone();
    let reader_done = done.clone();
    let reader_handle = tokio::spawn(async move {
        let mut reads = 0usize;
        while !reader_done.load(Ordering::Relaxed) {
            if let Some(oldest) = reader_p.oldest_sequence(storm_src).await.unwrap() {
                // Concurrent eviction may advance oldest between oldest_sequence and read_from,
                // so PositionUnavailable is expected and valid; any StorageError/missing payload is a BUG!
                match reader_p.read_from(storm_src, oldest).await {
                    Ok(events) => {
                        for pair in events.windows(2) {
                            assert!(pair[0].0 < pair[1].0, "WAL read_from not strictly ordered");
                        }
                        reads += 1;
                    }
                    Err(drasi_lib::WalError::PositionUnavailable { .. }) => {
                        reads += 1;
                    }
                    Err(e) => panic!("unexpected WAL read error under contention: {e:?}"),
                }
            }
            tokio::task::yield_now().await;
        }
        reads
    });

    for h in writer_handles {
        h.await?;
    }
    done.store(true, Ordering::Relaxed);
    let read_iters = reader_handle.await?;

    assert_eq!(provider.head_sequence(storm_src).await?, 800);
    assert_eq!(provider.event_count(storm_src).await?, cap);
    assert_eq!(
        provider.oldest_sequence(storm_src).await?,
        Some(800 - cap + 1)
    );

    let zcard: usize = redis::cmd("ZCARD")
        .arg(format!("{prefix}:wal:{{{storm_src}}}:index"))
        .query_async(&mut raw_conn)
        .await?;
    let hlen: usize = redis::cmd("HLEN")
        .arg(format!("{prefix}:wal:{{{storm_src}}}:events"))
        .query_async(&mut raw_conn)
        .await?;
    assert_eq!(zcard as u64, cap);
    assert_eq!(
        hlen as u64, cap,
        "WAL events hash leaked entries under OverwriteOldest"
    );

    // 1C. Reopen with fresh provider instance and shrink capacity from 600 -> 32 in one shot
    let reopened = GarnetWalProvider::connect(url)
        .await?
        .with_key_prefix(&prefix);
    reopened
        .register(
            large_src,
            WriteAheadLogConfig {
                max_events: 32,
                capacity_policy: CapacityPolicy::OverwriteOldest,
            },
        )
        .await?;
    let next = reopened
        .append(
            large_src,
            &make_order_change(large_src, "after-shrink", "c1", 999, "insert"),
        )
        .await?;
    assert_eq!(next, (total_events + 1) as u64);
    assert_eq!(reopened.event_count(large_src).await?, 32);
    let zcard: usize = redis::cmd("ZCARD")
        .arg(format!("{prefix}:wal:{{{large_src}}}:index"))
        .query_async(&mut raw_conn)
        .await?;
    let hlen: usize = redis::cmd("HLEN")
        .arg(format!("{prefix}:wal:{{{large_src}}}:events"))
        .query_async(&mut raw_conn)
        .await?;
    assert_eq!(zcard, 32);
    assert_eq!(hlen, 32);

    reopened.delete_wal(large_src).await?;
    provider.delete_wal(storm_src).await?;

    eprintln!(
        "[{label}] WAL stress PASSED in {:?} (2400-event replay + 800 concurrent overwrites + {read_iters} concurrent reads)",
        started.elapsed()
    );
    Ok(())
}

// ─── Stress 2: StateStoreProvider contention, large batches, large blobs ───

async fn stress_state_store_contention(label: &str, url: &str) -> Result<()> {
    let started = Instant::now();
    let prefix = format!("stress-ss-{}", Uuid::new_v4());
    let store: Arc<dyn StateStoreProvider> = Arc::new(
        GarnetStateStoreProvider::connect(url)
            .await?
            .with_key_prefix(&prefix),
    );

    // 2A. Large batch set_many / get_many / delete_many (2,000 keys)
    let keys: Vec<String> = (0..2_000).map(|i| format!("batch-key-{i:04}")).collect();
    let vals: Vec<Vec<u8>> = (0..2_000)
        .map(|i| format!("payload-{i:04}-{}", "x".repeat(64)).into_bytes())
        .collect();
    let entries: Vec<(&str, &[u8])> = keys
        .iter()
        .zip(vals.iter())
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
    store.set_many("bulk", &entries).await?;
    assert_eq!(store.key_count("bulk").await?, 2_000);

    let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let fetched = store.get_many("bulk", &key_refs).await?;
    assert_eq!(fetched.len(), 2_000);
    for (k, v) in keys.iter().zip(vals.iter()) {
        assert_eq!(fetched.get(k), Some(v));
    }

    let del_count = store.delete_many("bulk", &key_refs[..1_500]).await?;
    assert_eq!(del_count, 1_500);
    assert_eq!(store.key_count("bulk").await?, 500);
    let cleared = store.clear_store("bulk").await?;
    assert_eq!(cleared, 500);
    assert!(!store.store_exists("bulk").await?);

    // 2B. Large binary blobs (256 KiB each)
    let blob: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    store.set("blobs", "big1", blob.clone()).await?;
    assert_eq!(store.get("blobs", "big1").await?, Some(blob));
    store.clear_store("blobs").await?;

    // 2C. 16 concurrent tasks hammering 8 partitions with mixed ops
    let mut handles = Vec::new();
    for t in 0..16usize {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            let partition = format!("part-{}", t % 8);
            for i in 0..100usize {
                let k = format!("t{t}-k{i}");
                let v = format!("t{t}-v{i}").into_bytes();
                s.set(&partition, &k, v.clone()).await.unwrap();
                assert!(s.contains_key(&partition, &k).await.unwrap());
                assert_eq!(s.get(&partition, &k).await.unwrap(), Some(v));
                if i % 3 == 0 {
                    assert!(s.delete(&partition, &k).await.unwrap());
                    assert!(!s.contains_key(&partition, &k).await.unwrap());
                }
            }
        }));
    }
    for h in handles {
        h.await?;
    }

    // Each task left 66 keys (100 - 34 deleted where i % 3 == 0), 2 tasks per partition => 132 keys/partition
    for p in 0..8 {
        let part = format!("part-{p}");
        assert_eq!(store.key_count(&part).await?, 132);
        assert_eq!(store.clear_store(&part).await?, 132);
    }

    // Redis 7 has RDB enabled by default (SAVE succeeds); default Garnet runs
    // without --aof so sync() reports StorageError instead of falsely succeeding.
    if label == "redis" {
        store.sync().await?;
    } else {
        assert!(matches!(
            store.sync().await,
            Err(drasi_lib::StateStoreError::StorageError(_))
        ));
    }
    eprintln!(
        "[{label}] StateStore stress PASSED in {:?} (2000-key batch + 256KiB blob + 16 concurrent workers)",
        started.elapsed()
    );
    Ok(())
}

// ─── Stress 3: Cached index thrashing + repeated rollbacks under eviction pressure ───

async fn stress_cached_index_eviction_and_rollback(label: &str, url: &str) -> Result<()> {
    let started = Instant::now();
    let qid = format!("stress-cache-{}", Uuid::new_v4());
    // Tiny LRU cache (16) with 80 active elements -> constant eviction pressure
    let provider = GarnetIndexProvider::new(url, Some(16), false);
    let created = provider.create_indexes(&qid).await?;
    let set = &created.set;

    let mut truth: BTreeMap<usize, i64> = BTreeMap::new();
    let mut acc_truth: i64 = 0;

    for iter in 0..250usize {
        let key_id = iter % 80;
        let new_val = (iter as i64) * 7 + 1;
        let should_rollback = iter % 3 == 1;

        let mut props = ElementPropertyMap::new();
        props.insert("v", ElementValue::Integer(new_val));
        let elem = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("src", &format!("e{key_id}")),
                labels: Arc::from(vec![Arc::from("N")]),
                effective_from: 1000 + iter as u64,
            },
            properties: props,
        };

        let guard = SessionGuard::begin(set.session_control.clone()).await?;
        set.element_index.set_element(&elem, &vec![]).await?;
        set.result_index
            .set(
                ResultKey::InputHash(777),
                ResultOwner::Function(1),
                Some(ValueAccumulator::Count {
                    value: acc_truth + 1,
                }),
            )
            .await?;

        if should_rollback {
            drop(guard);
        } else {
            guard.commit().await?;
            truth.insert(key_id, new_val);
            acc_truth += 1;
        }
    }

    // Verify every single element & accumulator matches ground truth
    let guard = SessionGuard::begin(set.session_control.clone()).await?;
    for key_id in 0..80usize {
        let elem_ref = ElementReference::new("src", &format!("e{key_id}"));
        let got = set.element_index.get_element(&elem_ref).await?;
        match truth.get(&key_id) {
            Some(expected) => {
                let elem = got.expect("committed element missing");
                assert_eq!(
                    elem.get_property("v"),
                    &ElementValue::Integer(*expected),
                    "mismatch for e{key_id}"
                );
            }
            None => assert!(got.is_none(), "rolled-back element e{key_id} leaked!"),
        }
    }
    let got_acc = set
        .result_index
        .get(&ResultKey::InputHash(777), &ResultOwner::Function(1))
        .await?;
    assert!(
        matches!(got_acc, Some(ValueAccumulator::Count { value }) if value == acc_truth),
        "expected accumulator {acc_truth}, got {got_acc:?}"
    );
    guard.commit().await?;

    set.element_index.clear().await?;
    set.result_index.clear().await?;
    eprintln!(
        "[{label}] Cached index thrash/rollback stress PASSED in {:?} (250 txns, cache=16, 80 keys)",
        started.elapsed()
    );
    Ok(())
}

// ─── Stress 4: End-to-end DrasiLib aggregation pipeline with multi-restart + fault injection ───

struct StateTrackingReaction {
    base: ReactionBase,
    /// Reconstructs live rows strictly from received diffs + bootstrap snapshot.
    rows: Arc<Mutex<HashMap<u64, serde_json::Value>>>,
    last_seq: Arc<AtomicU64>,
    diff_count: Arc<AtomicUsize>,
    bootstrap_count: Arc<AtomicUsize>,
}

impl StateTrackingReaction {
    fn new(
        id: &str,
        query_id: &str,
        rows: Arc<Mutex<HashMap<u64, serde_json::Value>>>,
        last_seq: Arc<AtomicU64>,
        diff_count: Arc<AtomicUsize>,
        bootstrap_count: Arc<AtomicUsize>,
    ) -> Self {
        let params = ReactionBaseParams::new(id, vec![query_id.to_string()])
            .with_recovery_policy(ReactionRecoveryPolicy::Strict)
            .with_auto_start(true);
        Self {
            base: ReactionBase::new(params),
            rows,
            last_seq,
            diff_count,
            bootstrap_count,
        }
    }
}

#[async_trait]
impl Reaction for StateTrackingReaction {
    fn id(&self) -> &str {
        self.base.get_id()
    }
    fn type_name(&self) -> &str {
        "stress-tracking"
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
            .set_status(ComponentStatus::Running, Some("running".into()))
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
        let prev = self.last_seq.load(Ordering::SeqCst);
        assert!(
            result.sequence > prev,
            "reaction '{}' saw out-of-order or duplicate sequence {} after {}",
            self.id(),
            result.sequence,
            prev
        );

        {
            let mut rows = self.rows.lock().unwrap();
            for diff in &result.results {
                match diff {
                    ResultDiff::Add {
                        data,
                        row_signature,
                    } => {
                        rows.insert(*row_signature, data.clone());
                    }
                    ResultDiff::Update {
                        after,
                        row_signature,
                        ..
                    } => {
                        rows.insert(*row_signature, after.clone());
                    }
                    ResultDiff::Delete { row_signature, .. } => {
                        rows.remove(row_signature);
                    }
                    ResultDiff::Aggregation {
                        after,
                        row_signature,
                        ..
                    } => {
                        rows.insert(*row_signature, after.clone());
                    }
                    ResultDiff::Noop => {}
                }
            }
        }

        let config_hash = self
            .base
            .read_checkpoint(&result.query_id)
            .await?
            .map(|cp| cp.config_hash)
            .unwrap_or(0);
        self.base
            .write_checkpoint(
                &result.query_id,
                &ReactionCheckpoint {
                    sequence: result.sequence,
                    config_hash,
                },
            )
            .await?;

        self.last_seq.store(result.sequence, Ordering::SeqCst);
        self.diff_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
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
    async fn bootstrap(&self, context: BootstrapContext) -> Result<()> {
        let snap = context
            .fetch_snapshot()
            .await
            .map_err(|e| anyhow::anyhow!("bootstrap snapshot: {e}"))?;
        let seq = snap.as_of_sequence;
        let keyed = snap.collect_keyed_vec().await;
        let mut rows = self.rows.lock().unwrap();
        rows.clear();
        for (sig, val) in keyed {
            rows.insert(sig, val);
        }
        self.last_seq.store(seq, Ordering::SeqCst);
        self.bootstrap_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct PeriodicFaultLiveResults {
    inner: Arc<dyn LiveResultsWriter>,
    fail_on_call: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    fired: Arc<AtomicBool>,
}

#[async_trait]
impl LiveResultsWriter for PeriodicFaultLiveResults {
    async fn apply_mutations(
        &self,
        query_id: &str,
        mutations: &[RowMutation<'_>],
    ) -> std::result::Result<(), IndexError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        let target = self.fail_on_call.load(Ordering::SeqCst);
        if target > 0 && n == target {
            self.fired.store(true, Ordering::SeqCst);
            return Err(IndexError::other(std::io::Error::other(format!(
                "injected stress fault on live-results call #{n}"
            ))));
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

struct FaultableGarnetProvider {
    inner: GarnetIndexProvider,
    fail_on_call: Arc<AtomicUsize>,
    fired: Arc<AtomicBool>,
}

#[async_trait]
impl IndexBackendPlugin for FaultableGarnetProvider {
    async fn create_indexes(
        &self,
        query_id: &str,
    ) -> std::result::Result<CreatedIndexes, IndexError> {
        let mut created = self.inner.create_indexes(query_id).await?;
        if let Some(live) = created.live_results_writer.take() {
            created.live_results_writer = Some(Arc::new(PeriodicFaultLiveResults {
                inner: live,
                fail_on_call: self.fail_on_call.clone(),
                calls: Arc::new(AtomicUsize::new(0)),
                fired: self.fired.clone(),
            }));
        }
        Ok(created)
    }
    fn is_volatile(&self) -> bool {
        self.inner.is_volatile()
    }
}

async fn send_order(
    handle: &ApplicationSourceHandle,
    id: &str,
    customer: &str,
    amount: i64,
    op: &str,
) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("orderId", id)
        .with_string("customer", customer)
        .with_integer("amount", amount)
        .build();
    match op {
        "insert" => handle
            .send_node_insert(id, vec!["Order"], props)
            .await
            .map_err(|e| anyhow::anyhow!("{e}")),
        "update" => handle
            .send_node_update(id, vec!["Order"], props)
            .await
            .map_err(|e| anyhow::anyhow!("{e}")),
        "delete" => handle
            .send_delete(id, vec!["Order"])
            .await
            .map_err(|e| anyhow::anyhow!("{e}")),
        other => panic!("unexpected op {other}"),
    }
}

async fn stress_e2e_multi_restart_and_faults(label: &str, url: &str) -> Result<()> {
    let started = Instant::now();
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("stress-e2e-{run_id}");
    let source_id = format!("orders_{}", run_id.replace('-', ""));
    let query_id = format!("q-orders-{run_id}");
    let rx1_id = format!("rx1-{run_id}");
    let rx2_id = format!("rx2-{run_id}");

    // Continuous aggregation query (sum + count per customer)
    let agg_query = "MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orderCount, sum(o.amount) AS totalAmount";
    let durability = DurabilityConfig {
        enabled: true,
        max_events: 2_000,
        capacity_policy: CapacityPolicy::RejectIncoming,
    };

    // Ground truth model: customer -> (order_id -> amount)
    let mut expected_orders: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    let customers = ["acme", "beta", "cobalt", "delta", "echo", "foxtrot"];

    let rx1_rows = Arc::new(Mutex::new(HashMap::new()));
    let rx1_seq = Arc::new(AtomicU64::new(0));
    let rx1_diffs = Arc::new(AtomicUsize::new(0));
    let rx1_bootstraps = Arc::new(AtomicUsize::new(0));

    let rx2_rows = Arc::new(Mutex::new(HashMap::new()));
    let rx2_seq = Arc::new(AtomicU64::new(0));
    let rx2_diffs = Arc::new(AtomicUsize::new(0));
    let rx2_bootstraps = Arc::new(AtomicUsize::new(0));

    let mut expected_total_changes: u64 = 0;

    // 4 phases:
    // - Phase 0: Live stream 200 inserts + 100 updates + 40 deletes (340 events)
    // - Offline gap 0->1: Inject 120 events directly into GarnetWalProvider while DrasiLib is down
    // - Phase 1: Restart, replay 120 WAL events, then stream 150 more live updates/inserts
    // - Phase 2: Inject a mid-stream persistence fault on call #25 -> rollback -> shut down -> recover
    // - Phase 3: Final restart, drain all remaining WAL events, stream 100 more -> verify exact match
    for phase in 0..4usize {
        let fail_on_call = Arc::new(AtomicUsize::new(if phase == 2 { 25 } else { 0 }));
        let fault_fired = Arc::new(AtomicBool::new(false));

        let (source, handle) = ApplicationSource::new(
            &source_id,
            ApplicationSourceConfig {
                properties: HashMap::new(),
                durability: Some(durability.clone()),
            },
        )?;
        let rx1 = StateTrackingReaction::new(
            &rx1_id,
            &query_id,
            rx1_rows.clone(),
            rx1_seq.clone(),
            rx1_diffs.clone(),
            rx1_bootstraps.clone(),
        );
        let rx2 = StateTrackingReaction::new(
            &rx2_id,
            &query_id,
            rx2_rows.clone(),
            rx2_seq.clone(),
            rx2_diffs.clone(),
            rx2_bootstraps.clone(),
        );

        let index_provider = FaultableGarnetProvider {
            inner: GarnetIndexProvider::new(url, Some(64), false),
            fail_on_call: fail_on_call.clone(),
            fired: fault_fired.clone(),
        };

        let core = DrasiLib::builder()
            .with_id(format!("stress-e2e-p{phase}"))
            .with_source(source)
            .with_query(
                Query::cypher(&query_id)
                    .query(agg_query)
                    .from_source(&source_id)
                    .auto_start(true)
                    .enable_bootstrap(false)
                    .with_outbox_capacity(2_000)
                    .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                    .with_recovery_policy(RecoveryPolicy::Strict)
                    .build(),
            )
            .with_reaction(rx1)
            .with_reaction(rx2)
            .with_index_provider("garnet", Arc::new(index_provider))
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(url)?.with_key_prefix(&prefix),
            ))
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

        match phase {
            0 => {
                // 200 inserts
                for i in 0..200usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    let amt = ((i % 25) + 1) as i64 * 10;
                    send_order(&handle, &id, cust, amt, "insert").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .insert(id, amt);
                    expected_total_changes += 1;
                }
                // 100 updates
                for i in 0..100usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    let amt = ((i % 25) + 1) as i64 * 15;
                    send_order(&handle, &id, cust, amt, "update").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .insert(id, amt);
                    expected_total_changes += 1;
                }
                // 40 deletes
                for i in 160..200usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    send_order(&handle, &id, cust, 0, "delete").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .remove(&id);
                    expected_total_changes += 1;
                }
            }
            1 => {
                // Wait for the 120 offline WAL events to be replayed, then send 150 more live
                for i in 200..300usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    let amt = ((i % 19) + 1) as i64 * 20;
                    send_order(&handle, &id, cust, amt, "insert").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .insert(id, amt);
                    expected_total_changes += 1;
                }
                for i in 200..250usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    let amt = ((i % 19) + 1) as i64 * 25;
                    send_order(&handle, &id, cust, amt, "update").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .insert(id, amt);
                    expected_total_changes += 1;
                }
            }
            2 => {
                // Stream 60 events; call #25 will fault & roll back the query session.
                // All 60 are durably written to GarnetWalProvider so Phase 3 recovers the remainder!
                for i in 300..360usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    let amt = ((i % 13) + 1) as i64 * 30;
                    send_order(&handle, &id, cust, amt, "insert").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .insert(id, amt);
                    expected_total_changes += 1;
                }
                timeout(Duration::from_secs(20), async {
                    while !fault_fired.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    // Let remaining WAL writes settle
                    tokio::time::sleep(Duration::from_millis(150)).await;
                })
                .await
                .context("expected phase-2 fault to fire")?;
            }
            3 => {
                // Stream final 100 events (50 inserts + 50 deletes) after recovering phase-2 fault
                for i in 360..410usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    let amt = ((i % 11) + 1) as i64 * 50;
                    send_order(&handle, &id, cust, amt, "insert").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .insert(id, amt);
                    expected_total_changes += 1;
                }
                for i in 0..50usize {
                    let id = format!("ord-{i:04}");
                    let cust = customers[i % customers.len()];
                    send_order(&handle, &id, cust, 0, "delete").await?;
                    expected_orders
                        .entry(cust.to_string())
                        .or_default()
                        .remove(&id);
                    expected_total_changes += 1;
                }
            }
            _ => unreachable!(),
        }

        if phase != 2 {
            // Wait until query AND BOTH durable reactions have caught up completely
            timeout(Duration::from_secs(60), async {
                loop {
                    let snap = query.fetch_snapshot().await.unwrap();
                    let s1 = rx1_seq.load(Ordering::SeqCst);
                    let s2 = rx2_seq.load(Ordering::SeqCst);
                    if snap.as_of_sequence == expected_total_changes
                        && s1 == expected_total_changes
                        && s2 == expected_total_changes
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .with_context(|| {
                format!(
                    "phase {phase} timed out waiting for seq={expected_total_changes} (rx1={}, rx2={})",
                    rx1_seq.load(Ordering::SeqCst),
                    rx2_seq.load(Ordering::SeqCst)
                )
            })?;
        }

        timeout(Duration::from_secs(15), core.shutdown()).await??;

        // Between Phase 0 and Phase 1, inject 120 offline WAL events directly into GarnetWalProvider
        if phase == 0 {
            let wal = GarnetWalProvider::connect(url)
                .await?
                .with_key_prefix(&prefix);
            wal.register(&source_id, durability.to_wal_config()).await?;
            for i in 500..620usize {
                let id = format!("ord-{i:04}");
                let cust = customers[i % customers.len()];
                let amt = ((i % 17) + 1) as i64 * 10;
                wal.append(
                    &source_id,
                    &make_order_change(&source_id, &id, cust, amt, "insert"),
                )
                .await?;
                expected_orders
                    .entry(cust.to_string())
                    .or_default()
                    .insert(id, amt);
                expected_total_changes += 1;
            }
        }
    }

    // Verify ground truth against BOTH durable reactions' diff-reconstructed tables!
    let expected_agg: BTreeMap<String, (i64, i64)> = expected_orders
        .iter()
        .filter(|(_, orders)| !orders.is_empty())
        .map(|(cust, orders)| {
            let count = orders.len() as i64;
            let sum: i64 = orders.values().sum();
            (cust.clone(), (count, sum))
        })
        .collect();

    for (rx_name, rows_lock, bs_count) in [
        ("rx1", &rx1_rows, rx1_bootstraps.load(Ordering::SeqCst)),
        ("rx2", &rx2_rows, rx2_bootstraps.load(Ordering::SeqCst)),
    ] {
        // Each durable reaction should have bootstrapped ONLY ONCE (Phase 0), never on restarts!
        assert_eq!(
            bs_count, 1,
            "{rx_name} should only bootstrap on initial start, not on restarts"
        );

        let actual_rows = rows_lock.lock().unwrap();
        let mut actual_agg: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for val in actual_rows.values() {
            let cust = val["customer"].as_str().unwrap().to_string();
            let cnt = val["orderCount"]
                .as_i64()
                .or_else(|| val["orderCount"].as_f64().map(|f| f as i64))
                .unwrap();
            let sum = val["totalAmount"]
                .as_i64()
                .or_else(|| val["totalAmount"].as_f64().map(|f| f as i64))
                .unwrap();
            actual_agg.insert(cust, (cnt, sum));
        }
        assert_eq!(
            actual_agg, expected_agg,
            "{rx_name} reconstructed aggregation state diverged from ground truth!"
        );
    }

    eprintln!(
        "[{label}] E2E multi-restart + fault-recovery stress PASSED in {:?} ({expected_total_changes} events, 2 durable reactions, 4 phases, exact aggregate parity)",
        started.elapsed()
    );
    Ok(())
}

// ─── Redis stress tests ───

#[tokio::test]
#[ignore]
async fn stress_redis_wal_concurrency_and_large_replay() -> Result<()> {
    let url = redis_url().await;
    stress_wal_concurrency_and_large_replay("redis", &url).await
}

#[tokio::test]
#[ignore]
async fn stress_redis_state_store_contention() -> Result<()> {
    let url = redis_url().await;
    stress_state_store_contention("redis", &url).await
}

#[tokio::test]
#[ignore]
async fn stress_redis_cached_index_eviction_and_rollback() -> Result<()> {
    let url = redis_url().await;
    stress_cached_index_eviction_and_rollback("redis", &url).await
}

#[tokio::test]
#[ignore]
async fn stress_redis_e2e_multi_restart_and_faults() -> Result<()> {
    let url = redis_url().await;
    stress_e2e_multi_restart_and_faults("redis", &url).await
}

// ─── Microsoft Garnet stress tests ───

#[tokio::test]
#[ignore]
async fn stress_garnet_wal_concurrency_and_large_replay() -> Result<()> {
    let url = garnet_url().await;
    stress_wal_concurrency_and_large_replay("garnet", &url).await
}

#[tokio::test]
#[ignore]
async fn stress_garnet_state_store_contention() -> Result<()> {
    let url = garnet_url().await;
    stress_state_store_contention("garnet", &url).await
}

#[tokio::test]
#[ignore]
async fn stress_garnet_cached_index_eviction_and_rollback() -> Result<()> {
    let url = garnet_url().await;
    stress_cached_index_eviction_and_rollback("garnet", &url).await
}

#[tokio::test]
#[ignore]
async fn stress_garnet_e2e_multi_restart_and_faults() -> Result<()> {
    let url = garnet_url().await;
    stress_e2e_multi_restart_and_faults("garnet", &url).await
}

// ─── Single-threaded (current_thread) Tokio runtime stress on Microsoft Garnet ───

#[tokio::test(flavor = "current_thread")]
#[ignore]
async fn stress_garnet_current_thread_runtime() -> Result<()> {
    let url = garnet_url().await;
    stress_e2e_multi_restart_and_faults("garnet-current-thread", &url).await
}

// ─── Multi-pipeline concurrent fanout stress (4 sources × 4 queries × 4 durable reactions) ───

#[tokio::test]
#[ignore]
async fn stress_garnet_multi_pipeline_concurrent_restarts() -> Result<()> {
    let started = Instant::now();
    let url = garnet_url().await;
    let run_id = Uuid::new_v4().to_string();
    let prefix = format!("stress-fanout-{run_id}");
    let lanes = 4usize;
    let events_per_lane_phase1 = 150usize;
    let events_per_lane_offline = 50usize;
    let events_per_lane_phase2 = 100usize;
    let total_per_lane =
        (events_per_lane_phase1 + events_per_lane_offline + events_per_lane_phase2) as u64;

    let durability = DurabilityConfig {
        enabled: true,
        max_events: 1_000,
        capacity_policy: CapacityPolicy::RejectIncoming,
    };

    let mut lane_rows = Vec::new();
    let mut lane_seqs = Vec::new();
    let mut lane_diffs = Vec::new();
    let mut lane_bootstraps = Vec::new();
    for _ in 0..lanes {
        lane_rows.push(Arc::new(Mutex::new(HashMap::new())));
        lane_seqs.push(Arc::new(AtomicU64::new(0)));
        lane_diffs.push(Arc::new(AtomicUsize::new(0)));
        lane_bootstraps.push(Arc::new(AtomicUsize::new(0)));
    }

    let source_ids: Vec<String> = (0..lanes)
        .map(|l| format!("lane{l}_{}", run_id.replace('-', "")))
        .collect();
    let query_ids: Vec<String> = (0..lanes).map(|l| format!("q-lane{l}-{run_id}")).collect();
    let rx_ids: Vec<String> = (0..lanes).map(|l| format!("rx-lane{l}-{run_id}")).collect();

    // Phase 1: 4 concurrent sources writing simultaneously into 4 queries & 4 durable reactions
    {
        let mut builder = DrasiLib::builder()
            .with_id("garnet-fanout-p1")
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(&url, Some(64), false)),
            )
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(&url)?.with_key_prefix(&prefix),
            ))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(&url)?.with_key_prefix(&prefix),
            ));

        let mut handles = Vec::new();
        for l in 0..lanes {
            let (source, handle) = ApplicationSource::new(
                &source_ids[l],
                ApplicationSourceConfig {
                    properties: HashMap::new(),
                    durability: Some(durability.clone()),
                },
            )?;
            handles.push(handle);
            builder = builder
                .with_source(source)
                .with_query(
                    Query::cypher(&query_ids[l])
                        .query("MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orderCount, sum(o.amount) AS totalAmount")
                        .from_source(&source_ids[l])
                        .auto_start(true)
                        .enable_bootstrap(false)
                        .with_outbox_capacity(1_000)
                        .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                        .with_recovery_policy(RecoveryPolicy::Strict)
                        .build(),
                )
                .with_reaction(StateTrackingReaction::new(
                    &rx_ids[l],
                    &query_ids[l],
                    lane_rows[l].clone(),
                    lane_seqs[l].clone(),
                    lane_diffs[l].clone(),
                    lane_bootstraps[l].clone(),
                ));
        }

        let core = builder.build().await?;
        core.start().await?;

        let mut tasks = Vec::new();
        for (l, handle) in handles.into_iter().enumerate() {
            tasks.push(tokio::spawn(async move {
                for i in 0..events_per_lane_phase1 {
                    let id = format!("l{l}-o{i}");
                    let cust = format!("c{}", i % 5);
                    send_order(&handle, &id, &cust, (l as i64 + 1) * 10, "insert")
                        .await
                        .unwrap();
                }
            }));
        }
        for t in tasks {
            t.await?;
        }

        timeout(Duration::from_secs(60), async {
            loop {
                if lane_seqs
                    .iter()
                    .all(|s| s.load(Ordering::SeqCst) == events_per_lane_phase1 as u64)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("fanout phase 1 timed out")?;

        timeout(Duration::from_secs(15), core.shutdown()).await??;
    }

    // Offline gap: append 50 events per lane concurrently into GarnetWalProvider
    {
        let wal = Arc::new(
            GarnetWalProvider::connect(&url)
                .await?
                .with_key_prefix(&prefix),
        );
        let mut tasks = Vec::new();
        for (l, sid) in source_ids.iter().enumerate() {
            let w = wal.clone();
            let sid = sid.clone();
            let cfg = durability.to_wal_config();
            tasks.push(tokio::spawn(async move {
                w.register(&sid, cfg).await.unwrap();
                for i in events_per_lane_phase1..(events_per_lane_phase1 + events_per_lane_offline)
                {
                    let id = format!("l{l}-o{i}");
                    let cust = format!("c{}", i % 5);
                    w.append(
                        &sid,
                        &make_order_change(&sid, &id, &cust, (l as i64 + 1) * 10, "insert"),
                    )
                    .await
                    .unwrap();
                }
            }));
        }
        for t in tasks {
            t.await?;
        }
    }

    // Phase 2: Restart all 4 lanes simultaneously -> replay offline WAL + process 100 more per lane
    {
        let mut builder = DrasiLib::builder()
            .with_id("garnet-fanout-p2")
            .with_index_provider(
                "garnet",
                Arc::new(GarnetIndexProvider::new(&url, Some(64), false)),
            )
            .with_state_store_provider(Arc::new(
                GarnetStateStoreProvider::new(&url)?.with_key_prefix(&prefix),
            ))
            .with_wal_provider(Arc::new(
                GarnetWalProvider::new(&url)?.with_key_prefix(&prefix),
            ));

        let mut handles = Vec::new();
        for l in 0..lanes {
            let (source, handle) = ApplicationSource::new(
                &source_ids[l],
                ApplicationSourceConfig {
                    properties: HashMap::new(),
                    durability: Some(durability.clone()),
                },
            )?;
            handles.push(handle);
            builder = builder
                .with_source(source)
                .with_query(
                    Query::cypher(&query_ids[l])
                        .query("MATCH (o:Order) RETURN o.customer AS customer, count(o) AS orderCount, sum(o.amount) AS totalAmount")
                        .from_source(&source_ids[l])
                        .auto_start(true)
                        .enable_bootstrap(false)
                        .with_outbox_capacity(1_000)
                        .with_storage_backend(StorageBackendRef::Named("garnet".into()))
                        .with_recovery_policy(RecoveryPolicy::Strict)
                        .build(),
                )
                .with_reaction(StateTrackingReaction::new(
                    &rx_ids[l],
                    &query_ids[l],
                    lane_rows[l].clone(),
                    lane_seqs[l].clone(),
                    lane_diffs[l].clone(),
                    lane_bootstraps[l].clone(),
                ));
        }

        let core = builder.build().await?;
        core.start().await?;

        let mut tasks = Vec::new();
        for (l, handle) in handles.into_iter().enumerate() {
            tasks.push(tokio::spawn(async move {
                let start = events_per_lane_phase1 + events_per_lane_offline;
                for i in start..(start + events_per_lane_phase2) {
                    let id = format!("l{l}-o{i}");
                    let cust = format!("c{}", i % 5);
                    send_order(&handle, &id, &cust, (l as i64 + 1) * 10, "insert")
                        .await
                        .unwrap();
                }
            }));
        }
        for t in tasks {
            t.await?;
        }

        timeout(Duration::from_secs(60), async {
            loop {
                if lane_seqs
                    .iter()
                    .all(|s| s.load(Ordering::SeqCst) == total_per_lane)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .context("fanout phase 2 timed out")?;

        timeout(Duration::from_secs(15), core.shutdown()).await??;
    }

    // Verify every single lane reconstructed exact counts & sums with zero duplicate bootstraps
    for l in 0..lanes {
        assert_eq!(lane_bootstraps[l].load(Ordering::SeqCst), 1);
        assert_eq!(lane_seqs[l].load(Ordering::SeqCst), total_per_lane);
        let rows = lane_rows[l].lock().unwrap();
        assert_eq!(rows.len(), 5, "lane {l} should have 5 customer groups");
        let per_group_count = (total_per_lane / 5) as i64;
        let per_group_sum = per_group_count * ((l as i64 + 1) * 10);
        for val in rows.values() {
            let cnt = val["orderCount"]
                .as_i64()
                .or_else(|| val["orderCount"].as_f64().map(|f| f as i64))
                .unwrap();
            let sum = val["totalAmount"]
                .as_i64()
                .or_else(|| val["totalAmount"].as_f64().map(|f| f as i64))
                .unwrap();
            assert_eq!(cnt, per_group_count, "lane {l} count mismatch");
            assert_eq!(sum, per_group_sum, "lane {l} sum mismatch");
        }
    }

    eprintln!(
        "[garnet-fanout] 4x4x4 concurrent pipeline stress PASSED in {:?} ({} total events across 4 isolated lanes)",
        started.elapsed(),
        total_per_lane * lanes as u64
    );
    Ok(())
}
