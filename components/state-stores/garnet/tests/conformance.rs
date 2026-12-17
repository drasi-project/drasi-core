// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The state store kit against a Redis server.

use drasi_core::interface::StorageDurability;
use drasi_plugin_sdk::testing::{StateStoreCase, StateStoreConformance};
use drasi_state_store_garnet::provider::GarnetStateStoreFactory;
use serde_json::json;
use shared_tests::redis_helpers::setup_redis;

#[tokio::test]
#[ignore = "requires Docker through the existing Redis fixture"]
async fn conformance() -> anyhow::Result<()> {
    let redis = setup_redis().await;
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "garnet-conformance-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let result = run(redis.url(), &root).await;
    redis.cleanup().await;
    let _ = std::fs::remove_dir_all(&root);
    result
}

async fn run(url: &str, root: &std::path::Path) -> anyhow::Result<()> {
    let factory = GarnetStateStoreFactory;
    let suite = StateStoreConformance::new(&factory, root);
    let unknown = json!({"connectionString": url});
    let base = json!({"connectionString": url, "durability": "processRestart"});
    suite
        .declaration(&[
            StateStoreCase {
                configuration: unknown,
                durability: StorageDurability::UNKNOWN,
            },
            StateStoreCase {
                configuration: base.clone(),
                durability: StorageDurability::LOCAL_PROCESS_RESTART,
            },
        ])
        .await?;
    suite.refusals(&[
        (json!({}), "connectionString"),
        (
            json!({"connectionString": "redis://:secret@localhost:6379"}),
            "connectionString",
        ),
        (
            json!({"connectionString": url, "username": "drasi"}),
            "username",
        ),
        (
            json!({"connectionString": url, "durability": "powerLoss"}),
            "durability",
        ),
    ])?;
    // The data is on the server, not in a directory: the schema marks no
    // location, so these two pass without building anything.
    suite.location_rules(&base).await?;
    suite.temporary(&base).await?;
    suite.bundles(&base).await?;
    suite.reopen(&base).await?;
    suite.inventory(&base).await
}
