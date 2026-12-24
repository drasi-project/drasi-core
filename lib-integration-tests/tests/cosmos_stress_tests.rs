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

//! Stress tests for Azure Cosmos DB durability backends (`drasi-index-cosmosdb`,
//! `drasi-state-store-cosmosdb`, `drasi-wal-cosmosdb`) against the Dockerized
//! Azure Cosmos DB Linux vNext emulator.
//!
//! Run locally with Docker:
//! `cargo test -p lib-integration-tests --test cosmos_stress_tests -- --ignored --nocapture --test-threads=1`

#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use chrono::{FixedOffset, NaiveDate, TimeZone, Timelike};
use drasi_core::evaluation::functions::aggregation::ValueAccumulator;
use drasi_core::interface::{
    IndexBackendPlugin, PushType, ResultKey, ResultOwner, RowMutation, SessionControl,
};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_index_cosmosdb::CosmosDbIndexProvider;
use drasi_lib::channels::ResultDiff;
use drasi_lib::reactions::{Reaction, ReactionBase, ReactionBaseParams};
use drasi_lib::{
    CapacityPolicy, ComponentStatus, DispatchMode, DrasiLib, Query, ReactionRecoveryPolicy,
    ReactionRuntimeContext, Source, SourceBase, SourceBaseParams, SourceRuntimeContext,
    SourceSubscriptionSettings, StateStoreProvider, StorageBackendRef, SubscriptionResponse,
    WalProvider, WriteAheadLogConfig,
};
use drasi_state_store_cosmosdb::CosmosDbStateStoreProvider;
use drasi_wal_cosmosdb::CosmosDbWalProvider;
use futures::StreamExt;
use ordered_float::OrderedFloat;
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use tokio::sync::{Mutex, OnceCell};

struct SharedEmulator {
    guard: CosmosEmulatorGuard,
    index_provider: Arc<CosmosDbIndexProvider>,
    state_store: Arc<CosmosDbStateStoreProvider>,
    wal_provider: Arc<CosmosDbWalProvider>,
}

static SHARED: OnceCell<SharedEmulator> = OnceCell::const_new();

async fn shared() -> &'static SharedEmulator {
    SHARED
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let db = "drasi_cosmos_stress";
            let index_provider = Arc::new(
                CosmosDbIndexProvider::with_account_key(guard.endpoint(), guard.key(), db, "drasi")
                    .with_partition_key_prefix("idx:")
                    .with_emulator_mode(true)
                    .with_auto_create_resources(true)
                    .with_enable_archive(true),
            );
            let state_store = Arc::new(
                CosmosDbStateStoreProvider::with_account_key(
                    guard.endpoint(),
                    guard.key(),
                    db,
                    "drasi",
                )
                .with_partition_key_prefix("state:")
                .with_emulator_mode(true),
            );
            let wal_provider = Arc::new(
                CosmosDbWalProvider::with_account_key(guard.endpoint(), guard.key(), db, "drasi")
                    .with_partition_key_prefix("wal:")
                    .with_emulator_mode(true),
            );
            // Provision shared container once with the index composite indexing policy.
            let _ = index_provider.container_client().await.unwrap();
            let _ = state_store.container_client().await.unwrap();
            let _ = wal_provider.container_client().await.unwrap();
            SharedEmulator {
                guard,
                index_provider,
                state_store,
                wal_provider,
            }
        })
        .await
}

fn percentile_ms(sorted_us: &[u128], pct: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_us.len() - 1) as f64 * pct).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)] as f64 / 1000.0
}

fn make_node(source: &str, id: &str, label: &str, ts: u64, val: i64) -> Element {
    let mut props = ElementPropertyMap::new();
    props.insert("val", ElementValue::Integer(val));
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, id),
            labels: Arc::from(vec![Arc::from(label)]),
            effective_from: ts,
        },
        properties: props,
    }
}

// ---------------------------------------------------------------------------
// 1. Concurrent multi-query index contention & cross-partition isolation
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_concurrent_multi_query_index_sessions() {
    let env = shared().await;
    let num_queries = 8usize;
    let ops_per_query = 25usize; // each does commit + occasional rollback + reads

    let start = Instant::now();
    let mut handles = Vec::with_capacity(num_queries);

    for q in 0..num_queries {
        let provider = env.index_provider.clone();
        handles.push(tokio::spawn(async move {
            let qid = format!("stress-multi-q-{q}");
            let created = provider.create_indexes(&qid).await.unwrap();
            let sc = created.set.session_control;
            let ei = created.set.element_index;
            let ai = created.set.archive_index;
            let ri = created.set.result_index;
            let fq = created.set.future_queue;
            let cp = created.checkpoint_store.unwrap();
            let ob = created.outbox_writer.unwrap();
            let lr = created.live_results_writer.unwrap();

            let mut commit_latencies_us = Vec::with_capacity(ops_per_query);
            let mut committed_count = 0usize;

            for step in 1..=ops_per_query {
                let t0 = Instant::now();
                sc.begin().await.unwrap();

                let node_id = format!("q{q}-n{step}");
                let n = make_node("src", &node_id, "Item", 1000 + step as u64, step as i64);
                ei.set_element(&n, &vec![0]).await.unwrap();
                ri.set(
                    ResultKey::InputHash(step as u64),
                    ResultOwner::Function(0),
                    Some(ValueAccumulator::Sum {
                        value: (step * 10) as f64,
                    }),
                )
                .await
                .unwrap();
                ri.increment_value_count(1, OrderedFloat(step as f64), 1)
                    .await
                    .unwrap();
                fq.push(
                    PushType::Always,
                    0,
                    step as u64,
                    &ElementReference::new("src", &node_id),
                    1000,
                    2000 + step as u64,
                )
                .await
                .unwrap();

                // Roll back every 5th step to verify aborted writes never leak or corrupt state.
                if step % 5 == 0 {
                    cp.stage_checkpoint("src", 999_999, None).await.unwrap();
                    sc.rollback().unwrap();
                    continue;
                }

                committed_count += 1;
                let seq = committed_count as u64;
                cp.stage_checkpoint("src", seq, None).await.unwrap();
                cp.stage_result_sequence(&qid, seq).await.unwrap();
                ob.append_and_trim(
                    &qid,
                    seq,
                    format!("res-{q}-{seq}").as_bytes(),
                    seq.saturating_sub(5),
                )
                .await
                .unwrap();
                lr.apply_mutations(
                    &qid,
                    &[RowMutation {
                        row_signature: step as u64,
                        data: Some(format!("row-{q}-{step}").as_bytes()),
                    }],
                )
                .await
                .unwrap();
                sc.commit().await.unwrap();
                commit_latencies_us.push(t0.elapsed().as_micros());
            }

            // Verify final persisted invariants for this query partition.
            let expected_committed = ops_per_query - (ops_per_query / 5);
            assert_eq!(committed_count, expected_committed);

            sc.begin().await.unwrap();
            assert_eq!(
                cp.read_checkpoint("src").await.unwrap().unwrap().sequence,
                expected_committed as u64
            );
            assert_eq!(
                cp.read_result_sequence(&qid).await.unwrap(),
                Some(expected_committed as u64)
            );
            // Rolled-back node must not exist; committed node must exist in current & archive.
            assert!(ei
                .get_element(&ElementReference::new("src", &format!("q{q}-n5")))
                .await
                .unwrap()
                .is_none());
            assert!(ei
                .get_element(&ElementReference::new("src", &format!("q{q}-n1")))
                .await
                .unwrap()
                .is_some());
            assert!(ai
                .get_element_as_at(&ElementReference::new("src", &format!("q{q}-n1")), 1001)
                .await
                .unwrap()
                .is_some());
            // LSS minimum must be 1.0 (not 5.0 which rolled back).
            assert_eq!(
                ri.get_next(1, None).await.unwrap(),
                Some((OrderedFloat(1.0), 1))
            );
            assert_eq!(ri.get_value_count(1, OrderedFloat(5.0)).await.unwrap(), 0);
            sc.rollback().unwrap();

            assert_eq!(lr.row_count(&qid).await.unwrap(), expected_committed);
            let outbox = ob.read_from(&qid, 0).await.unwrap();
            assert_eq!(outbox.len(), 6); // retain_from = 20 - 5 = 15 -> 15..=20
            assert_eq!(outbox.first().unwrap().0, 15);
            assert_eq!(outbox.last().unwrap().0, 20);

            commit_latencies_us
        }));
    }

    let mut all_latencies = Vec::new();
    for h in handles {
        all_latencies.extend(h.await.unwrap());
    }
    all_latencies.sort_unstable();
    let elapsed = start.elapsed();
    let total_commits = all_latencies.len();
    println!(
        "[stress_concurrent_multi_query] {num_queries} concurrent queries, {total_commits} atomic commits in {:.2}s ({:.1} commits/s) | p50={:.1}ms p95={:.1}ms max={:.1}ms",
        elapsed.as_secs_f64(),
        total_commits as f64 / elapsed.as_secs_f64(),
        percentile_ms(&all_latencies, 0.50),
        percentile_ms(&all_latencies, 0.95),
        percentile_ms(&all_latencies, 1.0),
    );
}

// ---------------------------------------------------------------------------
// 2. High-degree hub graph + outbox ring-buffer churn
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_high_degree_hub_and_outbox_churn() {
    let env = shared().await;
    let qid = "stress-hub-and-outbox";
    let created = env.index_provider.create_indexes(qid).await.unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;
    let ob = created.outbox_writer.unwrap();

    // 2a. Build a hub node with 60 connected relations (each relation = 3 docs: element + slot_in + slot_out).
    let hub_ref = ElementReference::new("src", "hub");
    sc.begin().await.unwrap();
    ei.set_element(&make_node("src", "hub", "Hub", 1000, 0), &vec![0])
        .await
        .unwrap();
    sc.commit().await.unwrap();

    let edge_count = 60usize;
    let hub_start = Instant::now();
    // Commit in batches of 15 relations (15 * 4 docs with archive = 60 docs < 100).
    for batch_start in (0..edge_count).step_by(15) {
        sc.begin().await.unwrap();
        for i in batch_start..(batch_start + 15).min(edge_count) {
            let spoke_id = format!("spoke-{i}");
            let spoke_ref = ElementReference::new("src", &spoke_id);
            let rel = Element::Relation {
                metadata: ElementMetadata {
                    reference: ElementReference::new("src", &format!("rel-{i}")),
                    labels: Arc::from(vec![Arc::from("CONNECTS")]),
                    effective_from: 1000 + i as u64,
                },
                in_node: hub_ref.clone(),
                out_node: spoke_ref,
                properties: ElementPropertyMap::new(),
            };
            ei.set_element(&rel, &vec![0]).await.unwrap();
        }
        sc.commit().await.unwrap();
    }

    sc.begin().await.unwrap();
    let edges: Vec<_> = ei
        .get_slot_elements_by_inbound(0, &hub_ref)
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(edges.len(), edge_count);
    sc.rollback().unwrap();
    println!(
        "[stress_high_degree_hub] inserted & traversed {edge_count} hub relations in {:.2}s",
        hub_start.elapsed().as_secs_f64()
    );

    // 2b. Sustained outbox ring-buffer churn: 200 append_and_trim cycles with 8 KB payloads,
    // retaining only the last 20 entries. Exercises the projected `seqKey < @retain` trim query.
    let payload = vec![b'X'; 8 * 1024];
    let total_cycles = 200u64;
    let retain_window = 20u64;
    let mut cycle_us = Vec::with_capacity(total_cycles as usize);

    let outbox_start = Instant::now();
    for seq in 1..=total_cycles {
        let t0 = Instant::now();
        sc.begin().await.unwrap();
        let retain_from = seq.saturating_sub(retain_window - 1).max(1);
        let removed = ob
            .append_and_trim(qid, seq, &payload, retain_from)
            .await
            .unwrap();
        sc.commit().await.unwrap();
        if seq > retain_window {
            assert_eq!(removed, 1, "should evict exactly 1 entry at seq={seq}");
        } else {
            assert_eq!(removed, 0);
        }
        cycle_us.push(t0.elapsed().as_micros());
    }

    let retained = ob.read_from(qid, 0).await.unwrap();
    assert_eq!(retained.len(), retain_window as usize);
    assert_eq!(
        retained.first().unwrap().0,
        total_cycles - retain_window + 1
    );
    assert_eq!(retained.last().unwrap().0, total_cycles);
    assert_eq!(
        ob.read_latest_sequence(qid).await.unwrap(),
        Some(total_cycles)
    );

    cycle_us.sort_unstable();
    let elapsed = outbox_start.elapsed();
    println!(
        "[stress_outbox_churn] {total_cycles} x 8KB append_and_trim (window={retain_window}) in {:.2}s ({:.1} ops/s) | p50={:.1}ms p95={:.1}ms max={:.1}ms",
        elapsed.as_secs_f64(),
        total_cycles as f64 / elapsed.as_secs_f64(),
        percentile_ms(&cycle_us, 0.50),
        percentile_ms(&cycle_us, 0.95),
        percentile_ms(&cycle_us, 1.0),
    );
}

// ---------------------------------------------------------------------------
// 3. Exact 100-op / 101-op + 1.8 MB payload boundary & adversarial join values
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_atomic_batch_boundaries_and_adversarial_keys() {
    let env = shared().await;

    // 3a. Exact 100-op boundary (50 elements * 2 docs w/ archive = 100 ops) MUST succeed.
    let qid_100 = "stress-boundary-100";
    let c100 = env.index_provider.create_indexes(qid_100).await.unwrap();
    c100.set.session_control.begin().await.unwrap();
    for i in 0..50u64 {
        c100.set
            .element_index
            .set_element(
                &make_node("src", &format!("k-{i}"), "N", 1000 + i, i as i64),
                &vec![],
            )
            .await
            .unwrap();
    }
    c100.set
        .session_control
        .commit()
        .await
        .expect("exact 100-op TransactionalBatch must succeed");

    // 3b. 101-op boundary (50 elements * 2 docs + 1 checkpoint = 101 ops) MUST fail atomically.
    let qid_101 = "stress-boundary-101";
    let c101 = env.index_provider.create_indexes(qid_101).await.unwrap();
    let cp101 = c101.checkpoint_store.unwrap();
    c101.set.session_control.begin().await.unwrap();
    for i in 0..50u64 {
        c101.set
            .element_index
            .set_element(
                &make_node("src", &format!("k-{i}"), "N", 1000 + i, i as i64),
                &vec![],
            )
            .await
            .unwrap();
    }
    cp101.stage_checkpoint("src", 50, None).await.unwrap();
    assert!(
        c101.set.session_control.commit().await.is_err(),
        "101-op commit must fail fast in strict mode"
    );
    c101.set.session_control.begin().await.unwrap();
    assert!(c101
        .set
        .element_index
        .get_element(&ElementReference::new("src", "k-0"))
        .await
        .unwrap()
        .is_none());
    assert!(cp101.read_checkpoint("src").await.unwrap().is_none());
    c101.set.session_control.rollback().unwrap();

    // 3c. >1.8 MB payload in just 4 ops MUST fail fast before writing anything.
    let qid_big = "stress-boundary-bytes";
    let cbig = env.index_provider.create_indexes(qid_big).await.unwrap();
    let ob_big = cbig.outbox_writer.unwrap();
    let big_blob = vec![b'B'; 400_000]; // base64 ~533 KB each * 4 > 1.8 MB
    cbig.set.session_control.begin().await.unwrap();
    for seq in 1..=4u64 {
        ob_big.append(qid_big, seq, &big_blob).await.unwrap();
    }
    assert!(
        cbig.set.session_control.commit().await.is_err(),
        "oversized byte payload must fail fast before writing"
    );
    assert!(ob_big.read_from(qid_big, 0).await.unwrap().is_empty());

    // 3d. Adversarial IDs (/, \, ?, #, unicode, 1000-char) + nanosecond datetimes + -0.0/+0.0 roundtrip.
    let qid_adv = "stress-adversarial";
    let cadv = env.index_provider.create_indexes(qid_adv).await.unwrap();
    let tricky_src = format!("src/with\\?forbidden#chars-é-{}", "s".repeat(300));
    let tricky_id = format!("id/with\\?forbidden#chars-🚀-{}", "i".repeat(700));
    let tricky_ref = ElementReference::new(&tricky_src, &tricky_id);

    let ldt = NaiveDate::from_ymd_opt(2026, 12, 7)
        .unwrap()
        .and_hms_nano_opt(14, 30, 59, 123_456_789)
        .unwrap();
    let zdt = FixedOffset::east_opt(5 * 3600 + 1800)
        .unwrap()
        .with_ymd_and_hms(2026, 12, 7, 19, 30, 59)
        .unwrap()
        .with_nanosecond(987_654_321)
        .unwrap();

    let mut props = ElementPropertyMap::new();
    props.insert("ldt", ElementValue::LocalDateTime(ldt));
    props.insert("zdt", ElementValue::ZonedDateTime(zdt));
    props.insert("neg_zero", ElementValue::Float(OrderedFloat(-0.0)));
    props.insert("max_i64", ElementValue::Integer(i64::MAX));
    props.insert("min_i64", ElementValue::Integer(i64::MIN));

    let tricky_node = Element::Node {
        metadata: ElementMetadata {
            reference: tricky_ref.clone(),
            labels: Arc::from(vec![Arc::from("Tricky")]),
            effective_from: 1_700_000_000_000,
        },
        properties: props,
    };

    cadv.set.session_control.begin().await.unwrap();
    cadv.set
        .element_index
        .set_element(&tricky_node, &vec![0, 7, 63])
        .await
        .unwrap();
    cadv.set.session_control.commit().await.unwrap();

    cadv.set.session_control.begin().await.unwrap();
    let loaded = cadv
        .set
        .element_index
        .get_slot_element_by_ref(63, &tricky_ref)
        .await
        .unwrap()
        .expect("tricky element must round-trip");
    assert_eq!(loaded.as_ref(), &tricky_node);
    if let Element::Node { properties, .. } = loaded.as_ref() {
        assert_eq!(
            properties.get("ldt"),
            Some(&ElementValue::LocalDateTime(ldt))
        );
        match properties.get("zdt") {
            Some(ElementValue::ZonedDateTime(rt)) => {
                assert_eq!(rt.nanosecond(), 987_654_321);
                assert_eq!(rt.offset().local_minus_utc(), 5 * 3600 + 1800);
            }
            other => panic!("unexpected zdt: {other:?}"),
        }
    }
    cadv.set.session_control.rollback().unwrap();
    println!("[stress_boundaries_and_adversarial] 100-op ok, 101-op & >1.8MB rejected atomically, adversarial roundtrip ok");
}

// ---------------------------------------------------------------------------
// 4. High-concurrency WAL stress: 32 concurrent producers + rollover + restart
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_wal_high_concurrency_and_rollover() {
    let env = shared().await;
    let src_id = "stress-wal-src";
    let max_events = 100u64;
    let total_appends = 220usize;
    let concurrency = 16usize;

    let cfg = WriteAheadLogConfig {
        max_events,
        capacity_policy: CapacityPolicy::OverwriteOldest,
    };
    env.wal_provider
        .register(src_id, cfg.clone())
        .await
        .unwrap();

    let start = Instant::now();
    let per_worker = total_appends / concurrency;
    let mut remainder = total_appends % concurrency;
    let mut handles = Vec::with_capacity(concurrency);

    for w in 0..concurrency {
        let count = per_worker + usize::from(remainder > 0);
        remainder = remainder.saturating_sub(1);
        let wal = env.wal_provider.clone();
        handles.push(tokio::spawn(async move {
            let mut seqs = Vec::with_capacity(count);
            for i in 0..count {
                let change = SourceChange::Insert {
                    element: make_node(
                        src_id,
                        &format!("w{w}-e{i}"),
                        "Event",
                        1000 + i as u64,
                        (w * 1000 + i) as i64,
                    ),
                };
                let seq = wal.append(src_id, &change).await.unwrap();
                seqs.push(seq);
            }
            seqs
        }));
    }

    let mut all_seqs = Vec::with_capacity(total_appends);
    for h in handles {
        all_seqs.extend(h.await.unwrap());
    }
    let elapsed = start.elapsed();

    all_seqs.sort_unstable();
    assert_eq!(
        all_seqs,
        (1..=(total_appends as u64)).collect::<Vec<u64>>(),
        "concurrent WAL appends must produce gapless, unique monotonic sequences"
    );

    // Simulate process restart with a fresh provider instance.
    let wal_restarted = CosmosDbWalProvider::with_account_key(
        env.guard.endpoint(),
        env.guard.key(),
        "drasi_cosmos_stress",
        "drasi",
    )
    .with_partition_key_prefix("wal:")
    .with_emulator_mode(true);
    wal_restarted.register(src_id, cfg).await.unwrap();

    let expected_oldest = (total_appends as u64) - max_events + 1;
    assert_eq!(
        wal_restarted.head_sequence(src_id).await.unwrap(),
        total_appends as u64
    );
    assert_eq!(wal_restarted.event_count(src_id).await.unwrap(), max_events);
    assert_eq!(
        wal_restarted.oldest_sequence(src_id).await.unwrap(),
        Some(expected_oldest)
    );

    let retained = wal_restarted
        .read_from(src_id, expected_oldest)
        .await
        .unwrap();
    assert_eq!(retained.len(), max_events as usize);
    assert_eq!(retained.first().unwrap().0, expected_oldest);
    assert_eq!(retained.last().unwrap().0, total_appends as u64);

    // Prune half and clean up.
    let pruned = wal_restarted
        .prune_up_to(src_id, expected_oldest + 49)
        .await
        .unwrap();
    assert_eq!(pruned, 50);
    assert_eq!(wal_restarted.event_count(src_id).await.unwrap(), 50);
    wal_restarted.delete_wal(src_id).await.unwrap();

    println!(
        "[stress_wal_concurrency] {concurrency} tasks x {total_appends} appends (rollover max={max_events}) + restart recovery in {:.2}s ({:.1} appends/s)",
        elapsed.as_secs_f64(),
        total_appends as f64 / elapsed.as_secs_f64(),
    );
}

// ---------------------------------------------------------------------------
// 5. High-volume State Store stress: 500 keys, >250 get_many chunks, concurrent stores
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_state_store_large_batches_and_concurrency() {
    let env = shared().await;
    let start = Instant::now();

    // 5a. Single store with 500 keys -> 5 TransactionalBatch chunks on set_many,
    // 2 ARRAY_CONTAINS chunks on get_many (350 keys > GET_MANY_CHUNK_SIZE=250).
    let big_store = "stress-state-big";
    let entries: Vec<(String, Vec<u8>)> = (0..500)
        .map(|i| {
            (
                format!("k/{i:04}?v#1"),
                format!("value-payload-{i:04}").into_bytes(),
            )
        })
        .collect();
    let entry_refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();

    env.state_store
        .set_many(big_store, &entry_refs)
        .await
        .unwrap();
    assert_eq!(env.state_store.key_count(big_store).await.unwrap(), 500);

    let query_keys: Vec<&str> = entries.iter().take(350).map(|(k, _)| k.as_str()).collect();
    let fetched = env
        .state_store
        .get_many(big_store, &query_keys)
        .await
        .unwrap();
    assert_eq!(fetched.len(), 350);
    for (k, v) in entries.iter().take(350) {
        assert_eq!(fetched.get(k), Some(v));
    }

    // Delete 150 existing + 20 missing keys across multiple chunks -> exact count = 150.
    let mut del_keys: Vec<String> = entries.iter().take(150).map(|(k, _)| k.clone()).collect();
    for m in 0..20 {
        del_keys.push(format!("missing-{m}"));
    }
    let del_refs: Vec<&str> = del_keys.iter().map(String::as_str).collect();
    let deleted = env
        .state_store
        .delete_many(big_store, &del_refs)
        .await
        .unwrap();
    assert_eq!(deleted, 150);
    assert_eq!(env.state_store.key_count(big_store).await.unwrap(), 350);

    let cleared = env.state_store.clear_store(big_store).await.unwrap();
    assert_eq!(cleared, 350);
    assert!(!env.state_store.store_exists(big_store).await.unwrap());

    // 5b. 8 concurrent stores doing rapid point set/get/delete.
    let mut handles = Vec::new();
    for s in 0..8 {
        let store = env.state_store.clone();
        handles.push(tokio::spawn(async move {
            let sid = format!("stress-state-concurrent-{s}");
            for i in 0..20 {
                let k = format!("cp-{i}");
                let v = format!("seq-{s}-{i}").into_bytes();
                store.set(&sid, &k, v.clone()).await.unwrap();
                assert_eq!(store.get(&sid, &k).await.unwrap(), Some(v));
            }
            assert_eq!(store.key_count(&sid).await.unwrap(), 20);
            assert_eq!(store.clear_store(&sid).await.unwrap(), 20);
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    println!(
        "[stress_state_store] 500-key chunked set/get(350)/delete(150+20)/clear + 8 concurrent stores finished in {:.2}s",
        start.elapsed().as_secs_f64()
    );
}

// ---------------------------------------------------------------------------
// 6. Full DrasiLib zero-redb sustained ingestion + aggregation + durable reaction
// ---------------------------------------------------------------------------

struct StressSource {
    base: Arc<SourceBase>,
}

impl StressSource {
    fn new(id: &str) -> Result<Self> {
        let params = SourceBaseParams::new(id).with_dispatch_mode(DispatchMode::Channel);
        Ok(Self {
            base: Arc::new(SourceBase::new(params)?),
        })
    }
}

#[async_trait]
impl Source for StressSource {
    fn id(&self) -> &str {
        self.base.get_id()
    }
    fn type_name(&self) -> &str {
        "stress-source"
    }
    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }
    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }
    async fn start(&self) -> Result<()> {
        self.base
            .set_status(ComponentStatus::Running, Some("Started".into()))
            .await;
        Ok(())
    }
    async fn stop(&self) -> Result<()> {
        self.base.stop_common().await
    }
    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }
    async fn subscribe(
        &self,
        settings: SourceSubscriptionSettings,
    ) -> Result<SubscriptionResponse> {
        self.base
            .subscribe_with_bootstrap(&settings, "stress")
            .await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    async fn initialize(&self, context: SourceRuntimeContext) {
        self.base.initialize(context).await;
    }
}

struct AggTrackerReaction {
    base: ReactionBase,
    latest_by_group: Arc<Mutex<BTreeMap<String, (i64, f64)>>>,
    total_results: Arc<Mutex<usize>>,
}

impl AggTrackerReaction {
    fn new(
        id: &str,
        queries: Vec<String>,
    ) -> (
        Self,
        Arc<Mutex<BTreeMap<String, (i64, f64)>>>,
        Arc<Mutex<usize>>,
    ) {
        let latest = Arc::new(Mutex::new(BTreeMap::new()));
        let total = Arc::new(Mutex::new(0usize));
        let base = ReactionBase::new(ReactionBaseParams::new(id, queries));
        (
            Self {
                base,
                latest_by_group: latest.clone(),
                total_results: total.clone(),
            },
            latest,
            total,
        )
    }
}

#[async_trait]
impl Reaction for AggTrackerReaction {
    fn id(&self) -> &str {
        &self.base.id
    }
    fn type_name(&self) -> &str {
        "stress-agg-reaction"
    }
    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }
    fn query_ids(&self) -> Vec<String> {
        self.base.queries.clone()
    }
    fn auto_start(&self) -> bool {
        self.base.auto_start
    }
    fn is_durable(&self) -> bool {
        true
    }
    fn default_recovery_policy(&self) -> ReactionRecoveryPolicy {
        ReactionRecoveryPolicy::Strict
    }
    async fn initialize(&self, context: ReactionRuntimeContext) {
        self.base.initialize(context).await;
    }
    async fn start(&self) -> Result<()> {
        let shutdown = self.base.create_shutdown_channel().await;
        let initial = self.base.read_all_checkpoints().await.unwrap_or_default();
        let policy = self
            .base
            .resolved_recovery_policy(ReactionRecoveryPolicy::Strict);
        let base = self.base.clone_shared();
        let latest = self.latest_by_group.clone();
        let total = self.total_results.clone();
        let handle = tokio::spawn(async move {
            let _ = base
                .run_standard_loop(shutdown, initial, policy, move |result| {
                    let latest = latest.clone();
                    let total = total.clone();
                    async move {
                        let mut map = latest.lock().await;
                        for diff in &result.results {
                            match diff {
                                ResultDiff::Add { data, .. }
                                | ResultDiff::Update { after: data, .. }
                                | ResultDiff::Aggregation { after: data, .. } => {
                                    if let (Some(g), Some(cnt), Some(sum)) = (
                                        data.get("grp").and_then(|v| v.as_str()),
                                        data.get("cnt").and_then(|v| v.as_i64()),
                                        data.get("total").and_then(|v| v.as_f64()),
                                    ) {
                                        map.insert(g.to_string(), (cnt, sum));
                                    }
                                }
                                ResultDiff::Delete { data, .. } => {
                                    if let Some(g) = data.get("grp").and_then(|v| v.as_str()) {
                                        map.remove(g);
                                    }
                                }
                                _ => {}
                            }
                        }
                        *total.lock().await += 1;
                        Ok(())
                    }
                })
                .await;
        });
        self.base.set_processing_task(handle).await;
        self.base
            .set_status(ComponentStatus::Running, Some("Started".into()))
            .await;
        Ok(())
    }
    async fn stop(&self) -> Result<()> {
        self.base.stop_common().await
    }
    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }
    async fn enqueue_query_result(&self, result: drasi_lib::channels::QueryResult) -> Result<()> {
        self.base.enqueue_query_result(result).await
    }
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_drasi_lib_sustained_aggregation_zero_redb() -> Result<()> {
    let env = shared().await;
    let source = StressSource::new("stress-src")?;
    let source_handle = source.base.clone();
    let (reaction, latest_by_group, total_results) =
        AggTrackerReaction::new("stress-durable-rx", vec!["group-agg".into()]);

    let drasi = DrasiLib::builder()
        .with_id("cosmos-stress-drasi")
        .with_index_provider("cosmos", env.index_provider.clone())
        .with_state_store_provider(env.state_store.clone())
        .with_wal_provider(env.wal_provider.clone())
        .with_source(source)
        .with_query(
            Query::cypher("group-agg")
                .query(
                    "MATCH (m:Metric) RETURN m.grp AS grp, count(m) AS cnt, sum(m.val) AS total, min(m.val) AS min_val",
                )
                .from_source("stress-src")
                .with_storage_backend(StorageBackendRef::Named("cosmos".into()))
                .with_dispatch_mode(DispatchMode::Channel)
                .build(),
        )
        .with_reaction(reaction)
        .build()
        .await?;

    drasi.start().await?;

    // Stream 100 inserts across 5 groups (20 each), then update 20, then delete 20 = 140 source changes.
    let start = Instant::now();
    let base_ts = chrono::Utc::now().timestamp_millis() as u64;
    let mut expected: BTreeMap<String, (i64, f64)> = BTreeMap::new();

    for i in 0..100i64 {
        let grp = format!("g{}", i % 5);
        let val = (i + 1) * 10;
        let entry = expected.entry(grp.clone()).or_insert((0, 0.0));
        entry.0 += 1;
        entry.1 += val as f64;

        let mut props = ElementPropertyMap::new();
        props.insert("grp", ElementValue::String(Arc::from(grp)));
        props.insert("val", ElementValue::Integer(val));
        source_handle
            .dispatch_source_change(SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("stress-src", &format!("m-{i}")),
                        labels: Arc::from(vec![Arc::from("Metric")]),
                        effective_from: base_ts + i as u64,
                    },
                    properties: props,
                },
            })
            .await?;
    }

    // Update first 20 items (+5 each)
    for i in 0..20i64 {
        let grp = format!("g{}", i % 5);
        let new_val = (i + 1) * 10 + 5;
        expected.get_mut(&grp).unwrap().1 += 5.0;

        let mut props = ElementPropertyMap::new();
        props.insert("grp", ElementValue::String(Arc::from(grp)));
        props.insert("val", ElementValue::Integer(new_val));
        source_handle
            .dispatch_source_change(SourceChange::Update {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("stress-src", &format!("m-{i}")),
                        labels: Arc::from(vec![Arc::from("Metric")]),
                        effective_from: base_ts + 1000 + i as u64,
                    },
                    properties: props,
                },
            })
            .await?;
    }

    // Delete last 20 items (80..100)
    for i in 80..100i64 {
        let grp = format!("g{}", i % 5);
        let old_val = (i + 1) * 10;
        let entry = expected.get_mut(&grp).unwrap();
        entry.0 -= 1;
        entry.1 -= old_val as f64;

        source_handle
            .dispatch_source_change(SourceChange::Delete {
                metadata: ElementMetadata {
                    reference: ElementReference::new("stress-src", &format!("m-{i}")),
                    labels: Arc::from(vec![Arc::from("Metric")]),
                    effective_from: base_ts + 2000 + i as u64,
                },
            })
            .await?;
    }

    // Wait for durable reaction to converge on exact expected group counts & sums.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let current = latest_by_group.lock().await.clone();
        if current == expected {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for exact aggregation convergence; expected={expected:?}, got={current:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let elapsed = start.elapsed();
    let rx_count = *total_results.lock().await;
    drasi.stop().await?;

    assert!(env.state_store.store_exists("stress-durable-rx").await?);
    println!(
        "[stress_drasi_lib_aggregation] 140 source changes (100 ins / 20 upd / 20 del, 5 groups, COUNT+SUM+MIN, durable reaction) converged in {:.2}s ({:.1} events/s, {rx_count} reaction batches)",
        elapsed.as_secs_f64(),
        140.0 / elapsed.as_secs_f64(),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// 7. Index Cache Eviction (Complete -> Partial) + Rollback + Cold Restart
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_cache_eviction_partial_fallback_and_restart() {
    let env = shared().await;
    let db = "drasi_cosmos_stress";
    let qid = "stress-cache-eviction";

    // Deliberately tiny cache (32 docs) so the partition starts Complete and overflows
    // into Partial mid-flight across elements, archive, relations, accumulators, LSS,
    // future queue, outbox, live results, and consolidated QueryMeta.
    let small_cache =
        CosmosDbIndexProvider::with_account_key(env.guard.endpoint(), env.guard.key(), db, "drasi")
            .with_partition_key_prefix("idx:")
            .with_emulator_mode(true)
            .with_enable_archive(true)
            .with_cache_size(Some(32));

    let c = small_cache.create_indexes(qid).await.unwrap();
    let sc = c.set.session_control;
    let ei = c.set.element_index;
    let ai = c.set.archive_index;
    let ri = c.set.result_index;
    let fq = c.set.future_queue;
    let cp = c.checkpoint_store.unwrap();
    let ob = c.outbox_writer.unwrap();
    let lr = c.live_results_writer.unwrap();

    let start = Instant::now();

    // Commit 80 nodes (with archive = 160 docs, > 32 cache capacity!) in 4 batches of 20.
    // Batch 1 (~40 docs) already crosses Complete -> Partial; batches 2-4 run strictly in Partial.
    for batch in 0..4u64 {
        sc.begin().await.unwrap();
        for j in 0..20u64 {
            let idx = batch * 20 + j;
            ei.set_element(
                &make_node("src", &format!("ev-{idx}"), "Item", 1000 + idx, idx as i64),
                &vec![0],
            )
            .await
            .unwrap();
        }
        // Update 3 accumulators sharing the same ResultKey (AccumulatorGroup) + LSS + outbox + live result + checkpoint.
        let rkey = ResultKey::InputHash(batch % 2);
        ri.set(
            rkey.clone(),
            ResultOwner::Function(0),
            Some(ValueAccumulator::Count {
                value: (batch as i64 + 1) * 20,
            }),
        )
        .await
        .unwrap();
        ri.set(
            rkey,
            ResultOwner::Function(1),
            Some(ValueAccumulator::Sum {
                value: (batch as f64 + 1.0) * 100.0,
            }),
        )
        .await
        .unwrap();
        ri.increment_value_count(500, OrderedFloat((batch + 1) as f64 * 10.0), 1)
            .await
            .unwrap();
        ob.append_and_trim(qid, batch + 1, &[batch as u8; 128], 1)
            .await
            .unwrap();
        let row_bytes = format!("row-{batch}").into_bytes();
        lr.apply_mutations(
            qid,
            &[RowMutation {
                row_signature: 900 + batch,
                data: Some(row_bytes.as_slice()),
            }],
        )
        .await
        .unwrap();
        cp.stage_checkpoint("src", (batch + 1) * 20, None)
            .await
            .unwrap();
        cp.stage_result_sequence(qid, batch + 1).await.unwrap();
        ri.apply_sequence(batch + 1, &format!("chg-{batch}"))
            .await
            .unwrap();
        sc.commit().await.unwrap();
    }

    // Push a future queue entry in Partial mode.
    sc.begin().await.unwrap();
    fq.push(
        PushType::Always,
        1,
        42,
        &ElementReference::new("src", "ev-0"),
        1000,
        5000,
    )
    .await
    .unwrap();
    sc.commit().await.unwrap();

    // Verify rollback in Partial mode does NOT poison cached or uncached reads.
    sc.begin().await.unwrap();
    ei.set_element(&make_node("src", "ev-0", "Item", 9999, 9999), &vec![0])
        .await
        .unwrap();
    cp.stage_checkpoint("src", 9999, None).await.unwrap();
    ob.append(qid, 999, b"should-rollback").await.unwrap();
    sc.rollback().unwrap();

    // Update ev-0 to a second archive version (ts=2000) and verify archive history in Partial mode.
    sc.begin().await.unwrap();
    ei.set_element(&make_node("src", "ev-0", "Item", 2000, 777), &vec![0])
        .await
        .unwrap();
    sc.commit().await.unwrap();

    // Compare state across THREE brand-new cold-start providers:
    //   1. small_cold (cache=32 -> hydrates directly into Partial)
    //   2. full_cold  (cache=4096 -> hydrates directly into Complete)
    //   3. uncached   (cache=None -> Disabled, pure Cosmos DB reads/queries)
    for (label, cap) in [
        ("cold-partial(32)", Some(32)),
        ("cold-complete(4096)", Some(4096)),
        ("cold-uncached(None)", None),
    ] {
        let p = CosmosDbIndexProvider::with_account_key(
            env.guard.endpoint(),
            env.guard.key(),
            db,
            "drasi",
        )
        .with_partition_key_prefix("idx:")
        .with_emulator_mode(true)
        .with_enable_archive(true)
        .with_cache_size(cap);
        let idx = p.create_indexes(qid).await.unwrap();
        let sc2 = idx.set.session_control;
        let ei2 = idx.set.element_index;
        let ai2 = idx.set.archive_index;
        let ri2 = idx.set.result_index;
        let fq2 = idx.set.future_queue;
        let cp2 = idx.checkpoint_store.unwrap();
        let ob2 = idx.outbox_writer.unwrap();
        let lr2 = idx.live_results_writer.unwrap();

        sc2.begin().await.unwrap();
        // Check first, middle, last, and missing elements.
        let e0 = ei2
            .get_element(&ElementReference::new("src", "ev-0"))
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{label}: missing ev-0"));
        assert_eq!(e0.get_effective_from(), 2000, "{label}: ev-0 version");
        let e79 = ei2
            .get_element(&ElementReference::new("src", "ev-79"))
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{label}: missing ev-79"));
        assert_eq!(e79.get_effective_from(), 1079, "{label}: ev-79 version");
        assert!(
            ei2.get_element(&ElementReference::new("src", "ev-missing"))
                .await
                .unwrap()
                .is_none(),
            "{label}: missing element should be None"
        );

        // Archive point-in-time read on ev-0 (ts=1500 should see v1 at ts=1000).
        let v1 = ai2
            .get_element_as_at(&ElementReference::new("src", "ev-0"), 1500)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{label}: missing archive v1"));
        assert_eq!(v1.get_effective_from(), 1000, "{label}: archive as_at");

        // AccumulatorGroup & LssBucket & ResultSequenceCounter.
        assert!(matches!(
            ri2.get(&ResultKey::InputHash(1), &ResultOwner::Function(0))
                .await
                .unwrap(),
            Some(ValueAccumulator::Count { value: 80 })
        ));
        assert_eq!(
            ri2.get_next(500, None).await.unwrap(),
            Some((OrderedFloat(10.0), 1))
        );
        assert_eq!(
            ri2.get_next(500, Some(OrderedFloat(30.0))).await.unwrap(),
            Some((OrderedFloat(40.0), 1))
        );
        let rseq = ri2.get_sequence().await.unwrap();
        assert_eq!(rseq.sequence, 4, "{label}: result_seq");
        assert_eq!(rseq.source_change_id.as_ref(), "chg-3");
        sc2.rollback().unwrap();

        assert_eq!(
            cp2.read_checkpoint("src").await.unwrap().unwrap().sequence,
            80,
            "{label}: checkpoint"
        );
        assert_eq!(
            cp2.read_result_sequence(qid).await.unwrap(),
            Some(4),
            "{label}: cp result_seq"
        );
        assert_eq!(
            ob2.read_from(qid, 0).await.unwrap().len(),
            4,
            "{label}: outbox"
        );
        assert_eq!(
            lr2.row_count(qid).await.unwrap(),
            4,
            "{label}: live_results"
        );
        assert_eq!(
            fq2.peek_due_time().await.unwrap(),
            Some(5000),
            "{label}: fq"
        );
    }

    println!(
        "[stress_cache_eviction_and_restart] 80 elements + archive + acc/lss/ob/lr/fq/meta across Complete->Partial->3 cold restarts verified in {:.2}s",
        start.elapsed().as_secs_f64()
    );
}

// ---------------------------------------------------------------------------
// 8. State Store Bucket Overflow (>256 KB), Large Spill (>32 KB), Cache Overflow & Same-Store Races
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_state_store_bucket_overflow_spill_and_concurrency() {
    let env = shared().await;
    let db = "drasi_cosmos_stress";
    let start = Instant::now();

    // 8a. Force bucket overflow (>256 KB per bucket) + >32 KB value spills + transitions.
    let overflow_store = "stress-state-bucket-overflow";
    let mut expected: HashMap<String, Vec<u8>> = HashMap::new();

    // 180 x 20 KB entries (~3.6 MB raw, ~4.8 MB base64) spread across 64 buckets, plus
    // 10 x 48 KB large entries (> 32 KB inline limit -> immediate spill).
    // With 180 entries across 64 buckets (~2.8 avg, up to 7-8 max per bucket * ~27 KB b64),
    // several buckets approach/exceed 256 KB while large entries spill directly.
    let mut bulk: Vec<(String, Vec<u8>)> = Vec::with_capacity(190);
    for i in 0..180u32 {
        let k = format!("med-key-{i:04}");
        let v = vec![(i % 251) as u8; 20 * 1024];
        expected.insert(k.clone(), v.clone());
        bulk.push((k, v));
    }
    for i in 0..10u32 {
        let k = format!("big-key-{i:04}");
        let v = vec![(0xC0u8).wrapping_add(i as u8); 48 * 1024];
        expected.insert(k.clone(), v.clone());
        bulk.push((k, v));
    }

    // Write in chunks of 40 so each set_many stays well below Cosmos batch payload ceiling.
    for chunk in bulk.chunks(40) {
        let refs: Vec<(&str, &[u8])> = chunk
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        env.state_store
            .set_many(overflow_store, &refs)
            .await
            .unwrap();
    }
    assert_eq!(
        env.state_store.key_count(overflow_store).await.unwrap(),
        190
    );

    // Flip 5 medium keys to 48 KB (bucket -> spill) and 5 big keys to 64 B (spill -> bucket).
    for i in 0..5u32 {
        let mk = format!("med-key-{i:04}");
        let mv = vec![0xEEu8; 48 * 1024];
        env.state_store
            .set(overflow_store, &mk, mv.clone())
            .await
            .unwrap();
        expected.insert(mk, mv);

        let bk = format!("big-key-{i:04}");
        let bv = format!("shrunk-{i}").into_bytes();
        env.state_store
            .set(overflow_store, &bk, bv.clone())
            .await
            .unwrap();
        expected.insert(bk, bv);
    }

    // Delete 15 mixed keys (some inline, some spilled) + 5 missing keys.
    let mut del_owned: Vec<String> = Vec::new();
    for i in 0..10u32 {
        let k = format!("med-key-{i:04}");
        expected.remove(&k);
        del_owned.push(k);
    }
    for i in 0..5u32 {
        let k = format!("big-key-{i:04}");
        expected.remove(&k);
        del_owned.push(k);
    }
    for i in 0..5u32 {
        del_owned.push(format!("never-existed-{i}"));
    }
    let del_refs: Vec<&str> = del_owned.iter().map(String::as_str).collect();
    let deleted = env
        .state_store
        .delete_many(overflow_store, &del_refs)
        .await
        .unwrap();
    assert_eq!(deleted, 15);

    // Verify exact data via BOTH a tiny-cache provider (cache=16 -> Partial) AND uncached (None).
    for (label, cap) in [("tiny-cache(16)", Some(16)), ("uncached(None)", None)] {
        let p = CosmosDbStateStoreProvider::with_account_key(
            env.guard.endpoint(),
            env.guard.key(),
            db,
            "drasi",
        )
        .with_partition_key_prefix("state:")
        .with_emulator_mode(true)
        .with_cache_size(cap);

        assert_eq!(
            p.key_count(overflow_store).await.unwrap(),
            expected.len(),
            "{label}: key_count mismatch"
        );
        let probe_keys = [
            "med-key-0010",
            "med-key-0179",
            "big-key-0005",
            "big-key-0009",
            "med-key-0000",
        ];
        let got = p.get_many(overflow_store, &probe_keys).await.unwrap();
        assert_eq!(got.len(), 4, "{label}: get_many len");
        for k in &probe_keys[..4] {
            assert_eq!(
                got.get(*k),
                expected.get(*k),
                "{label}: value mismatch for {k}"
            );
        }
    }

    // 8b. 12 concurrent tasks hammering the SAME store_id (shared hash buckets) -> zero lost updates.
    let race_store = "stress-state-same-store-race";
    let mut handles = Vec::new();
    for t in 0..12u32 {
        let store = env.state_store.clone();
        handles.push(tokio::spawn(async move {
            for j in 0..10u32 {
                let k = format!("t{t:02}-k{j:02}");
                let v = format!("payload-{t}-{j}").into_bytes();
                store.set(race_store, &k, v.clone()).await.unwrap();
                assert_eq!(store.get(race_store, &k).await.unwrap(), Some(v));
            }
            // Delete the last 2 keys for this task -> 8 surviving per task.
            for j in 8..10u32 {
                assert!(store
                    .delete(race_store, &format!("t{t:02}-k{j:02}"))
                    .await
                    .unwrap());
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // Verify all 12 * 8 = 96 surviving keys via a fresh uncached provider (confirming Cosmos DB persistence).
    let fresh_uncached = CosmosDbStateStoreProvider::with_account_key(
        env.guard.endpoint(),
        env.guard.key(),
        db,
        "drasi",
    )
    .with_partition_key_prefix("state:")
    .with_emulator_mode(true)
    .with_cache_size(None);
    assert_eq!(fresh_uncached.key_count(race_store).await.unwrap(), 96);
    for t in 0..12u32 {
        for j in 0..8u32 {
            let k = format!("t{t:02}-k{j:02}");
            assert_eq!(
                fresh_uncached.get(race_store, &k).await.unwrap(),
                Some(format!("payload-{t}-{j}").into_bytes())
            );
        }
        for j in 8..10u32 {
            assert_eq!(
                fresh_uncached
                    .get(race_store, &format!("t{t:02}-k{j:02}"))
                    .await
                    .unwrap(),
                None
            );
        }
    }

    assert_eq!(
        env.state_store.clear_store(overflow_store).await.unwrap(),
        expected.len()
    );
    assert_eq!(env.state_store.clear_store(race_store).await.unwrap(), 96);

    println!(
        "[stress_state_store_bucket_overflow] 190 med+big keys (bucket overflow + spill transitions) + 12-way same-store race verified in {:.2}s",
        start.elapsed().as_secs_f64()
    );
}

// ---------------------------------------------------------------------------
// 9. WAL Packed-Batch Torture: 24-way Concurrency, Large Events, Live Prune & RejectIncoming Race
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_wal_packed_batches_torture() {
    let env = shared().await;
    let db = "drasi_cosmos_stress";
    let start = Instant::now();

    // 9a. 24 concurrent writers pushing 360 mixed small + 40 KB events into OverwriteOldest(100)
    //     while a concurrent reader + pruner inspects and prunes mid-stream.
    let src_ow = "stress-wal-torture-ow";
    let cfg_ow = WriteAheadLogConfig {
        max_events: 100,
        capacity_policy: CapacityPolicy::OverwriteOldest,
    };
    env.wal_provider
        .register(src_ow, cfg_ow.clone())
        .await
        .unwrap();

    let mut handles = Vec::new();
    for worker in 0..24u64 {
        let wal = env.wal_provider.clone();
        handles.push(tokio::spawn(async move {
            let mut seqs = Vec::with_capacity(15);
            for j in 0..15u64 {
                let mut props = ElementPropertyMap::new();
                // Every 5th event carries a 40 KB payload to exercise MAX_WAL_BATCH_DOC_BYTES splitting.
                if j % 5 == 0 {
                    props.insert("blob", ElementValue::String(Arc::from("X".repeat(40_000))));
                } else {
                    props.insert("v", ElementValue::Integer((worker * 100 + j) as i64));
                }
                let change = SourceChange::Insert {
                    element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new(src_ow, &format!("w{worker}-{j}")),
                            labels: Arc::from(vec![Arc::from("Evt")]),
                            effective_from: 1000 + worker * 100 + j,
                        },
                        properties: props,
                    },
                };
                seqs.push(wal.append(src_ow, &change).await.unwrap());
            }
            seqs
        }));
    }

    let mut all_seqs = Vec::with_capacity(360);
    for h in handles {
        all_seqs.extend(h.await.unwrap());
    }
    all_seqs.sort_unstable();
    assert_eq!(all_seqs, (1..=360).collect::<Vec<u64>>());
    assert_eq!(env.wal_provider.head_sequence(src_ow).await.unwrap(), 360);
    assert_eq!(env.wal_provider.event_count(src_ow).await.unwrap(), 100);
    assert_eq!(
        env.wal_provider.oldest_sequence(src_ow).await.unwrap(),
        Some(261)
    );

    // Mid-batch prune up to 317 (leaving exact tail 318..=360 = 43 events).
    let pruned = env.wal_provider.prune_up_to(src_ow, 317).await.unwrap();
    assert_eq!(pruned, 57);
    assert_eq!(env.wal_provider.event_count(src_ow).await.unwrap(), 43);
    assert_eq!(
        env.wal_provider.oldest_sequence(src_ow).await.unwrap(),
        Some(318)
    );

    // Cold restart recovery on trimmed packed batches.
    let wal_cold =
        CosmosDbWalProvider::with_account_key(env.guard.endpoint(), env.guard.key(), db, "drasi")
            .with_partition_key_prefix("wal:")
            .with_emulator_mode(true);
    wal_cold.register(src_ow, cfg_ow).await.unwrap();
    assert_eq!(wal_cold.head_sequence(src_ow).await.unwrap(), 360);
    assert_eq!(wal_cold.event_count(src_ow).await.unwrap(), 43);
    assert_eq!(wal_cold.oldest_sequence(src_ow).await.unwrap(), Some(318));
    let tail = wal_cold.read_from(src_ow, 318).await.unwrap();
    assert_eq!(tail.len(), 43);
    assert_eq!(tail.first().unwrap().0, 318);
    assert_eq!(tail.last().unwrap().0, 360);

    // 9b. 24 concurrent writers racing into RejectIncoming(max=100) with 240 total attempts:
    //     EXACTLY 100 must succeed (1..=100, zero gaps/dupes), 140 must return CapacityExhausted.
    let src_rej = "stress-wal-torture-reject";
    env.wal_provider
        .register(
            src_rej,
            WriteAheadLogConfig {
                max_events: 100,
                capacity_policy: CapacityPolicy::RejectIncoming,
            },
        )
        .await
        .unwrap();

    let mut rej_handles = Vec::new();
    for w in 0..24u64 {
        let wal = env.wal_provider.clone();
        rej_handles.push(tokio::spawn(async move {
            let mut ok_seqs = Vec::new();
            let mut rejected = 0usize;
            for j in 0..10u64 {
                let change = SourceChange::Insert {
                    element: make_node(src_rej, &format!("r-{w}-{j}"), "R", 1000 + j, j as i64),
                };
                match wal.append(src_rej, &change).await {
                    Ok(seq) => ok_seqs.push(seq),
                    Err(drasi_lib::WalError::CapacityExhausted(_)) => rejected += 1,
                    Err(other) => panic!("unexpected WAL error under RejectIncoming: {other:?}"),
                }
            }
            (ok_seqs, rejected)
        }));
    }

    let mut accepted = Vec::new();
    let mut rejected_total = 0usize;
    for h in rej_handles {
        let (ok, rej) = h.await.unwrap();
        accepted.extend(ok);
        rejected_total += rej;
    }
    accepted.sort_unstable();
    assert_eq!(accepted, (1..=100).collect::<Vec<u64>>());
    assert_eq!(rejected_total, 140);
    assert_eq!(env.wal_provider.head_sequence(src_rej).await.unwrap(), 100);
    assert_eq!(env.wal_provider.event_count(src_rej).await.unwrap(), 100);

    println!(
        "[stress_wal_packed_batches_torture] 24-way 360 mixed small+40KB appends + mid-batch prune + restart + 24-way RejectIncoming race verified in {:.2}s ({:.1} appends/s)",
        start.elapsed().as_secs_f64(),
        460.0 / start.elapsed().as_secs_f64(),
    );
}

// ---------------------------------------------------------------------------
// 10. LssBucket Overflow (>512 Distinct Keys, Edge Floats) & No-Op Commit Storm
// ---------------------------------------------------------------------------

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn stress_index_lss_overflow_and_noop_commits() {
    let env = shared().await;
    let db = "drasi_cosmos_stress";
    let qid = "stress-lss-overflow-noop";
    let created = env.index_provider.create_indexes(qid).await.unwrap();
    let sc = created.set.session_control;
    let ei = created.set.element_index;
    let ri = created.set.result_index;

    let start = Instant::now();
    let mut reference: BTreeMap<OrderedFloat<f64>, isize> = BTreeMap::new();

    // Insert 560 distinct values (crossing 512 inline limit) including edge floats.
    let mut values: Vec<OrderedFloat<f64>> =
        (0..555).map(|i| OrderedFloat((i as f64) - 250.5)).collect();
    values.push(OrderedFloat(f64::NEG_INFINITY));
    values.push(OrderedFloat(-0.0));
    values.push(OrderedFloat(0.0)); // merges with -0.0!
    values.push(OrderedFloat(f64::INFINITY));
    values.push(OrderedFloat(f64::NAN));

    for chunk in values.chunks(50) {
        sc.begin().await.unwrap();
        for &v in chunk {
            ri.increment_value_count(888, v, 1).await.unwrap();
            *reference.entry(v).or_insert(0) += 1;
        }
        sc.commit().await.unwrap();
    }

    // Remove every 3rd value across both inline and overflow regions.
    let to_remove: Vec<OrderedFloat<f64>> = reference
        .keys()
        .enumerate()
        .filter(|(i, _)| i % 3 == 0)
        .map(|(_, &k)| k)
        .collect();
    for chunk in to_remove.chunks(50) {
        sc.begin().await.unwrap();
        for &v in chunk {
            let cur = reference.remove(&v).unwrap();
            ri.increment_value_count(888, v, -cur).await.unwrap();
        }
        sc.commit().await.unwrap();
    }

    // Verify exact sorted traversal via BOTH warm provider AND fresh uncached provider.
    let uncached =
        CosmosDbIndexProvider::with_account_key(env.guard.endpoint(), env.guard.key(), db, "drasi")
            .with_partition_key_prefix("idx:")
            .with_emulator_mode(true)
            .with_cache_size(None);
    let cold = uncached.create_indexes(qid).await.unwrap();

    for (label, session, ridx) in [
        ("warm-complete", &sc, &ri),
        (
            "cold-uncached",
            &cold.set.session_control,
            &cold.set.result_index,
        ),
    ] {
        session.begin().await.unwrap();
        let mut cursor: Option<OrderedFloat<f64>> = None;
        let mut observed = Vec::new();
        while let Some((val, cnt)) = ridx.get_next(888, cursor).await.unwrap() {
            observed.push((val, cnt));
            cursor = Some(val);
        }
        session.rollback().unwrap();

        let expected_vec: Vec<(OrderedFloat<f64>, isize)> =
            reference.iter().map(|(&k, &v)| (k, v)).collect();
        assert_eq!(
            observed, expected_vec,
            "{label}: LSS sorted traversal mismatch across 512+ overflow boundary"
        );
    }

    // No-op commit storm: seed 1 element, then commit 50 identical upserts (no-op writes
    // are skipped in memory; verify persisted state stays intact without timing assertions
    // that could flake on loaded CI runners).
    let stable_node = make_node("src", "stable-1", "N", 1000, 42);
    sc.begin().await.unwrap();
    ei.set_element(&stable_node, &vec![0]).await.unwrap();
    sc.commit().await.unwrap();

    let noop_start = Instant::now();
    for _ in 0..50 {
        sc.begin().await.unwrap();
        ei.set_element(&stable_node, &vec![0]).await.unwrap();
        sc.commit().await.unwrap();
    }
    let noop_elapsed = noop_start.elapsed();
    sc.begin().await.unwrap();
    let loaded = ei
        .get_element(&ElementReference::new("src", "stable-1"))
        .await
        .unwrap()
        .expect("stable-1 should remain persisted after no-op commits");
    assert_eq!(loaded.as_ref(), &stable_node);
    sc.rollback().unwrap();

    println!(
        "[stress_lss_overflow_and_noop] 560-value LSS overflow traversal (warm+cold exact match) + 50 no-op commits in {:.2}ms (total {:.2}s)",
        noop_elapsed.as_secs_f64() * 1000.0,
        start.elapsed().as_secs_f64(),
    );
}
