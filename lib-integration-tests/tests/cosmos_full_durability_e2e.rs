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

//! End-to-end zero-`redb` durability test running `DrasiLib` with Cosmos DB
//! across all three persistence surfaces:
//! - `CosmosDbIndexProvider` (query index, checkpoints, outbox, live results)
//! - `CosmosDbStateStoreProvider` (durable reaction state & checkpoints)
//! - `CosmosDbWalProvider` (transient source WAL)

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
};
use drasi_index_cosmosdb::CosmosDbIndexProvider;
use drasi_lib::reactions::{Reaction, ReactionBase, ReactionBaseParams};
use drasi_lib::{
    ComponentStatus, DispatchMode, DrasiLib, Query, ReactionRecoveryPolicy, ReactionRuntimeContext,
    Source, SourceBase, SourceBaseParams, SourceRuntimeContext, SourceSubscriptionSettings,
    StateStoreProvider, StorageBackendRef, SubscriptionResponse, WalProvider, WriteAheadLogConfig,
};
use drasi_state_store_cosmosdb::CosmosDbStateStoreProvider;
use drasi_wal_cosmosdb::CosmosDbWalProvider;
use shared_tests::cosmos_helpers::setup_cosmos_emulator;
use tokio::sync::Mutex;

struct TestSource {
    base: Arc<SourceBase>,
}

impl TestSource {
    fn new(id: &str) -> Result<Self> {
        Ok(Self {
            base: Arc::new(SourceBase::new(SourceBaseParams::new(id))?),
        })
    }
}

#[async_trait]
impl Source for TestSource {
    fn id(&self) -> &str {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "test-cosmos"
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
        self.base.subscribe_with_bootstrap(&settings, "test").await
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn initialize(&self, context: SourceRuntimeContext) {
        self.base.initialize(context).await;
    }
}

struct DurableMemoryReaction {
    base: ReactionBase,
    received: Arc<Mutex<Vec<u64>>>,
}

impl DurableMemoryReaction {
    fn new(id: &str, queries: Vec<String>) -> (Self, Arc<Mutex<Vec<u64>>>) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let base = ReactionBase::new(ReactionBaseParams::new(id, queries));
        (
            Self {
                base,
                received: received.clone(),
            },
            received,
        )
    }
}

#[async_trait]
impl Reaction for DurableMemoryReaction {
    fn id(&self) -> &str {
        &self.base.id
    }

    fn type_name(&self) -> &str {
        "durable-test"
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
        let received = self.received.clone();
        let handle = tokio::spawn(async move {
            let _ = base
                .run_standard_loop(shutdown, initial, policy, move |result| {
                    let received = received.clone();
                    async move {
                        received.lock().await.push(result.sequence);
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
async fn drasi_lib_runs_full_durability_on_cosmosdb_without_redb() -> Result<()> {
    let emulator = setup_cosmos_emulator().await;
    let db = "drasi_full_durability_e2e";

    // Share a single Cosmos DB container across all three durability surfaces via partition prefixes.
    let index_provider = Arc::new(
        CosmosDbIndexProvider::with_account_key(emulator.endpoint(), emulator.key(), db, "drasi")
            .with_partition_key_prefix("idx:")
            .with_emulator_mode(true)
            .with_auto_create_resources(true),
    );
    let state_store = Arc::new(
        CosmosDbStateStoreProvider::with_account_key(
            emulator.endpoint(),
            emulator.key(),
            db,
            "drasi",
        )
        .with_partition_key_prefix("state:")
        .with_emulator_mode(true)
        .with_auto_create_resources(true),
    );
    let wal_provider = Arc::new(
        CosmosDbWalProvider::with_account_key(emulator.endpoint(), emulator.key(), db, "drasi")
            .with_partition_key_prefix("wal:")
            .with_emulator_mode(true)
            .with_auto_create_resources(true),
    );

    // Pre-create container with the index composite indexing policy (superset of WAL & state needs).
    let _ = index_provider.container_client().await?;

    // Verify WAL works in the shared container alongside index & state store.
    wal_provider
        .register("src-1", WriteAheadLogConfig::default())
        .await?;
    let wal_seq = wal_provider
        .append(
            "src-1",
            &SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("src-1", "wal-item-1"),
                        labels: Arc::from(vec![Arc::from("Reading")]),
                        effective_from: 1000,
                    },
                    properties: ElementPropertyMap::new(),
                },
            },
        )
        .await?;
    assert_eq!(wal_seq, 1);

    let source = TestSource::new("src-1")?;
    let source_handle = source.base.clone();
    let (reaction, received) =
        DurableMemoryReaction::new("durable-r1", vec!["high-readings".into()]);

    let drasi = DrasiLib::builder()
        .with_id("cosmos-only-drasi")
        .with_index_provider("cosmos", index_provider)
        .with_state_store_provider(state_store.clone())
        .with_wal_provider(wal_provider.clone())
        .with_source(source)
        .with_query(
            Query::cypher("high-readings")
                .query("MATCH (r:Reading) WHERE r.val > 10 RETURN r.val AS val")
                .from_source("src-1")
                .with_storage_backend(StorageBackendRef::Named("cosmos".into()))
                .with_dispatch_mode(DispatchMode::Channel)
                .build(),
        )
        .with_reaction(reaction)
        .build()
        .await?;

    // Durable reaction startup validation passes with Cosmos DB index + Cosmos DB state store (no redb).
    drasi.start().await?;

    // Emit matching event via TestSource's SourceBase.
    let mut props = ElementPropertyMap::new();
    props.insert("val", ElementValue::Integer(42));
    source_handle
        .dispatch_source_change(SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("src-1", "r-1"),
                    labels: Arc::from(vec![Arc::from("Reading")]),
                    effective_from: chrono::Utc::now().timestamp_millis() as u64,
                },
                properties: props,
            },
        })
        .await?;

    // Wait for the durable reaction to receive the result.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if !received.lock().await.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for durable reaction result"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    drasi.stop().await?;

    // Confirm durable reaction checkpoint was persisted in Cosmos DB state store (no redb).
    assert!(
        state_store.store_exists("durable-r1").await?,
        "durable reaction checkpoint should be persisted in Cosmos DB state store"
    );

    // Confirm WAL entry is still intact and isolated from index/state partitions in the shared container.
    let wal_events = wal_provider.read_from("src-1", 1).await?;
    assert_eq!(wal_events.len(), 1);

    emulator.cleanup().await;
    Ok(())
}
