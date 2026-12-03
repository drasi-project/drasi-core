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

use super::*;
use crate::test_helpers::creation::BuilderFixtures;
use crate::DrasiLib;

// ==========================================================================
// Query Builder Tests
// ==========================================================================

#[test]
fn test_query_builder_cypher() {
    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
    )
    .auto_start(false)
    .build()
    .unwrap();

    assert!(config.id.is_none());
    assert_eq!(
        config.name,
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name")
    );
    assert_eq!(config.query, "MATCH (n) RETURN n");
    assert_eq!(config.query_language, QueryLanguage::Cypher);
    assert!(!config.auto_start);
    assert_eq!(config.inputs.len(), 1);
    assert_eq!(
        config.inputs[0].component.as_name().unwrap().as_str(),
        "source1"
    );
}

#[test]
fn test_query_builder_gql() {
    let config = Query::gql(
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
    )
    .build()
    .unwrap();

    assert_eq!(config.query_language, QueryLanguage::Gql);
}

#[test]
fn test_query_builder_multiple_sources() {
    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source2").expect("fixture component name"),
    )
    .build()
    .unwrap();

    assert_eq!(config.inputs.len(), 2);
}

#[tokio::test]
async fn test_drasi_lib_builder_empty() {
    let core = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .build()
        .await
        .unwrap();

    assert!(!core.is_running().await);
}

#[tokio::test]
async fn test_drasi_lib_builder_with_id() {
    let core = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test-server")
        .build()
        .await
        .unwrap();

    assert_eq!(core.config().id, "test-server");
}

#[tokio::test]
async fn test_drasi_lib_builder_with_query_no_source() {
    // Test builder with query configuration that has no source subscriptions
    // In the instance-based approach, sources are added after build()
    let core = DrasiLibBuilder::new()
            .with_query_factory(
                crate::graph::test_query_factory(),
            )
            .with_id("test-server")
            .with_query(
                Query::cypher(drasi_core_types::ComponentName::try_new("query1").expect("fixture component name"))
                    .query("MATCH (n) RETURN n")
                    // No from_input() call - query has no source subscriptions
                    .auto_start(false)
                    .build().unwrap(),
            )
            .build()
            .await
            .unwrap();

    let queries = core.list_queries().await.unwrap();
    assert_eq!(queries.len(), 1);
}

// ==========================================================================
// DrasiLib Builder Integration Tests (from builder_tests.rs)
// ==========================================================================

#[tokio::test]
async fn test_builder_creates_initialized_server() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("builder-test")
        .build()
        .await;

    assert!(core.is_ok(), "Builder should create initialized server");
    let core = core.unwrap();
    assert!(
        core.state_guard.is_initialized(),
        "Server should be initialized"
    );
}

#[tokio::test]
async fn test_builder_with_query() {
    // In the instance-based approach, sources and reactions are added as instances
    // after the builder creates the core. Here we just test query config addition.
    // Source must be registered before a query can reference it
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("complex-server")
        .with_graph_source("source1")
        .with_query(
            Query::cypher(
                drasi_core_types::ComponentName::try_new("query1").expect("fixture component name"),
            )
            .query("MATCH (n) RETURN n")
            .from_input_by_name(
                drasi_core_types::ComponentName::try_new("source1")
                    .expect("fixture component name"),
            )
            .build()
            .unwrap(),
        )
        .build()
        .await;

    assert!(core.is_ok(), "Builder with query should succeed");
    let core = core.unwrap();
    assert!(core.state_guard.is_initialized());
    assert_eq!(core.config.queries.len(), 1);
}

// ==========================================================================
// DrasiLibBuilder Unit Tests
// ==========================================================================

#[test]
fn test_builder_with_id_sets_id() {
    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("my-server");
    assert_eq!(builder.server_id, Some("my-server".to_string()));
}

#[test]
fn test_builder_with_id_accepts_string() {
    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id(String::from("owned-id"));
    assert_eq!(builder.server_id, Some("owned-id".to_string()));
}

#[test]
fn test_builder_with_priority_queue_capacity() {
    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_priority_queue_capacity(50000);
    assert_eq!(builder.priority_queue_capacity, Some(50000));
}

#[test]
fn test_builder_with_dispatch_buffer_capacity() {
    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_dispatch_buffer_capacity(2000);
    assert_eq!(builder.dispatch_buffer_capacity, Some(2000));
}

#[test]
fn test_builder_with_query_adds_to_list() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .build()
    .unwrap();
    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_query(q);
    assert_eq!(builder.query_configs.len(), 1);
    assert!(builder.query_configs[0].id.is_none());
    assert_eq!(
        builder.query_configs[0].name,
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
    );
}

#[test]
fn test_builder_with_multiple_queries() {
    let q1 = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (a) RETURN a")
    .build()
    .unwrap();
    let q2 =
        Query::gql(drasi_core_types::ComponentName::try_new("q2").expect("fixture component name"))
            .query("MATCH (b) RETURN b")
            .build()
            .unwrap();
    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_query(q1)
        .with_query(q2);
    assert_eq!(builder.query_configs.len(), 2);
    assert!(builder.query_configs.iter().all(|query| query.id.is_none()));
    assert_eq!(
        builder.query_configs[0].name,
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
    );
    assert_eq!(
        builder.query_configs[1].name,
        drasi_core_types::ComponentName::try_new("q2").expect("fixture component name")
    );
}

#[test]
fn test_builder_default_values() {
    let builder = DrasiLibBuilder::new().with_query_factory(crate::graph::test_query_factory());
    assert_eq!(builder.server_id, None);
    assert_eq!(builder.priority_queue_capacity, None);
    assert_eq!(builder.dispatch_buffer_capacity, None);
    assert!(builder.query_configs.is_empty());
    assert!(builder.index_providers.is_empty());
    assert!(builder.default_index_backend.is_none());
}

#[test]
fn test_builder_fluent_chaining() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .build()
    .unwrap();

    let builder = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("chained")
        .with_priority_queue_capacity(20000)
        .with_dispatch_buffer_capacity(3000)
        .with_index_provider("mem", Arc::new(drasi_core::graph::InMemoryIndexProvider))
        .with_query(q);

    assert_eq!(builder.server_id, Some("chained".to_string()));
    assert_eq!(builder.priority_queue_capacity, Some(20000));
    assert_eq!(builder.dispatch_buffer_capacity, Some(3000));
    assert_eq!(builder.index_providers.len(), 1);
    assert_eq!(builder.query_configs.len(), 1);
}

#[tokio::test]
async fn test_builder_default_id_when_none_set() {
    let core = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .build()
        .await
        .unwrap();
    assert_eq!(core.config().id, "drasi-lib");
}

#[tokio::test]
async fn test_builder_query_named_unknown_provider_errors() {
    use crate::indexes::config::StorageBackendRef;

    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_storage_backend(StorageBackendRef::Named("nope".to_string()))
    .build()
    .unwrap();
    let result = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_query(query)
        .build()
        .await;
    {
        use crate::graph::{GraphError, RealizationState};
        use crate::indexes::UnknownIndexProvider;

        let core = result.expect("builder should admit the query node");
        let handle = core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
            )
            .expect("declared query");
        let err = tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_created())
            .await
            .expect("query creation should settle")
            .expect_err("unknown index provider should fail query creation");
        let GraphError::Reported { cause } = err else {
            panic!("expected a recorded creation failure: {err:?}");
        };
        let GraphError::Creation {
            component, source, ..
        } = cause.underlying()
        else {
            panic!("unexpected creation failure: {cause:?}");
        };
        assert_eq!(component, handle.id());
        assert!(
            matches!(source.downcast_ref::<UnknownIndexProvider>(),
                        Some(UnknownIndexProvider { name }) if name == "nope"),
            "unexpected backend failure: {source:?}"
        );
        assert_eq!(
            handle.observed().expect("retained query node").realization,
            RealizationState::CreationFailed
        );
        let assigned = core
            .get_query_config_by_name(
                &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
            )
            .await
            .unwrap();
        let expected = core.config().queries[0]
            .clone()
            .with_assigned_id(handle.id().clone());
        assert_eq!(assigned, expected);
        assert!(core
            .graph_control()
            .unwrap()
            .desired_snapshot()
            .nodes
            .iter()
            .any(|node| node.descriptor.id() == handle.id()));
        core.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn test_builder_query_named_provider_creates_query() {
    use crate::indexes::config::StorageBackendRef;

    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_storage_backend(StorageBackendRef::Named("mem".to_string()))
    .build()
    .unwrap();
    let core = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_index_provider("mem", Arc::new(drasi_core::graph::InMemoryIndexProvider))
        .with_query(query)
        .build()
        .await
        .expect("named index provider should resolve");
    let handle = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .expect("declared query");
    tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_created())
        .await
        .expect("query creation should settle")
        .expect("query over a named index provider should be created");
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn test_with_default_index_provider_sets_default_backend() {
    // A query with no explicit storage_backend resolves to the default
    // provider injected via with_default_index_provider.
    let core = DrasiLibBuilder::new()
        .with_query_factory(crate::graph::test_query_factory())
        .with_default_index_provider("rocks", Arc::new(drasi_core::graph::InMemoryIndexProvider))
        .with_query(
            Query::cypher(
                drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .query("MATCH (n) RETURN n")
            .build()
            .unwrap(),
        )
        .build()
        .await
        .expect("build with default index provider should succeed");

    match core.config.index_providers.default_backend() {
        Some(crate::indexes::StorageBackendRef::Named(name)) => assert_eq!(name, "rocks"),
        other => panic!("expected default Named(\"rocks\"), got {other:?}"),
    }
    core.shutdown().await.unwrap();
}

#[test]
fn test_query_cypher_sets_name_and_language_without_adopting_an_id() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("cypher-q").expect("fixture component name"),
    );
    assert!(q.id.is_none());
    assert_eq!(
        q.name,
        drasi_core_types::ComponentName::try_new("cypher-q").expect("fixture component name")
    );
    assert_eq!(q.query_language, QueryLanguage::Cypher);
}

#[test]
fn test_query_gql_sets_name_and_language_without_adopting_an_id() {
    let q = Query::gql(
        drasi_core_types::ComponentName::try_new("gql-q").expect("fixture component name"),
    );
    assert!(q.id.is_none());
    assert_eq!(
        q.name,
        drasi_core_types::ComponentName::try_new("gql-q").expect("fixture component name")
    );
    assert_eq!(q.query_language, QueryLanguage::Gql);
}

#[test]
fn test_query_from_source_adds_source() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
    );
    assert_eq!(q.inputs.len(), 1);
    assert_eq!(q.inputs[0].component.as_name().unwrap().as_str(), "src1");
}

#[test]
fn test_query_from_source_chaining() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("src2").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("src3").expect("fixture component name"),
    );
    assert_eq!(q.inputs.len(), 3);
    assert_eq!(q.inputs[0].component.as_name().unwrap().as_str(), "src1");
    assert_eq!(q.inputs[1].component.as_name().unwrap().as_str(), "src2");
    assert_eq!(q.inputs[2].component.as_name().unwrap().as_str(), "src3");
}

#[test]
fn test_query_auto_start_default_true() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert!(q.auto_start);
}

#[test]
fn test_query_auto_start_false() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .auto_start(false);
    assert!(!q.auto_start);
}

#[test]
fn test_query_enable_bootstrap_default_true() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert!(q.enable_bootstrap);
}

#[test]
fn test_query_enable_bootstrap_false() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .enable_bootstrap(false);
    assert!(!q.enable_bootstrap);
}

#[test]
fn test_query_with_dispatch_mode_broadcast() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_dispatch_mode(DispatchMode::Broadcast);
    assert_eq!(q.dispatch_mode, Some(DispatchMode::Broadcast));
}

#[test]
fn test_query_with_dispatch_mode_channel() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_dispatch_mode(DispatchMode::Channel);
    assert_eq!(q.dispatch_mode, Some(DispatchMode::Channel));
}

#[test]
fn test_query_dispatch_mode_default_none() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert_eq!(q.dispatch_mode, None);
}

#[test]
fn test_query_with_priority_queue_capacity() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_priority_queue_capacity(50000);
    assert_eq!(q.priority_queue_capacity, Some(50000));
}

#[test]
fn test_query_priority_queue_capacity_default_none() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert_eq!(q.priority_queue_capacity, None);
}

#[test]
fn test_query_with_dispatch_buffer_capacity() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_dispatch_buffer_capacity(5000);
    assert_eq!(q.dispatch_buffer_capacity, Some(5000));
}

#[test]
fn test_query_dispatch_buffer_capacity_default_none() {
    let q = Query::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert_eq!(q.dispatch_buffer_capacity, None);
}

#[test]
fn test_query_build_propagates_all_fields() {
    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("full-query").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source-a").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source-b").expect("fixture component name"),
    )
    .auto_start(false)
    .enable_bootstrap(false)
    .with_priority_queue_capacity(50000)
    .with_dispatch_buffer_capacity(2500)
    .with_dispatch_mode(DispatchMode::Broadcast)
    .build()
    .unwrap();

    assert!(config.id.is_none());
    assert_eq!(
        config.name,
        drasi_core_types::ComponentName::try_new("full-query").expect("fixture component name")
    );
    assert_eq!(config.query, "MATCH (n:Person) RETURN n.name");
    assert_eq!(config.query_language, QueryLanguage::Cypher);
    assert_eq!(config.inputs.len(), 2);
    assert_eq!(
        config.inputs[0].component.as_name().unwrap().as_str(),
        "source-a"
    );
    assert_eq!(
        config.inputs[1].component.as_name().unwrap().as_str(),
        "source-b"
    );
    assert!(!config.auto_start);
    assert!(!config.enable_bootstrap);
    assert_eq!(config.priority_queue_capacity, Some(50000));
    assert_eq!(config.dispatch_buffer_capacity, Some(2500));
    assert_eq!(config.dispatch_mode, Some(DispatchMode::Broadcast));
    assert!(config.joins.is_none());
    assert!(config.middleware.is_empty());
    assert!(config.storage_backend.is_none());
}

#[test]
fn test_query_build_gql_propagates_language() {
    let config = Query::gql(
        drasi_core_types::ComponentName::try_new("gql-full").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("src").expect("fixture component name"),
    )
    .build()
    .unwrap();

    assert!(config.id.is_none());
    assert_eq!(
        config.name,
        drasi_core_types::ComponentName::try_new("gql-full").expect("fixture component name")
    );
    assert_eq!(config.query_language, QueryLanguage::Gql);
    assert_eq!(config.query, "MATCH (n) RETURN n");
    assert_eq!(config.inputs.len(), 1);
    // Verify defaults are preserved through build
    assert!(config.auto_start);
    assert!(config.enable_bootstrap);
}

#[test]
fn test_query_build_defaults() {
    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("defaults-only").expect("fixture component name"),
    )
    .build()
    .unwrap();

    assert!(config.id.is_none());
    assert_eq!(
        config.name,
        drasi_core_types::ComponentName::try_new("defaults-only").expect("fixture component name")
    );
    assert_eq!(config.query, "");
    assert_eq!(config.query_language, QueryLanguage::Cypher);
    assert!(config.inputs.is_empty());
    assert!(config.middleware.is_empty());
    assert!(config.auto_start);
    assert!(config.joins.is_none());
    assert!(config.enable_bootstrap);
    assert_eq!(config.priority_queue_capacity, None);
    assert_eq!(config.dispatch_buffer_capacity, None);
    assert_eq!(config.dispatch_mode, None);
    assert!(config.storage_backend.is_none());
}
