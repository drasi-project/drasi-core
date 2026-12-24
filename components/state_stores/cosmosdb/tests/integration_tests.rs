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

//! Integration tests for `CosmosDbStateStoreProvider` against the Dockerized
//! Azure Cosmos DB Linux vNext emulator.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use drasi_lib::StateStoreProvider;
use drasi_state_store_cosmosdb::CosmosDbStateStoreProvider;
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use tokio::sync::OnceCell;
use uuid::Uuid;

struct SharedCosmos {
    _guard: CosmosEmulatorGuard,
    provider: Arc<CosmosDbStateStoreProvider>,
    prefixed_provider: Arc<CosmosDbStateStoreProvider>,
}

static SHARED_COSMOS: OnceCell<SharedCosmos> = OnceCell::const_new();

async fn shared_cosmos() -> &'static SharedCosmos {
    SHARED_COSMOS
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let provider = Arc::new(
                CosmosDbStateStoreProvider::with_account_key(
                    guard.endpoint(),
                    guard.key(),
                    "drasi_state_store_tests",
                    "state",
                )
                .with_emulator_mode(true)
                .with_auto_create_resources(true),
            );
            let _ = provider.container_client().await.unwrap();

            let prefixed_provider = Arc::new(
                CosmosDbStateStoreProvider::with_account_key(
                    guard.endpoint(),
                    guard.key(),
                    "drasi_state_store_tests",
                    "state",
                )
                .with_partition_key_prefix("state:")
                .with_emulator_mode(true),
            );
            let _ = prefixed_provider.container_client().await.unwrap();

            SharedCosmos {
                _guard: guard,
                provider,
                prefixed_provider,
            }
        })
        .await
}

fn unique_store() -> String {
    format!("store-{}", Uuid::new_v4())
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_basic_crud_and_special_keys() {
    let provider: Arc<dyn StateStoreProvider> = shared_cosmos().await.provider.clone();
    let store = unique_store();

    assert!(provider.is_durable());
    assert!(!provider.store_exists(&store).await.unwrap());
    assert_eq!(provider.key_count(&store).await.unwrap(), 0);
    assert_eq!(provider.get(&store, "missing").await.unwrap(), None);
    assert!(!provider.contains_key(&store, "missing").await.unwrap());
    assert!(!provider.delete(&store, "missing").await.unwrap());

    let special_key = "reaction/checkpoint?query#1\\v2";
    provider
        .set(&store, special_key, b"payload-1".to_vec())
        .await
        .unwrap();

    assert!(provider.store_exists(&store).await.unwrap());
    assert!(provider.contains_key(&store, special_key).await.unwrap());
    assert_eq!(provider.key_count(&store).await.unwrap(), 1);
    assert_eq!(
        provider.get(&store, special_key).await.unwrap(),
        Some(b"payload-1".to_vec())
    );

    // Overwrite
    provider
        .set(&store, special_key, b"payload-2".to_vec())
        .await
        .unwrap();
    assert_eq!(
        provider.get(&store, special_key).await.unwrap(),
        Some(b"payload-2".to_vec())
    );
    assert_eq!(provider.key_count(&store).await.unwrap(), 1);

    // Delete
    assert!(provider.delete(&store, special_key).await.unwrap());
    assert!(!provider.delete(&store, special_key).await.unwrap());
    assert!(!provider.store_exists(&store).await.unwrap());
    provider.sync().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_batch_operations_including_over_100_entries() {
    let provider: Arc<dyn StateStoreProvider> = shared_cosmos().await.provider.clone();
    let store = unique_store();

    // 120 entries exercises chunked TransactionalBatch (> 100 ops).
    let owned: Vec<(String, Vec<u8>)> = (0..120)
        .map(|i| (format!("key-{i:03}"), format!("val-{i}").into_bytes()))
        .collect();
    let refs: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();

    provider.set_many(&store, &refs).await.unwrap();
    assert_eq!(provider.key_count(&store).await.unwrap(), 120);

    let keys_to_get = ["key-000", "key-050", "key-119", "does-not-exist"];
    let found = provider.get_many(&store, &keys_to_get).await.unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!(found.get("key-000"), Some(&b"val-0".to_vec()));
    assert_eq!(found.get("key-050"), Some(&b"val-50".to_vec()));
    assert_eq!(found.get("key-119"), Some(&b"val-119".to_vec()));

    let mut all_keys = provider.list_keys(&store).await.unwrap();
    all_keys.sort();
    assert_eq!(all_keys.len(), 120);
    assert_eq!(all_keys[0], "key-000");
    assert_eq!(all_keys[119], "key-119");

    // delete_many with mix of existing, duplicate, and missing keys returns exact deleted count.
    let deleted = provider
        .delete_many(&store, &["key-000", "key-000", "key-001", "missing"])
        .await
        .unwrap();
    assert_eq!(deleted, 2);
    assert_eq!(provider.key_count(&store).await.unwrap(), 118);

    // clear_store removes the rest and returns exact count.
    let cleared = provider.clear_store(&store).await.unwrap();
    assert_eq!(cleared, 118);
    assert_eq!(provider.key_count(&store).await.unwrap(), 0);
    assert!(!provider.store_exists(&store).await.unwrap());
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_store_and_partition_prefix_isolation() {
    let shared = shared_cosmos().await;
    let store_a = unique_store();
    let store_b = unique_store();

    shared
        .provider
        .set(&store_a, "k", b"from-a".to_vec())
        .await
        .unwrap();
    shared
        .provider
        .set(&store_b, "k", b"from-b".to_vec())
        .await
        .unwrap();
    // Same store_id with partition_key_prefix("state:") must be isolated in the same container.
    shared
        .prefixed_provider
        .set(&store_a, "k", b"from-prefixed-a".to_vec())
        .await
        .unwrap();

    assert_eq!(
        shared.provider.get(&store_a, "k").await.unwrap(),
        Some(b"from-a".to_vec())
    );
    assert_eq!(
        shared.provider.get(&store_b, "k").await.unwrap(),
        Some(b"from-b".to_vec())
    );
    assert_eq!(
        shared.prefixed_provider.get(&store_a, "k").await.unwrap(),
        Some(b"from-prefixed-a".to_vec())
    );

    shared.provider.clear_store(&store_a).await.unwrap();
    assert_eq!(shared.provider.get(&store_a, "k").await.unwrap(), None);
    assert_eq!(
        shared.provider.get(&store_b, "k").await.unwrap(),
        Some(b"from-b".to_vec())
    );
    assert_eq!(
        shared.prefixed_provider.get(&store_a, "k").await.unwrap(),
        Some(b"from-prefixed-a".to_vec())
    );
}

#[tokio::test]
#[ignore = "requires Docker for Cosmos DB emulator"]
async fn test_large_value_spill_transitions_and_uncached_provider() {
    let shared = shared_cosmos().await;
    let store = unique_store();

    let small = b"small-val".to_vec();
    let large = vec![0xABu8; 40 * 1024]; // > 32 KiB inline threshold -> spills to kv:{hash}

    // Inline -> spill -> inline transition on the same key.
    shared
        .provider
        .set(&store, "flex", small.clone())
        .await
        .unwrap();
    assert_eq!(
        shared.provider.get(&store, "flex").await.unwrap(),
        Some(small.clone())
    );
    shared
        .provider
        .set(&store, "flex", large.clone())
        .await
        .unwrap();
    assert_eq!(
        shared.provider.get(&store, "flex").await.unwrap(),
        Some(large.clone())
    );

    // Verify cold uncached provider reads both inline and spilled entries cleanly.
    let uncached = CosmosDbStateStoreProvider::with_account_key(
        shared._guard.endpoint(),
        shared._guard.key(),
        "drasi_state_store_tests",
        "state",
    )
    .with_emulator_mode(true)
    .with_cache_size(None);

    shared
        .provider
        .set(&store, "inline", b"in-bucket".to_vec())
        .await
        .unwrap();
    assert_eq!(uncached.get(&store, "flex").await.unwrap(), Some(large));
    assert_eq!(
        uncached.get(&store, "inline").await.unwrap(),
        Some(b"in-bucket".to_vec())
    );
    assert_eq!(uncached.key_count(&store).await.unwrap(), 2);

    // Transition back from spill to inline via uncached provider and delete.
    uncached.set(&store, "flex", small.clone()).await.unwrap();
    assert_eq!(uncached.get(&store, "flex").await.unwrap(), Some(small));
    assert_eq!(
        uncached
            .delete_many(&store, &["flex", "inline", "absent"])
            .await
            .unwrap(),
        2
    );
    assert!(!uncached.store_exists(&store).await.unwrap());
}
