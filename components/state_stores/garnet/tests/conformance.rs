// Copyright 2025 The Drasi Authors.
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

//! Conformance suite for `GarnetStateStoreProvider` against both Redis and Microsoft Garnet.

#![allow(clippy::unwrap_used)]

use drasi_lib::StateStoreProvider;
use drasi_state_store_garnet::GarnetStateStoreProvider;
use shared_tests::redis_helpers::{setup_garnet, setup_redis, GarnetGuard, RedisGuard};
use std::sync::Arc;
use tokio::sync::OnceCell;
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

fn unique_prefix() -> String {
    format!("t-{}", Uuid::new_v4())
}

async fn run_full_conformance(url: &str, expect_sync_supported: bool) {
    let prefix = unique_prefix();
    let provider: Arc<dyn StateStoreProvider> = Arc::new(
        GarnetStateStoreProvider::new(url)
            .unwrap()
            .with_key_prefix(&prefix),
    );

    assert!(provider.is_durable());

    // get / set / contains_key / delete
    assert_eq!(provider.get("store1", "missing").await.unwrap(), None);
    assert!(!provider.contains_key("store1", "k1").await.unwrap());
    assert!(!provider.store_exists("store1").await.unwrap());
    assert_eq!(provider.key_count("store1").await.unwrap(), 0);

    provider
        .set("store1", "k1", b"value1".to_vec())
        .await
        .unwrap();
    assert_eq!(
        provider.get("store1", "k1").await.unwrap(),
        Some(b"value1".to_vec())
    );
    assert!(provider.contains_key("store1", "k1").await.unwrap());
    assert!(provider.store_exists("store1").await.unwrap());
    assert_eq!(provider.key_count("store1").await.unwrap(), 1);

    // Binary payload with NUL bytes and arbitrary bytes
    let binary = vec![0u8, 1, 2, 255, 0, 42, 128];
    provider.set("store1", "bin", binary.clone()).await.unwrap();
    assert_eq!(provider.get("store1", "bin").await.unwrap(), Some(binary));

    // Overwrite
    provider
        .set("store1", "k1", b"value1-updated".to_vec())
        .await
        .unwrap();
    assert_eq!(
        provider.get("store1", "k1").await.unwrap(),
        Some(b"value1-updated".to_vec())
    );

    // Delete existing vs non-existing
    assert!(provider.delete("store1", "k1").await.unwrap());
    assert!(!provider.delete("store1", "k1").await.unwrap());
    assert_eq!(provider.get("store1", "k1").await.unwrap(), None);

    // Batch operations: empty, single, and multiple keys
    assert!(provider.get_many("store2", &[]).await.unwrap().is_empty());
    provider.set_many("store2", &[]).await.unwrap();
    assert_eq!(provider.delete_many("store2", &[]).await.unwrap(), 0);

    provider
        .set_many("store2", &[("only", b"one".as_slice())])
        .await
        .unwrap();
    let single = provider.get_many("store2", &["only"]).await.unwrap();
    assert_eq!(single.len(), 1);
    assert_eq!(single.get("only"), Some(&b"one".to_vec()));

    provider
        .set_many(
            "store2",
            &[
                ("a", b"1".as_slice()),
                ("b", b"2".as_slice()),
                ("c", b"3".as_slice()),
            ],
        )
        .await
        .unwrap();

    let many = provider
        .get_many("store2", &["a", "missing", "c"])
        .await
        .unwrap();
    assert_eq!(many.len(), 2);
    assert_eq!(many.get("a"), Some(&b"1".to_vec()));
    assert_eq!(many.get("c"), Some(&b"3".to_vec()));

    let mut keys = provider.list_keys("store2").await.unwrap();
    keys.sort();
    assert_eq!(keys, vec!["a", "b", "c", "only"]);
    assert_eq!(provider.key_count("store2").await.unwrap(), 4);

    let deleted = provider
        .delete_many("store2", &["a", "missing", "c"])
        .await
        .unwrap();
    assert_eq!(deleted, 2);
    assert_eq!(provider.key_count("store2").await.unwrap(), 2);

    // Partition isolation
    provider
        .set("iso-a", "shared-key", b"from-a".to_vec())
        .await
        .unwrap();
    provider
        .set("iso-b", "shared-key", b"from-b".to_vec())
        .await
        .unwrap();
    assert_eq!(
        provider.get("iso-a", "shared-key").await.unwrap(),
        Some(b"from-a".to_vec())
    );
    assert_eq!(
        provider.get("iso-b", "shared-key").await.unwrap(),
        Some(b"from-b".to_vec())
    );

    // clear_store returns exact deleted count and leaves other partitions intact
    let cleared = provider.clear_store("iso-a").await.unwrap();
    assert_eq!(cleared, 1);
    assert!(!provider.store_exists("iso-a").await.unwrap());
    assert_eq!(provider.clear_store("iso-a").await.unwrap(), 0);
    assert_eq!(
        provider.get("iso-b", "shared-key").await.unwrap(),
        Some(b"from-b".to_vec())
    );

    // sync must use a real server durability barrier and error when none is enabled
    let sync_result = provider.sync().await;
    if expect_sync_supported {
        sync_result.unwrap();
    } else {
        assert!(
            matches!(sync_result, Err(drasi_lib::StateStoreError::StorageError(_))),
            "expected StorageError when server has no durability barrier enabled, got {sync_result:?}"
        );
    }

    // Persistence across fresh provider instance with same prefix
    let reopened = GarnetStateStoreProvider::connect(url)
        .await
        .unwrap()
        .with_key_prefix(&prefix);
    assert_eq!(
        reopened.get("iso-b", "shared-key").await.unwrap(),
        Some(b"from-b".to_vec())
    );

    // Key prefix isolation
    let other_prefix = GarnetStateStoreProvider::new(url)
        .unwrap()
        .with_key_prefix(unique_prefix());
    assert_eq!(other_prefix.get("iso-b", "shared-key").await.unwrap(), None);

    // Concurrent access
    let mut handles = Vec::new();
    for i in 0..8 {
        let p = provider.clone();
        handles.push(tokio::spawn(async move {
            for j in 0..10 {
                let k = format!("k-{i}-{j}");
                let v = format!("v-{i}-{j}").into_bytes();
                p.set("concurrent", &k, v.clone()).await.unwrap();
                assert_eq!(p.get("concurrent", &k).await.unwrap(), Some(v));
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(provider.key_count("concurrent").await.unwrap(), 80);

    // Cleanup test keys
    let _ = provider.clear_store("store1").await;
    let _ = provider.clear_store("store2").await;
    let _ = provider.clear_store("iso-b").await;
    let _ = provider.clear_store("concurrent").await;
}

#[tokio::test]
async fn state_store_conformance_redis() {
    let url = redis_url().await;
    run_full_conformance(&url, true).await;
}

#[tokio::test]
async fn state_store_conformance_garnet() {
    let url = garnet_url().await;
    // Default Garnet container runs without --aof / --checkpointdir, so sync()
    // must report that no server durability barrier is enabled.
    run_full_conformance(&url, false).await;
}
