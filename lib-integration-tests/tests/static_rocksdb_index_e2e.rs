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

//! End-to-end tests for the "statically-linked index backend" path.
//!
//! This exercises exactly how a host such as `drasi-server` is expected to use a
//! statically-compiled index backend crate (here `drasi-index-rocksdb` built with
//! the `plugin-descriptor` feature):
//!
//!   1. Read a `kind` + DTO storage-backend config (the standard plugin format).
//!   2. Look up the matching `IndexBackendPluginDescriptor` by `kind`.
//!   3. Call `create_index_backend(config)` to build an `Arc<dyn IndexBackendPlugin>`
//!      — this is where env-var/secret resolution of fields like `path` happens.
//!   4. Inject it as a *named* provider via `with_index_provider(name, provider)`.
//!   5. Reference it from a query via `StorageBackendRef::Named(name)`.
//!
//! Because there is no FFI boundary when the backend crate is statically linked,
//! `Arc<dyn IndexBackendPlugin>` (defined in `drasi-core`) is shared directly
//! between the backend crate and `drasi-lib`.

use anyhow::Result;
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use drasi_index_rocksdb::RocksDbIndexDescriptor;
use drasi_lib::{
    ComponentStatus, DispatchMode, DrasiLib, Query, Source, SourceBase, SourceBaseParams,
    SourceRuntimeContext, SourceSubscriptionSettings, StorageBackendRef, SubscriptionResponse,
};
use drasi_plugin_sdk::IndexBackendPluginDescriptor;
use drasi_source_application::PropertyMapBuilder;
use serde_json::json;
use tempfile::TempDir;

#[derive(Clone)]
struct TestSourceHandle {
    base: Arc<SourceBase>,
    namespace: Arc<str>,
}

impl TestSourceHandle {
    async fn send_node_insert(
        &self,
        element_id: impl Into<Arc<str>>,
        labels: Vec<impl Into<Arc<str>>>,
        properties: ElementPropertyMap,
    ) -> Result<()> {
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference {
                    namespace: self.namespace.clone(),
                    element_id: element_id.into(),
                },
                labels: Arc::from(labels.into_iter().map(Into::into).collect::<Vec<_>>()),
                effective_from: chrono::Utc::now().timestamp_millis() as u64,
            },
            properties,
        };
        self.base
            .dispatch_source_change(SourceChange::Insert { element })
            .await
    }
}

struct TestSource {
    base: Arc<SourceBase>,
}

impl TestSource {
    fn new(
        id: drasi_core::ComponentId,
        namespace: impl Into<Arc<str>>,
    ) -> Result<(Self, TestSourceHandle)> {
        let base = Arc::new(SourceBase::new(SourceBaseParams::new(id))?);
        let handle = TestSourceHandle {
            base: base.clone(),
            namespace: namespace.into(),
        };
        Ok((Self { base }, handle))
    }
}

#[async_trait]
impl Source for TestSource {
    fn id(&self) -> &drasi_core::ComponentId {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "test"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }

    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }

    async fn start(&self) -> Result<()> {
        self.base
            .set_status(ComponentStatus::Running, Some("Started".to_string()))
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
            .subscribe_with_bootstrap(&settings, self.type_name())
            .await
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn bind_runtime_context(&self, context: SourceRuntimeContext) {
        self.base.bind_runtime_context(context).await;
    }

    fn dispatch_mode(&self) -> DispatchMode {
        DispatchMode::Channel
    }
}

/// Build a RocksDB-backed index provider the way `drasi-server` would: from a
/// JSON storage-backend config, via the statically-linked descriptor.
async fn build_provider_from_config(
    config: &serde_json::Value,
) -> Arc<dyn drasi_core::interface::IndexBackendPlugin> {
    // A real host dispatches on `config["kind"]` to pick the descriptor. We assert
    // the configured kind matches the statically-linked descriptor, then strip the
    // discriminator before handing the DTO body to the factory method.
    let descriptor = RocksDbIndexDescriptor;
    assert_eq!(
        config["kind"].as_str(),
        Some(descriptor.kind()),
        "config kind must match the statically-linked descriptor"
    );

    let mut dto = config.clone();
    dto.as_object_mut()
        .expect("storage backend config must be an object")
        .remove("kind");

    descriptor
        .create_index_backend(&dto)
        .await
        .expect("descriptor should build a RocksDB index backend from config")
}

fn test_source(id: drasi_core::ComponentId) -> Result<(TestSource, TestSourceHandle)> {
    TestSource::new(id, "people")
}

async fn insert_person(handle: &TestSourceHandle, id: &str, name: &str, age: i64) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("name", name)
        .with_integer("age", age)
        .build();
    handle.send_node_insert(id, vec!["Person"], props).await
}

fn person_query(storage_backend: &str) -> drasi_lib::config::QueryConfig {
    Query::cypher(drasi_core::ComponentName::try_new("people").expect("fixture component name"))
        .query("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
        .from_input_by_name(
            drasi_core::ComponentName::try_new("people-src").expect("fixture component name"),
        )
        .auto_start(true)
        .enable_bootstrap(true)
        .with_storage_backend(StorageBackendRef::Named(storage_backend.to_string()))
        .build()
        .expect("valid people query")
}

/// Poll the query results until `expected` rows are present (or time out).
async fn wait_for_results(
    core: &DrasiLib,
    query_id: &drasi_core::ComponentName,
    expected: usize,
) -> Vec<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match core.get_query_results_by_name(query_id).await {
            Ok(results) if results.len() >= expected => return results,
            Ok(results) if tokio::time::Instant::now() >= deadline => return results,
            // Query may still be transitioning to Running, or results not yet
            // materialized; keep polling until the deadline.
            Ok(_) | Err(_) if tokio::time::Instant::now() >= deadline => return Vec::new(),
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Poll until the query reaches the expected status (or time out).
async fn wait_for_query_status(
    core: &DrasiLib,
    query_id: &drasi_core::ComponentName,
    expected: ComponentStatus,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(status) = core.get_query_status_by_name(query_id).await {
            if status == expected {
                return;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("query '{query_id}' did not reach {expected:?} in time");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Proves the full static-link path: descriptor DTO -> provider -> named
/// injection -> query evaluates against the RocksDB-backed index.
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn static_rocksdb_descriptor_drives_query() -> Result<()> {
    let data_dir = TempDir::new()?;

    // Standard `kind` + camelCase DTO storage-backend config, as it would appear
    // in a drasi-server configuration document.
    let backend_config = json!({
        "kind": "rocksdb",
        "path": data_dir.path().to_string_lossy(),
        "enableArchive": false,
    });

    let provider = build_provider_from_config(&backend_config).await;

    let (source, handle) = test_source(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000427")
            .expect("fixture UUID"),
    )?;

    let core = Arc::new(
        lib_integration_tests::query_builder()
            .with_id("static-rocksdb")
            .with_index_provider("rocks-1", provider)
            .with_source(
                drasi_core::ComponentName::try_new("people-src").expect("fixture component name"),
                source,
            )
            .with_query(person_query("rocks-1"))
            .build()
            .await?,
    );

    core.start().await?;
    wait_for_query_status(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        ComponentStatus::Running,
    )
    .await;

    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;

    let results = wait_for_results(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        2,
    )
    .await;
    assert_eq!(
        results.len(),
        2,
        "query backed by RocksDB should return both rows, got: {results:?}"
    );
    let names: Vec<&str> = results.iter().filter_map(|r| r["name"].as_str()).collect();
    assert!(names.contains(&"Alice"), "missing Alice in {results:?}");
    assert!(names.contains(&"Bob"), "missing Bob in {results:?}");

    core.shutdown().await?;
    Ok(())
}

/// Proves the index data built by the statically-linked descriptor is genuinely
/// durable: after a query stop/start cycle, the prior results are recovered from
/// the persisted RocksDB index without re-ingesting any source events.
///
/// This uses the supported restart pattern — `stop_query`/`start_query` on the
/// same `DrasiLib` instance reusing the same provider. (A brand-new provider on
/// the same on-disk path within one process is not exercised here because
/// RocksDB holds a process-level exclusive lock on the data directory.)
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn static_rocksdb_index_persists_across_restart() -> Result<()> {
    let data_dir = TempDir::new()?;
    let backend_config = json!({
        "kind": "rocksdb",
        "path": data_dir.path().to_string_lossy(),
        "enableArchive": false,
    });

    let provider = build_provider_from_config(&backend_config).await;
    let (source, handle) = test_source(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000427")
            .expect("fixture UUID"),
    )?;
    let core = Arc::new(
        lib_integration_tests::query_builder()
            .with_id("static-rocksdb")
            .with_index_provider("rocks-1", provider)
            .with_source(
                drasi_core::ComponentName::try_new("people-src").expect("fixture component name"),
                source,
            )
            // Bootstrap disabled so that, after restart, the rows can only come
            // from the persisted RocksDB index — proving durability rather than
            // re-bootstrap.
            .with_query(
                Query::cypher(
                    drasi_core::ComponentName::try_new("people").expect("fixture component name"),
                )
                .query("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
                .from_input_by_name(
                    drasi_core::ComponentName::try_new("people-src")
                        .expect("fixture component name"),
                )
                .auto_start(true)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("rocks-1".to_string()))
                .build()?,
            )
            .build()
            .await?,
    );

    core.start().await?;
    wait_for_query_status(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        ComponentStatus::Running,
    )
    .await;

    // Ingest 3 rows as live source changes.
    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    insert_person(&handle, "p3", "Carol", 41).await?;
    let results = wait_for_results(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        3,
    )
    .await;
    assert_eq!(results.len(), 3, "first run should ingest 3 rows");

    // Restart the query: in-memory state is discarded, the RocksDB index is
    // re-opened from disk.
    core.stop_query_by_name(
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
    )
    .await?;
    wait_for_query_status(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        ComponentStatus::Stopped,
    )
    .await;
    core.start_query_by_name(
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
    )
    .await?;

    // No re-ingestion: results must be recovered from the persisted index.
    let recovered = wait_for_results(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        3,
    )
    .await;
    let names: Vec<&str> = recovered
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert_eq!(
        recovered.len(),
        3,
        "RocksDB-backed results should survive query restart without re-ingestion, got: {recovered:?}"
    );
    assert!(names.contains(&"Alice"), "missing Alice in {recovered:?}");
    assert!(names.contains(&"Bob"), "missing Bob in {recovered:?}");
    assert!(names.contains(&"Carol"), "missing Carol in {recovered:?}");

    core.shutdown().await?;
    Ok(())
}

/// Proves the fix for issue #627: after `DrasiLib::shutdown()`, the RocksDB
/// process-exclusive lock on the data directory is released, so a **brand-new**
/// `DrasiLib` + provider can reopen the **same** on-disk path **within the same
/// process** and recover the prior query state — without re-ingesting any source
/// events.
///
/// This is exactly the scenario the sibling `..._persists_across_restart` test
/// documents as previously unsupported: before the fix, the query runtime kept the
/// RocksDB handles alive for the whole `DrasiLib` lifetime, so reopening the path in
/// the same process failed with `LOCK: No locks available`.
///
/// The first engine is intentionally kept alive (held in an `Arc`) across the
/// reopen: the fix must free the lock on `shutdown()` itself, not rely on the whole
/// `DrasiLib` being dropped (internal Arcs can keep it alive past `shutdown()`).
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn static_rocksdb_shutdown_releases_lock_for_same_process_reopen() -> Result<()> {
    let data_dir = TempDir::new()?;
    let backend_config = json!({
        "kind": "rocksdb",
        "path": data_dir.path().to_string_lossy(),
        "enableArchive": false,
    });

    // ---- First engine: ingest rows, then shut down permanently. ----
    let provider1 = build_provider_from_config(&backend_config).await;
    let (source1, handle1) = test_source(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000427")
            .expect("fixture UUID"),
    )?;
    let core1 = Arc::new(
        lib_integration_tests::query_builder()
            .with_id("static-rocksdb-reopen")
            .with_index_provider("rocks-1", provider1)
            .with_source(
                drasi_core::ComponentName::try_new("people-src").expect("fixture component name"),
                source1,
            )
            // Bootstrap disabled so that, after reopen, rows can only come from the
            // persisted RocksDB index — proving durability rather than re-bootstrap.
            .with_query(
                Query::cypher(
                    drasi_core::ComponentName::try_new("people").expect("fixture component name"),
                )
                .query("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
                .from_input_by_name(
                    drasi_core::ComponentName::try_new("people-src")
                        .expect("fixture component name"),
                )
                .auto_start(true)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("rocks-1".to_string()))
                .build()?,
            )
            .build()
            .await?,
    );

    core1.start().await?;
    wait_for_query_status(
        &core1,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        ComponentStatus::Running,
    )
    .await;

    insert_person(&handle1, "p1", "Alice", 30).await?;
    insert_person(&handle1, "p2", "Bob", 25).await?;
    insert_person(&handle1, "p3", "Carol", 41).await?;
    let results = wait_for_results(
        &core1,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        3,
    )
    .await;
    assert_eq!(results.len(), 3, "first engine should ingest 3 rows");
    let query_id = core1
        .component_by_name(&drasi_core::ComponentName::try_new("people")?)?
        .id()
        .clone();

    // Permanent teardown — this must release the RocksDB lock even though `core1`
    // (and its provider) remain alive below.
    core1.shutdown().await?;

    // ---- Second engine: reopen the SAME path in the SAME process. ----
    // A fresh provider on the same on-disk path; this open acquires the RocksDB
    // LOCK, which only succeeds if the first engine's `shutdown()` released it.
    let provider2 = build_provider_from_config(&backend_config).await;
    let (source2, _handle2) = test_source(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000427")
            .expect("fixture UUID"),
    )?;
    let core2 = Arc::new(
        lib_integration_tests::query_builder()
            .with_id("static-rocksdb-reopen")
            .with_index_provider("rocks-1", provider2)
            .with_source(
                drasi_core::ComponentName::try_new("people-src").expect("fixture component name"),
                source2,
            )
            .with_query(
                Query::cypher(
                    drasi_core::ComponentName::try_new("people").expect("fixture component name"),
                )
                .with_id(query_id.clone())
                .query("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
                .from_input_by_name(
                    drasi_core::ComponentName::try_new("people-src")
                        .expect("fixture component name"),
                )
                .auto_start(true)
                .enable_bootstrap(false)
                .with_storage_backend(StorageBackendRef::Named("rocks-1".to_string()))
                .build()?,
            )
            .build()
            .await?,
    );

    // If the lock were still held, `start()` would fail while building the indexes
    // ("Failed to build indexes" / "No locks available").
    core2
        .start()
        .await
        .expect("second engine should open the same RocksDB path after shutdown released the lock");

    // No re-ingestion: results must be recovered from the persisted index.
    let recovered = wait_for_results(
        &core2,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        3,
    )
    .await;
    let names: Vec<&str> = recovered
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert_eq!(
        recovered.len(),
        3,
        "reopened engine should recover the persisted rows without re-ingestion, got: {recovered:?}"
    );
    assert!(names.contains(&"Alice"), "missing Alice in {recovered:?}");
    assert!(names.contains(&"Bob"), "missing Bob in {recovered:?}");
    assert!(names.contains(&"Carol"), "missing Carol in {recovered:?}");

    core2.shutdown().await?;

    // Keep the first engine alive until the very end so the test proves the lock was
    // freed by `shutdown()` rather than by dropping `core1`.
    drop(core1);
    Ok(())
}
/// instance-wide `persist_index` flag: a query with **no** `storage_backend` is
/// transparently backed by the default RocksDB provider (rather than falling back
/// to in-memory), and that data is durable across a query stop/start cycle.
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn static_rocksdb_default_provider_backs_unspecified_query() -> Result<()> {
    let data_dir = TempDir::new()?;
    let backend_config = json!({
        "kind": "rocksdb",
        "path": data_dir.path().to_string_lossy(),
        "enableArchive": false,
    });

    let provider = build_provider_from_config(&backend_config).await;
    let (source, handle) = test_source(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000427")
            .expect("fixture UUID"),
    )?;
    let core = Arc::new(
        lib_integration_tests::query_builder()
            .with_id("static-rocksdb")
            // As drasi-server does when persist_index is enabled: register the
            // provider as the default for any query without an explicit backend.
            .with_default_index_provider("rocksdb", provider)
            .with_source(
                drasi_core::ComponentName::try_new("people-src").expect("fixture component name"),
                source,
            )
            // Note: NO with_storage_backend — relies entirely on the default.
            .with_query(
                Query::cypher(
                    drasi_core::ComponentName::try_new("people").expect("fixture component name"),
                )
                .query("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
                .from_input_by_name(
                    drasi_core::ComponentName::try_new("people-src")
                        .expect("fixture component name"),
                )
                .auto_start(true)
                .enable_bootstrap(false)
                .build()?,
            )
            .build()
            .await?,
    );

    core.start().await?;
    wait_for_query_status(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        ComponentStatus::Running,
    )
    .await;

    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    let results = wait_for_results(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        2,
    )
    .await;
    assert_eq!(
        results.len(),
        2,
        "query with no explicit backend should be served by the default RocksDB provider"
    );

    // Restart the query: with bootstrap disabled, recovered rows can only come
    // from the persisted RocksDB index — proving the default provider really is
    // persistent (not in-memory).
    core.stop_query_by_name(
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
    )
    .await?;
    wait_for_query_status(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        ComponentStatus::Stopped,
    )
    .await;
    core.start_query_by_name(
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
    )
    .await?;

    let recovered = wait_for_results(
        &core,
        &drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        2,
    )
    .await;
    let names: Vec<&str> = recovered
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert_eq!(
        recovered.len(),
        2,
        "default-backed results should survive restart without re-ingestion, got: {recovered:?}"
    );
    assert!(names.contains(&"Alice"), "missing Alice in {recovered:?}");
    assert!(names.contains(&"Bob"), "missing Bob in {recovered:?}");

    core.shutdown().await?;
    Ok(())
}
