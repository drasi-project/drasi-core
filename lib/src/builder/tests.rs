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
use crate::test_fixtures::creation::BuilderFixtures;
use crate::DrasiLib;

// ==========================================================================
// Query Builder Tests
// ==========================================================================

#[test]
fn test_query_builder_cypher() {
    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
    )
    .auto_start(false)
    .build();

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
    let config = QueryConfigBuilder::gql(
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
    )
    .build();

    assert_eq!(config.query_language, QueryLanguage::Gql);
}

#[test]
fn test_query_builder_multiple_sources() {
    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("test-query").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source2").expect("fixture component name"),
    )
    .build();

    assert_eq!(config.inputs.len(), 2);
}

#[tokio::test]
async fn test_drasi_lib_builder_empty() {
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .build()
        .await
        .unwrap();

    assert!(!core.status().await.is_ok_and(|status| status.running));
}

#[tokio::test]
async fn test_drasi_lib_builder_with_id() {
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_id("test-server")
        .build()
        .await
        .unwrap();

    assert_eq!(core.settings().id, "test-server");
}

#[tokio::test]
async fn test_drasi_lib_builder_with_query_no_source() {
    // Test builder with query configuration that has no source subscriptions
    // In the instance-based approach, sources are added after build()
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_id("test-server")
        .build()
        .await
        .unwrap();
    core.declare_query(
        QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("query1").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        // No from_input() call - query has no source subscriptions
        .auto_start(false)
        .build(),
    )
    .await
    .unwrap();

    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert_eq!(queries.len(), 1);
}

// ==========================================================================
// DrasiLib Builder Integration Tests (from builder_tests.rs)
// ==========================================================================

#[tokio::test]
async fn test_builder_creates_initialized_server() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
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
async fn test_builder_then_add_query() {
    // In the instance-based approach, sources and reactions are added as instances
    // after the builder creates the core. Here we just test query config addition.
    // Source must be registered before a query can reference it
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("complex-server")
        .with_graph_source("source1")
        .build()
        .await;

    assert!(core.is_ok(), "Builder with a query factory should succeed");
    let core = core.unwrap();
    assert!(core.state_guard.is_initialized());
    core.declare_query(
        QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("query1").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("source1").expect("fixture component name"),
        )
        .build(),
    )
    .await
    .unwrap();
    assert_eq!(
        core.components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .len(),
        1
    );
}

// ==========================================================================
// DrasiLibBuilder Unit Tests
// ==========================================================================

#[test]
fn test_builder_with_id_sets_id() {
    let builder = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_id("my-server");
    assert_eq!(builder.server_id, Some("my-server".to_string()));
}

#[test]
fn test_builder_with_id_accepts_string() {
    let builder = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_id(String::from("owned-id"));
    assert_eq!(builder.server_id, Some("owned-id".to_string()));
}

#[test]
fn test_builder_with_priority_queue_capacity() {
    let builder = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_priority_queue_capacity(50000);
    assert_eq!(builder.priority_queue_capacity, Some(50000));
}

#[test]
fn test_builder_default_values() {
    let builder = DrasiLibBuilder::new().with_test_query_factory();
    assert_eq!(builder.server_id, None);
    assert_eq!(builder.priority_queue_capacity, None);
    assert!(builder.state_stores.is_empty());
    assert!(builder.default_state_store.is_none());
}

#[test]
fn test_builder_fluent_chaining() {
    let builder = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_id("chained")
        .with_priority_queue_capacity(20000)
        .with_state_store("mem", Arc::new(drasi_core::graph::InMemoryStateStore));

    assert_eq!(builder.server_id, Some("chained".to_string()));
    assert_eq!(builder.priority_queue_capacity, Some(20000));
    assert_eq!(builder.state_stores.len(), 1);
}

#[tokio::test]
async fn test_builder_default_id_when_none_set() {
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .build()
        .await
        .unwrap();
    assert_eq!(core.settings().id, "drasi-lib");
}

#[tokio::test]
async fn test_builder_query_named_unknown_provider_errors() {
    use crate::state_stores::config::StateStoreRef;

    let query = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_state_store(StateStoreRef::Named("nope".to_string()))
    .build();
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .build()
        .await
        .unwrap();
    core.declare_query(query.clone())
        .await
        .expect("the instance should admit the query node");
    {
        use crate::graph::{GraphError, RealizationState};
        use crate::state_stores::UnknownStateStore;

        let handle = core
            .graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
            )
            .expect("declared query");
        let err = tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_created())
            .await
            .expect("query creation should settle")
            .expect_err("unknown state store should fail query creation");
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
            matches!(source.downcast_ref::<UnknownStateStore>(),
                        Some(UnknownStateStore { name }) if name == "nope"),
            "unexpected backend failure: {source:?}"
        );
        assert_eq!(
            handle.observed().expect("retained query node").realization,
            RealizationState::CreationFailed
        );
        let assigned = core
            .get_continuous_model_config_by_name(
                &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
            )
            .await
            .unwrap()
            .into_query()
            .expect("query form");
        let expected = query.with_assigned_id(handle.id().clone());
        assert_eq!(assigned, expected);
        assert!(core
            .graph_control()
            .unwrap()
            .desired_snapshot()
            .nodes
            .iter()
            .any(|node| node.descriptor.id() == handle.id()));
        core.shutdown().await.result.unwrap();
    }
}

#[tokio::test]
async fn test_builder_query_named_provider_creates_query() {
    use crate::state_stores::config::StateStoreRef;

    let query = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_state_store(StateStoreRef::Named("mem".to_string()))
    .build();
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_state_store("mem", Arc::new(drasi_core::graph::InMemoryStateStore))
        .build()
        .await
        .unwrap();
    core.declare_query(query)
        .await
        .expect("named state store should resolve");
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
        )
        .expect("declared query");
    tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_created())
        .await
        .expect("query creation should settle")
        .expect("query over a named state store should be created");
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_with_default_state_store_sets_default_backend() {
    // A query with no explicit state_store resolves to the default
    // provider injected via with_default_state_store.
    let core = DrasiLibBuilder::new()
        .with_test_query_factory()
        .with_default_state_store("rocks", Arc::new(drasi_core::graph::InMemoryStateStore))
        .build()
        .await
        .expect("build with default state store should succeed");
    core.declare_query(
        QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n) RETURN n")
        .build(),
    )
    .await
    .unwrap();

    match core.config.state_stores.default_backend() {
        Some(crate::state_stores::StateStoreRef::Named(name)) => assert_eq!(name, "rocks"),
        other => panic!("expected default Named(\"rocks\"), got {other:?}"),
    }
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn refused_query_factory_keeps_its_graph_error() {
    // The registry already holds another factory of the query factory's
    // kind, so the registry refuses the builder's query factory.
    let mut factories = crate::graph::FactoryRegistry::standard();
    factories
        .register(crate::graph::test_query_factory())
        .unwrap();
    let error = DrasiLibBuilder::new()
        .with_component_factories(factories)
        .with_query_factory(crate::graph::test_query_factory())
        .build()
        .await
        .err()
        .expect("a second query factory of one kind is refused");
    assert!(
        matches!(error.classification(), DrasiError::InvalidConfig { .. }),
        "{error:?}"
    );
    assert!(
        error.downcast_ref::<crate::graph::GraphError>().is_some(),
        "the registry's GraphError stays the cause: {error:?}"
    );
}

#[test]
fn test_query_cypher_sets_name_and_language_without_adopting_an_id() {
    let q = QueryConfigBuilder::cypher(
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
    let q = QueryConfigBuilder::gql(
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
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
    );
    assert_eq!(q.inputs.len(), 1);
    assert_eq!(q.inputs[0].component.as_name().unwrap().as_str(), "src1");
}

#[test]
fn test_query_from_source_chaining() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("src2").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("src3").expect("fixture component name"),
    );
    assert_eq!(q.inputs.len(), 3);
    assert_eq!(q.inputs[0].component.as_name().unwrap().as_str(), "src1");
    assert_eq!(q.inputs[1].component.as_name().unwrap().as_str(), "src2");
    assert_eq!(q.inputs[2].component.as_name().unwrap().as_str(), "src3");
}

#[test]
fn test_query_auto_start_default_true() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert!(q.auto_start);
}

#[test]
fn test_query_auto_start_false() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .auto_start(false);
    assert!(!q.auto_start);
}

#[test]
fn test_query_enable_bootstrap_default_true() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert!(q.enable_bootstrap);
}

#[test]
fn test_query_enable_bootstrap_false() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .enable_bootstrap(false);
    assert!(!q.enable_bootstrap);
}

#[test]
fn test_query_with_priority_queue_capacity() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    )
    .with_priority_queue_capacity(50000);
    assert_eq!(q.priority_queue_capacity, Some(50000));
}

#[test]
fn test_query_priority_queue_capacity_default_none() {
    let q = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q").expect("fixture component name"),
    );
    assert_eq!(q.priority_queue_capacity, None);
}

#[test]
fn test_query_build_propagates_all_fields() {
    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("full-query").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source-a").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source-b").expect("fixture component name"),
    )
    .auto_start(false)
    .enable_bootstrap(false)
    .with_priority_queue_capacity(50000)
    .build();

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
    assert!(config.joins.is_none());
    assert!(config.middleware.is_empty());
    assert!(config.state_store.is_none());
}

#[test]
fn test_query_build_gql_propagates_language() {
    let config = QueryConfigBuilder::gql(
        drasi_core_types::ComponentName::try_new("gql-full").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("src").expect("fixture component name"),
    )
    .build();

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
    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("defaults-only").expect("fixture component name"),
    )
    .build();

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
    assert!(config.state_store.is_none());
}
