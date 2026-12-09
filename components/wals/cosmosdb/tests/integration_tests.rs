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

//! Integration tests for `CosmosDbWalProvider` against the Dockerized
//! Azure Cosmos DB Linux vNext emulator.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use drasi_core::interface::FutureElementRef;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_lib::{CapacityPolicy, WalError, WalProvider, WriteAheadLogConfig};
use drasi_wal_cosmosdb::CosmosDbWalProvider;
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use tokio::sync::OnceCell;
use uuid::Uuid;

struct SharedCosmos {
    guard: CosmosEmulatorGuard,
    provider: Arc<CosmosDbWalProvider>,
}

static SHARED_COSMOS: OnceCell<SharedCosmos> = OnceCell::const_new();

async fn shared_cosmos() -> &'static SharedCosmos {
    SHARED_COSMOS
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let provider = Arc::new(
                CosmosDbWalProvider::with_account_key(
                    guard.endpoint(),
                    guard.key(),
                    "drasi_wal_tests",
                    "wal",
                )
                .with_emulator_mode(true)
                .with_auto_create_resources(true),
            );
            let _ = provider.container_client().await.unwrap();
            SharedCosmos { guard, provider }
        })
        .await
}

fn unique_source() -> String {
    format!("src-{}", Uuid::new_v4().simple())
}

fn make_insert(id: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test_source", id),
                labels: Arc::from(vec![Arc::from("TestNode")]),
                effective_from: 1000,
            },
            properties: {
                let mut props = ElementPropertyMap::new();
                props.insert(
                    "name",
                    ElementValue::String(Arc::from(format!("node_{id}"))),
                );
                props.insert("value", ElementValue::Integer(42));
                props
            },
        },
    }
}

fn make_update(id: &str) -> SourceChange {
    SourceChange::Update {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test_source", id),
                labels: Arc::from(vec![Arc::from("TestNode")]),
                effective_from: 2000,
            },
            properties: {
                let mut props = ElementPropertyMap::new();
                props.insert(
                    "name",
                    ElementValue::String(Arc::from(format!("updated_{id}"))),
                );
                props
            },
        },
    }
}

fn make_delete(id: &str) -> SourceChange {
    SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("test_source", id),
            labels: Arc::from(vec![Arc::from("TestNode")]),
            effective_from: 3000,
        },
    }
}

fn make_future(id: &str) -> SourceChange {
    SourceChange::Future {
        future_ref: FutureElementRef {
            element_ref: ElementReference::new("test_source", id),
            original_time: 0,
            due_time: 100,
            group_signature: 0,
        },
    }
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_append_read_prune_and_position_unavailable() {
    let provider: Arc<dyn WalProvider> = shared_cosmos().await.provider.clone();
    let src = unique_source();
    provider
        .register(&src, WriteAheadLogConfig::default())
        .await
        .unwrap();

    assert_eq!(provider.head_sequence(&src).await.unwrap(), 0);
    assert_eq!(provider.oldest_sequence(&src).await.unwrap(), None);
    assert_eq!(provider.event_count(&src).await.unwrap(), 0);
    assert!(provider.read_from(&src, 1).await.unwrap().is_empty());

    let s1 = provider.append(&src, &make_insert("n1")).await.unwrap();
    let s2 = provider.append(&src, &make_update("n1")).await.unwrap();
    let s3 = provider.append(&src, &make_delete("n1")).await.unwrap();
    assert_eq!((s1, s2, s3), (1, 2, 3));
    assert_eq!(provider.head_sequence(&src).await.unwrap(), 3);
    assert_eq!(provider.oldest_sequence(&src).await.unwrap(), Some(1));
    assert_eq!(provider.event_count(&src).await.unwrap(), 3);

    let all = provider.read_from(&src, 1).await.unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0], (1, make_insert("n1")));
    assert_eq!(all[1], (2, make_update("n1")));
    assert_eq!(all[2], (3, make_delete("n1")));

    // Prune <= 2
    let pruned = provider.prune_up_to(&src, 2).await.unwrap();
    assert_eq!(pruned, 2);
    assert_eq!(provider.oldest_sequence(&src).await.unwrap(), Some(3));
    assert_eq!(provider.event_count(&src).await.unwrap(), 1);

    // Reading pruned sequence must return PositionUnavailable
    let err = provider.read_from(&src, 1).await.unwrap_err();
    assert!(matches!(
        err,
        WalError::PositionUnavailable {
            requested: 1,
            oldest_available: Some(3),
            ..
        }
    ));

    // Reading from 3 succeeds
    let tail = provider.read_from(&src, 3).await.unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].0, 3);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_register_idempotency_validation_and_future_rejection() {
    let provider: Arc<dyn WalProvider> = shared_cosmos().await.provider.clone();
    let src = unique_source();

    // Unregistered source returns SourceNotRegistered
    assert!(matches!(
        provider.head_sequence(&src).await,
        Err(WalError::SourceNotRegistered(_))
    ));

    // Register idempotency
    let cfg = WriteAheadLogConfig {
        max_events: 100,
        capacity_policy: CapacityPolicy::RejectIncoming,
    };
    provider.register(&src, cfg.clone()).await.unwrap();
    provider.register(&src, cfg).await.unwrap();

    // Mismatched config returns SourceAlreadyRegistered
    let other_cfg = WriteAheadLogConfig {
        max_events: 200,
        capacity_policy: CapacityPolicy::RejectIncoming,
    };
    assert!(matches!(
        provider.register(&src, other_cfg).await,
        Err(WalError::SourceAlreadyRegistered(_))
    ));

    // Future events must be rejected
    assert!(matches!(
        provider.append(&src, &make_future("f1")).await,
        Err(WalError::InvalidEvent(_))
    ));
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_capacity_policies_reject_and_overwrite() {
    let provider: Arc<dyn WalProvider> = shared_cosmos().await.provider.clone();

    // 1. RejectIncoming (MIN_MAX_EVENTS is 100)
    let src_reject = unique_source();
    provider
        .register(
            &src_reject,
            WriteAheadLogConfig {
                max_events: 100,
                capacity_policy: CapacityPolicy::RejectIncoming,
            },
        )
        .await
        .unwrap();

    for i in 0..100 {
        provider
            .append(&src_reject, &make_insert(&format!("r{i}")))
            .await
            .unwrap();
    }
    let err = provider
        .append(&src_reject, &make_insert("overflow"))
        .await
        .unwrap_err();
    assert!(matches!(err, WalError::CapacityExhausted(_)));
    // Counter must not advance on rejected append
    assert_eq!(provider.head_sequence(&src_reject).await.unwrap(), 100);
    assert_eq!(provider.event_count(&src_reject).await.unwrap(), 100);

    // 2. OverwriteOldest
    let src_ow = unique_source();
    provider
        .register(
            &src_ow,
            WriteAheadLogConfig {
                max_events: 100,
                capacity_policy: CapacityPolicy::OverwriteOldest,
            },
        )
        .await
        .unwrap();

    for i in 0..105 {
        provider
            .append(&src_ow, &make_insert(&format!("o{i}")))
            .await
            .unwrap();
    }
    assert_eq!(provider.head_sequence(&src_ow).await.unwrap(), 105);
    assert_eq!(provider.event_count(&src_ow).await.unwrap(), 100);
    assert_eq!(provider.oldest_sequence(&src_ow).await.unwrap(), Some(6));
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_restart_recovery_concurrent_appends_and_delete_wal() {
    let shared = shared_cosmos().await;
    let src = unique_source();
    let cfg = WriteAheadLogConfig::default();

    shared.provider.register(&src, cfg.clone()).await.unwrap();

    // Concurrent appends must produce strictly unique, monotonic sequences 1..=10
    let mut handles = Vec::new();
    for i in 0..10 {
        let p = shared.provider.clone();
        let s = src.clone();
        handles.push(tokio::spawn(async move {
            p.append(&s, &make_insert(&format!("c{i}"))).await.unwrap()
        }));
    }
    let mut seqs = Vec::new();
    for h in handles {
        seqs.push(h.await.unwrap());
    }
    seqs.sort_unstable();
    assert_eq!(seqs, (1..=10).collect::<Vec<u64>>());

    // Simulate restart with a brand new provider instance pointing at the same Cosmos container.
    let provider2 = CosmosDbWalProvider::with_account_key(
        shared.guard.endpoint(),
        shared.guard.key(),
        "drasi_wal_tests",
        "wal",
    )
    .with_emulator_mode(true);
    provider2.register(&src, cfg).await.unwrap();

    assert_eq!(provider2.head_sequence(&src).await.unwrap(), 10);
    assert_eq!(provider2.event_count(&src).await.unwrap(), 10);
    let seq11 = provider2
        .append(&src, &make_insert("after-restart"))
        .await
        .unwrap();
    assert_eq!(seq11, 11);

    // delete_wal removes all events + metadata and unregisters the source
    provider2.delete_wal(&src).await.unwrap();
    assert!(matches!(
        provider2.head_sequence(&src).await,
        Err(WalError::SourceNotRegistered(_))
    ));

    // Re-registering after delete_wal starts fresh at counter 0
    provider2
        .register(&src, WriteAheadLogConfig::default())
        .await
        .unwrap();
    assert_eq!(provider2.head_sequence(&src).await.unwrap(), 0);
    assert_eq!(provider2.event_count(&src).await.unwrap(), 0);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_packed_batch_mid_batch_prune_and_restart_recovery() {
    let shared = shared_cosmos().await;
    let src = unique_source();
    let cfg = WriteAheadLogConfig {
        max_events: 100,
        capacity_policy: CapacityPolicy::OverwriteOldest,
    };
    shared.provider.register(&src, cfg.clone()).await.unwrap();

    // 16 concurrent appends coalesce into 1-2 packed WalBatchDocs.
    let mut handles = Vec::new();
    for i in 0..16 {
        let p = shared.provider.clone();
        let s = src.clone();
        handles.push(tokio::spawn(async move {
            p.append(&s, &make_insert(&format!("mid-{i}")))
                .await
                .unwrap()
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(shared.provider.event_count(&src).await.unwrap(), 16);

    // Prune mid-batch (<= 7) -> trims packed batch doc cleanly without losing 8..=16.
    let pruned = shared.provider.prune_up_to(&src, 7).await.unwrap();
    assert_eq!(pruned, 7);
    assert_eq!(shared.provider.event_count(&src).await.unwrap(), 9);
    assert_eq!(
        shared.provider.oldest_sequence(&src).await.unwrap(),
        Some(8)
    );

    let events = shared.provider.read_from(&src, 8).await.unwrap();
    assert_eq!(events.len(), 9);
    assert_eq!(events.first().unwrap().0, 8);
    assert_eq!(events.last().unwrap().0, 16);

    // Fresh provider recovers exact trimmed batch state from Cosmos DB.
    let provider2 = CosmosDbWalProvider::with_account_key(
        shared.guard.endpoint(),
        shared.guard.key(),
        "drasi_wal_tests",
        "wal",
    )
    .with_emulator_mode(true);
    provider2.register(&src, cfg).await.unwrap();
    assert_eq!(provider2.event_count(&src).await.unwrap(), 9);
    assert_eq!(provider2.oldest_sequence(&src).await.unwrap(), Some(8));
    assert_eq!(provider2.head_sequence(&src).await.unwrap(), 16);
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_delete_wal_fences_concurrent_appends() {
    let shared = shared_cosmos().await;
    let src = unique_source();
    let cfg = WriteAheadLogConfig::default();
    shared.provider.register(&src, cfg.clone()).await.unwrap();

    // Launch concurrent writers and delete_wal together via a Barrier (no timing sleeps)
    // and assert invariants that hold under every interleaving.
    let barrier = Arc::new(tokio::sync::Barrier::new(13));
    let mut handles = Vec::new();
    for i in 0..12 {
        let p = shared.provider.clone();
        let s = src.clone();
        let b = barrier.clone();
        handles.push(tokio::spawn(async move {
            b.wait().await;
            for j in 0..5 {
                match p.append(&s, &make_insert(&format!("race-{i}-{j}"))).await {
                    Ok(_) => {}
                    Err(WalError::SourceNotRegistered(_)) => break,
                    Err(other) => panic!("unexpected error during delete_wal race: {other:?}"),
                }
            }
        }));
    }
    barrier.wait().await;
    shared.provider.delete_wal(&src).await.unwrap();
    for h in handles {
        h.await.unwrap();
    }

    // Re-registering via a fresh provider MUST find an empty WAL (zero orphaned docs).
    let fresh = CosmosDbWalProvider::with_account_key(
        shared.guard.endpoint(),
        shared.guard.key(),
        "drasi_wal_tests",
        "wal",
    )
    .with_emulator_mode(true);
    fresh.register(&src, cfg).await.unwrap();
    assert_eq!(fresh.head_sequence(&src).await.unwrap(), 0);
    assert_eq!(fresh.event_count(&src).await.unwrap(), 0);
    assert_eq!(fresh.oldest_sequence(&src).await.unwrap(), None);
}
