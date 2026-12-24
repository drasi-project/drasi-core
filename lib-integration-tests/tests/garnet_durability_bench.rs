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

//! Throughput and latency benchmark probe for Redis vs Microsoft Garnet
//! durability (plus local RocksDB + Redb baseline).
//!
//! Run in release mode:
//! `cargo test --release -p lib-integration-tests --test garnet_durability_bench -- --ignored --nocapture --test-threads=1`

#![allow(clippy::unwrap_used, clippy::print_stdout)]

use anyhow::Result;
use async_trait::async_trait;
use drasi_core::interface::IndexBackendPlugin;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_index_garnet::GarnetIndexProvider;
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::channels::{ComponentStatus, QueryResult};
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
use drasi_state_store_redb::RedbStateStoreProvider;
use drasi_wal_garnet::GarnetWalProvider;
use drasi_wal_redb::RedbWalProvider;
use shared_tests::redis_helpers::{setup_garnet, setup_redis};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio::time::timeout;
use uuid::Uuid;

struct LatencyStats {
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    mean_ms: f64,
}

fn summarize_us(mut samples_us: Vec<f64>) -> LatencyStats {
    samples_us.sort_by(|a, b| a.total_cmp(b));
    let n = samples_us.len();
    let pct = |p: f64| -> f64 {
        if n == 0 {
            return 0.0;
        }
        let idx = ((p / 100.0) * (n - 1) as f64).round() as usize;
        samples_us[idx.min(n - 1)] / 1000.0
    };
    let mean_ms = if n == 0 {
        0.0
    } else {
        (samples_us.iter().sum::<f64>() / n as f64) / 1000.0
    };
    LatencyStats {
        p50_ms: pct(50.0),
        p95_ms: pct(95.0),
        p99_ms: pct(99.0),
        mean_ms,
    }
}

async fn bench_ping_rtt(url: &str, count: usize) -> Result<LatencyStats> {
    let client = redis::Client::open(url)?;
    let mut conn = client.get_multiplexed_async_connection().await?;
    for _ in 0..20 {
        let _: String = redis::cmd("PING").query_async(&mut conn).await?;
    }
    let mut samples = Vec::with_capacity(count);
    for _ in 0..count {
        let t0 = Instant::now();
        let _: String = redis::cmd("PING").query_async(&mut conn).await?;
        samples.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    Ok(summarize_us(samples))
}

fn make_event(source_id: &str, id: &str, i: i64) -> SourceChange {
    let mut props = ElementPropertyMap::new();
    props.insert("orderId", ElementValue::String(Arc::from(id)));
    props.insert(
        "customer",
        ElementValue::String(Arc::from(format!("cust-{}", i % 10))),
    );
    props.insert("amount", ElementValue::Integer(100 + (i % 50)));
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source_id, id),
                labels: Arc::from(vec![Arc::from("Order")]),
                effective_from: 1000 + i as u64,
            },
            properties: props,
        },
    }
}

async fn bench_wal_micro(label: &str, url: &str) -> Result<()> {
    let prefix = format!("bench-wal-{}", Uuid::new_v4());
    let wal: Arc<dyn WalProvider> = Arc::new(
        GarnetWalProvider::connect(url)
            .await?
            .with_key_prefix(&prefix),
    );
    let src = "bench_src";
    wal.register(
        src,
        WriteAheadLogConfig {
            max_events: 10_000,
            capacity_policy: CapacityPolicy::RejectIncoming,
        },
    )
    .await?;

    // Warmup
    for i in 0..50 {
        wal.append(src, &make_event(src, &format!("w{i}"), i))
            .await?;
    }

    // Sequential appends
    let seq_count = 500;
    let mut samples = Vec::with_capacity(seq_count);
    let t_all = Instant::now();
    for i in 0..seq_count {
        let ev = make_event(src, &format!("s{i}"), i as i64);
        let t0 = Instant::now();
        wal.append(src, &ev).await?;
        samples.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let wall = t_all.elapsed();
    let stats = summarize_us(samples);
    let ops_sec = seq_count as f64 / wall.as_secs_f64();
    println!(
        "| {label:<14} | WAL append (seq, 1 writer)    | {ops_sec:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        stats.p50_ms, stats.p95_ms, stats.p99_ms
    );

    // 8 concurrent sources appending in parallel (measures multi-source server scaling)
    let workers = 8usize;
    let per_worker = 200usize;
    for w in 0..workers {
        wal.register(
            &format!("conc_{w}"),
            WriteAheadLogConfig {
                max_events: 10_000,
                capacity_policy: CapacityPolicy::RejectIncoming,
            },
        )
        .await?;
    }
    let t_conc = Instant::now();
    let mut handles = Vec::new();
    for w in 0..workers {
        let p = wal.clone();
        handles.push(tokio::spawn(async move {
            let sid = format!("conc_{w}");
            let mut local = Vec::with_capacity(per_worker);
            for i in 0..per_worker {
                let ev = make_event(&sid, &format!("c{i}"), i as i64);
                let t0 = Instant::now();
                p.append(&sid, &ev).await.unwrap();
                local.push(t0.elapsed().as_secs_f64() * 1e6);
            }
            local
        }));
    }
    let mut conc_samples = Vec::with_capacity(workers * per_worker);
    for h in handles {
        conc_samples.extend(h.await?);
    }
    let conc_wall = t_conc.elapsed();
    let cstats = summarize_us(conc_samples);
    let conc_ops = (workers * per_worker) as f64 / conc_wall.as_secs_f64();
    println!(
        "| {label:<14} | WAL append (8 sources conc.)  | {conc_ops:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        cstats.p50_ms, cstats.p95_ms, cstats.p99_ms
    );

    wal.delete_wal(src).await?;
    for w in 0..workers {
        wal.delete_wal(&format!("conc_{w}")).await?;
    }
    Ok(())
}

async fn bench_state_store_micro(label: &str, url: &str) -> Result<()> {
    let prefix = format!("bench-ss-{}", Uuid::new_v4());
    let store: Arc<dyn StateStoreProvider> = Arc::new(
        GarnetStateStoreProvider::connect(url)
            .await?
            .with_key_prefix(&prefix),
    );
    let payload = vec![0xABu8; 64]; // typical serialized checkpoint size

    for i in 0..50 {
        store
            .set("rx-bench", &format!("k{i}"), payload.clone())
            .await?;
    }

    let count = 500;
    let mut set_samples = Vec::with_capacity(count);
    let t_set = Instant::now();
    for i in 0..count {
        let t0 = Instant::now();
        store
            .set("rx-bench", &format!("k{}", i % 16), payload.clone())
            .await?;
        set_samples.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let set_ops = count as f64 / t_set.elapsed().as_secs_f64();
    let sstats = summarize_us(set_samples);
    println!(
        "| {label:<14} | StateStore set (seq, 64B)     | {set_ops:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        sstats.p50_ms, sstats.p95_ms, sstats.p99_ms
    );

    let mut get_samples = Vec::with_capacity(count);
    let t_get = Instant::now();
    for i in 0..count {
        let t0 = Instant::now();
        let v = store.get("rx-bench", &format!("k{}", i % 16)).await?;
        assert!(v.is_some());
        get_samples.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let get_ops = count as f64 / t_get.elapsed().as_secs_f64();
    let gstats = summarize_us(get_samples);
    println!(
        "| {label:<14} | StateStore get (seq, 64B)     | {get_ops:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        gstats.p50_ms, gstats.p95_ms, gstats.p99_ms
    );

    // 8 concurrent partitions writing in parallel
    let workers = 8usize;
    let per_worker = 200usize;
    let t_conc = Instant::now();
    let mut handles = Vec::new();
    for w in 0..workers {
        let s = store.clone();
        let p = payload.clone();
        handles.push(tokio::spawn(async move {
            let part = format!("rx-conc-{w}");
            let mut local = Vec::with_capacity(per_worker);
            for i in 0..per_worker {
                let t0 = Instant::now();
                s.set(&part, &format!("cp-{}", i % 8), p.clone())
                    .await
                    .unwrap();
                local.push(t0.elapsed().as_secs_f64() * 1e6);
            }
            local
        }));
    }
    let mut csamples = Vec::with_capacity(workers * per_worker);
    for h in handles {
        csamples.extend(h.await?);
    }
    let conc_ops = (workers * per_worker) as f64 / t_conc.elapsed().as_secs_f64();
    let cstats = summarize_us(csamples);
    println!(
        "| {label:<14} | StateStore set (8 conc.)      | {conc_ops:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        cstats.p50_ms, cstats.p95_ms, cstats.p99_ms
    );

    store.clear_store("rx-bench").await?;
    for w in 0..workers {
        store.clear_store(&format!("rx-conc-{w}")).await?;
    }
    Ok(())
}

struct BenchReaction {
    base: ReactionBase,
    seq: Arc<AtomicU64>,
    notify: Arc<Notify>,
    send_times: Arc<Mutex<HashMap<u64, Instant>>>,
    e2e_latencies_us: Arc<Mutex<Vec<f64>>>,
}

#[async_trait]
impl Reaction for BenchReaction {
    fn id(&self) -> &str {
        self.base.get_id()
    }
    fn type_name(&self) -> &str {
        "bench-durable"
    }
    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }
    fn query_ids(&self) -> Vec<String> {
        self.base.get_queries().to_vec()
    }
    fn auto_start(&self) -> bool {
        true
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
        let now = Instant::now();
        if let Some(t0) = self.send_times.lock().unwrap().remove(&result.sequence) {
            self.e2e_latencies_us
                .lock()
                .unwrap()
                .push(now.duration_since(t0).as_secs_f64() * 1e6);
        }
        self.seq.store(result.sequence, Ordering::SeqCst);
        self.notify.notify_waiters();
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
        let _ = context
            .fetch_snapshot()
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(())
    }
}

async fn send_order_ev(
    handle: &ApplicationSourceHandle,
    id: &str,
    customer: &str,
    amount: i64,
    is_update: bool,
) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("orderId", id)
        .with_string("customer", customer)
        .with_integer("amount", amount)
        .build();
    if is_update {
        handle
            .send_node_update(id, vec!["Order"], props)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))
    } else {
        handle
            .send_node_insert(id, vec!["Order"], props)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_e2e_bench(
    backend_label: &str,
    workload_label: &str,
    query_cypher: &str,
    index_provider: Arc<dyn IndexBackendPlugin>,
    state_store: Arc<dyn StateStoreProvider>,
    wal_provider: Arc<dyn WalProvider>,
) -> Result<()> {
    let run_id = Uuid::new_v4().to_string();
    let source_id = format!("bench_{}", run_id.replace('-', ""));
    let query_id = format!("q-{run_id}");
    let rx_id = format!("rx-{run_id}");

    let (source, handle) = ApplicationSource::new(
        &source_id,
        ApplicationSourceConfig {
            properties: HashMap::new(),
            durability: Some(DurabilityConfig {
                enabled: true,
                max_events: 5_000,
                capacity_policy: CapacityPolicy::RejectIncoming,
            }),
        },
    )?;

    let seq = Arc::new(AtomicU64::new(0));
    let notify = Arc::new(Notify::new());
    let send_times = Arc::new(Mutex::new(HashMap::new()));
    let e2e_latencies_us = Arc::new(Mutex::new(Vec::new()));

    let reaction = BenchReaction {
        base: ReactionBase::new(
            ReactionBaseParams::new(&rx_id, vec![query_id.clone()])
                .with_recovery_policy(ReactionRecoveryPolicy::Strict)
                .with_auto_start(true),
        ),
        seq: seq.clone(),
        notify: notify.clone(),
        send_times: send_times.clone(),
        e2e_latencies_us: e2e_latencies_us.clone(),
    };

    let core = DrasiLib::builder()
        .with_id("durability-bench")
        .with_source(source)
        .with_query(
            Query::cypher(&query_id)
                .query(query_cypher)
                .from_source(&source_id)
                .auto_start(true)
                .enable_bootstrap(false)
                .with_outbox_capacity(1_000)
                .with_storage_backend(StorageBackendRef::Named("durable".into()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build(),
        )
        .with_reaction(reaction)
        .with_index_provider("durable", index_provider)
        .with_state_store_provider(state_store)
        .with_wal_provider(wal_provider)
        .build()
        .await?;

    core.start().await?;

    // Warmup: 30 events
    for i in 1..=30u64 {
        let cust = format!("c{}", i % 10);
        send_order_ev(&handle, &format!("w-{i}"), &cust, 100, false).await?;
    }
    timeout(Duration::from_secs(30), async {
        while seq.load(Ordering::SeqCst) < 30 {
            notify.notified().await;
        }
    })
    .await?;

    // Part A: Serial single-event round-trip latency (150 events, 1 in flight at a time)
    let serial_n = 150u64;
    let mut serial_lat_us = Vec::with_capacity(serial_n as usize);
    for i in 1..=serial_n {
        let expected_seq = 30 + i;
        let cust = format!("c{}", i % 10);
        let id = format!("ser-{}", i % 50);
        let is_upd = i > 50;
        let t0 = Instant::now();
        send_order_ev(&handle, &id, &cust, 100 + i as i64, is_upd).await?;
        timeout(Duration::from_secs(10), async {
            while seq.load(Ordering::SeqCst) < expected_seq {
                notify.notified().await;
            }
        })
        .await?;
        serial_lat_us.push(t0.elapsed().as_secs_f64() * 1e6);
    }
    let serial_stats = summarize_us(serial_lat_us);

    // Part B: Pipelined sustained throughput (300 events streamed back-to-back)
    let burst_n = 300u64;
    let base_seq = 30 + serial_n;
    let target_seq = base_seq + burst_n;
    e2e_latencies_us.lock().unwrap().clear();
    let t_burst = Instant::now();
    for i in 1..=burst_n {
        let expected_seq = base_seq + i;
        let cust = format!("c{}", i % 10);
        let id = format!("burst-{}", i % 100);
        let is_upd = i > 100;
        send_times
            .lock()
            .unwrap()
            .insert(expected_seq, Instant::now());
        send_order_ev(&handle, &id, &cust, 200 + i as i64, is_upd).await?;
    }
    timeout(Duration::from_secs(60), async {
        while seq.load(Ordering::SeqCst) < target_seq {
            notify.notified().await;
        }
    })
    .await?;
    let burst_wall = t_burst.elapsed();
    let throughput = burst_n as f64 / burst_wall.as_secs_f64();
    let burst_samples = e2e_latencies_us.lock().unwrap().clone();
    let burst_stats = summarize_us(burst_samples);

    println!(
        "| {backend_label:<22} | {workload_label:<11} | {throughput:>7.1} ev/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        serial_stats.p50_ms, serial_stats.p95_ms, serial_stats.p99_ms, burst_stats.p50_ms
    );

    timeout(Duration::from_secs(15), core.shutdown()).await??;
    Ok(())
}

#[tokio::test]
#[ignore = "diagnostic throughput/latency benchmark; run in release mode with --nocapture"]
async fn benchmark_redis_vs_garnet_durability() -> Result<()> {
    let redis_guard = setup_redis().await;
    let garnet_guard = setup_garnet().await;
    let redis_url = redis_guard.url().to_string();
    let garnet_url = garnet_guard.url().to_string();

    println!("\n=== 1. Network / Server Baseline (500 PINGs) ===");
    let r_ping = bench_ping_rtt(&redis_url, 500).await?;
    let g_ping = bench_ping_rtt(&garnet_url, 500).await?;
    println!(
        "| Backend        | Operation                     |   Throughput   |    p50    |    p95    |    p99    |"
    );
    println!(
        "|----------------|-------------------------------|----------------|-----------|-----------|-----------|"
    );
    println!(
        "| {:<14} | PING RTT (baseline)           | {:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        "Redis 7",
        1000.0 / r_ping.mean_ms,
        r_ping.p50_ms,
        r_ping.p95_ms,
        r_ping.p99_ms
    );
    println!(
        "| {:<14} | PING RTT (baseline)           | {:>8.1} ops/s | {:>6.2} ms | {:>6.2} ms | {:>6.2} ms |",
        "Garnet",
        1000.0 / g_ping.mean_ms,
        g_ping.p50_ms,
        g_ping.p95_ms,
        g_ping.p99_ms
    );

    println!("\n=== 2. Provider Microbenchmarks ===");
    println!(
        "| Backend        | Operation                     |   Throughput   |    p50    |    p95    |    p99    |"
    );
    println!(
        "|----------------|-------------------------------|----------------|-----------|-----------|-----------|"
    );
    bench_wal_micro("Redis 7", &redis_url).await?;
    bench_wal_micro("Garnet", &garnet_url).await?;
    bench_state_store_micro("Redis 7", &redis_url).await?;
    bench_state_store_micro("Garnet", &garnet_url).await?;

    println!("\n=== 3. Full End-to-End Durable DrasiLib Pipeline (WAL + Index + Outbox + LiveResults + Durable Reaction Checkpoint) ===");
    println!(
        "| Durability Stack       | Workload    |  Sustained   | Serial p50| Serial p95| Serial p99| Burst p50 |"
    );
    println!(
        "|------------------------|-------------|--------------|-----------|-----------|-----------|-----------|"
    );

    let proj_q = "MATCH (o:Order) RETURN o.orderId AS id, o.amount AS amount";
    let agg_q =
        "MATCH (o:Order) RETURN o.customer AS customer, count(o) AS cnt, sum(o.amount) AS total";

    for (workload_label, query_str) in [("Projection", proj_q), ("Aggregation", agg_q)] {
        // Redis uncached
        let p = format!("b-ru-{}", Uuid::new_v4());
        run_e2e_bench(
            "Redis (uncached)",
            workload_label,
            query_str,
            Arc::new(GarnetIndexProvider::new(&redis_url, None, false)),
            Arc::new(
                GarnetStateStoreProvider::connect(&redis_url)
                    .await?
                    .with_key_prefix(&p),
            ),
            Arc::new(
                GarnetWalProvider::connect(&redis_url)
                    .await?
                    .with_key_prefix(&p),
            ),
        )
        .await?;

        // Redis cached (4096)
        let p = format!("b-rc-{}", Uuid::new_v4());
        run_e2e_bench(
            "Redis (cache=4096)",
            workload_label,
            query_str,
            Arc::new(GarnetIndexProvider::new(&redis_url, Some(4096), false)),
            Arc::new(
                GarnetStateStoreProvider::connect(&redis_url)
                    .await?
                    .with_key_prefix(&p),
            ),
            Arc::new(
                GarnetWalProvider::connect(&redis_url)
                    .await?
                    .with_key_prefix(&p),
            ),
        )
        .await?;

        // Garnet uncached
        let p = format!("b-gu-{}", Uuid::new_v4());
        run_e2e_bench(
            "Garnet (uncached)",
            workload_label,
            query_str,
            Arc::new(GarnetIndexProvider::new(&garnet_url, None, false)),
            Arc::new(
                GarnetStateStoreProvider::connect(&garnet_url)
                    .await?
                    .with_key_prefix(&p),
            ),
            Arc::new(
                GarnetWalProvider::connect(&garnet_url)
                    .await?
                    .with_key_prefix(&p),
            ),
        )
        .await?;

        // Garnet cached (4096)
        let p = format!("b-gc-{}", Uuid::new_v4());
        run_e2e_bench(
            "Garnet (cache=4096)",
            workload_label,
            query_str,
            Arc::new(GarnetIndexProvider::new(&garnet_url, Some(4096), false)),
            Arc::new(
                GarnetStateStoreProvider::connect(&garnet_url)
                    .await?
                    .with_key_prefix(&p),
            ),
            Arc::new(
                GarnetWalProvider::connect(&garnet_url)
                    .await?
                    .with_key_prefix(&p),
            ),
        )
        .await?;

        // Local RocksDB + Redb baseline
        let tmp = TempDir::new()?;
        run_e2e_bench(
            "RocksDB + Redb (local)",
            workload_label,
            query_str,
            Arc::new(RocksDbIndexProvider::new(
                tmp.path().join("rocks"),
                false,
                false,
            )),
            Arc::new(RedbStateStoreProvider::new(tmp.path().join("state.redb"))?),
            Arc::new(RedbWalProvider::new(tmp.path().join("wal"))),
        )
        .await?;
    }

    redis_guard.cleanup().await;
    garnet_guard.cleanup().await;
    Ok(())
}
