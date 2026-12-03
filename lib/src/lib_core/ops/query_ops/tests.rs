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

use crate::component_events::ComponentStatus;
use crate::error::DrasiError;
use crate::test_helpers::creation::BuilderFixtures;
use crate::{DrasiLib, Query};

/// Build a DrasiLib with a single mock source, started and ready for queries.
async fn build_core_with_source() -> DrasiLib {
    let (builder, _source) = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test")
        .with_application_source("test-source");
    let core = builder.build().await.unwrap();
    core.start().await.unwrap();
    core
}

// ========================================================================
// add_query
// ========================================================================

#[tokio::test]
async fn add_query_happy_path() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();

    core.add_query(config).await.unwrap();

    // Query should appear in list
    let queries = core.list_queries().await.unwrap();
    assert!(queries
        .iter()
        .any(|entry| entry.name == crate::ComponentName::try_new("q1").unwrap()));
}

#[tokio::test]
async fn add_query_missing_source_is_retained_as_waiting() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-bad").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("nonexistent-source")
            .expect("fixture component name"),
    )
    .auto_start(false)
    .build()
    .unwrap();

    let handle = core.add_query_with_handle(config).await.unwrap();
    let observed = handle.observed().unwrap();
    assert_eq!(
        observed.realization,
        crate::graph::RealizationState::Blocked
    );
    assert!(observed.failure.is_none());
    assert!(observed
        .waiting_reason()
        .unwrap()
        .contains("nonexistent-source"));
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("q-bad").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

// ========================================================================
// remove_query
// ========================================================================

#[tokio::test]
async fn remove_query_happy_path() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-remove").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();
    core.add_query(config).await.unwrap();

    // Remove should succeed
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("q-remove").expect("fixture component name"),
    )
    .await
    .unwrap();

    // Query should no longer appear in list
    let queries = core.list_queries().await.unwrap();
    assert!(!queries
        .iter()
        .any(|entry| entry.name == crate::ComponentName::try_new("q-remove").unwrap()));
}

#[tokio::test]
async fn remove_query_nonexistent_returns_error() {
    let core = build_core_with_source().await;

    let result = core
        .remove_query_by_name(
            &drasi_core_types::ComponentName::try_new("does-not-exist")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn remove_query_does_not_deregister_a_source() {
    let core = build_core_with_source().await;

    let result = core
        .remove_query_by_name(
            &drasi_core_types::ComponentName::try_new("test-source")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());

    let sources = core.list_sources().await.unwrap();
    assert!(
        sources
            .iter()
            .any(|entry| entry.name == crate::ComponentName::try_new("test-source").unwrap()),
        "remove_query must not deregister a source id, got {sources:?}"
    );
}

// ========================================================================
// list_queries
// ========================================================================

#[tokio::test]
async fn list_queries_empty_then_populated() {
    let core = build_core_with_source().await;

    // Initially no queries
    let queries = core.list_queries().await.unwrap();
    assert!(queries.is_empty(), "expected no queries initially");

    // Add two queries
    let config1 = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-list-1").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();
    let config2 = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-list-2").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();
    core.add_query(config1).await.unwrap();
    core.add_query(config2).await.unwrap();

    let queries = core.list_queries().await.unwrap();
    let names: Vec<_> = queries.iter().map(|entry| &entry.name).collect();
    assert!(names.contains(&&crate::ComponentName::try_new("q-list-1").unwrap()));
    assert!(names.contains(&&crate::ComponentName::try_new("q-list-2").unwrap()));
    assert_eq!(queries.len(), 2);
}

// ========================================================================
// get_query_status
// ========================================================================

#[tokio::test]
async fn get_query_status_returns_correct_status() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-status").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();
    core.add_query(config).await.unwrap();

    // Query added without auto-start should be Added
    let status = core
        .get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("q-status").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Added);
}

#[tokio::test]
async fn get_query_status_nonexistent_returns_error() {
    let core = build_core_with_source().await;

    let result = core
        .get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("ghost-query")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "expected ComponentNotFound, got: {err:?}"
    );
}

// ========================================================================
// start_query / stop_query lifecycle
// ========================================================================

#[tokio::test]
async fn start_and_stop_query_lifecycle() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();
    core.add_query(config).await.unwrap();

    // Subscribe to events before triggering actions
    let mut event_rx = core.subscribe_all_component_events();

    // Start the query
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .await
    .unwrap();

    crate::test_helpers::wait_for_component_status_by_name(
        &mut event_rx,
        &core.component_graph(),
        &crate::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
        ComponentStatus::Running,
        std::time::Duration::from_secs(5),
    )
    .await;
    let status = core
        .get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("q-lifecycle")
                .expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Running);

    // Stop the query
    core.stop_query_by_name(
        &drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .await
    .unwrap();

    crate::test_helpers::wait_for_component_status_by_name(
        &mut event_rx,
        &core.component_graph(),
        &crate::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
        ComponentStatus::Stopped,
        std::time::Duration::from_secs(5),
    )
    .await;
    let status = core
        .get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("q-lifecycle")
                .expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Stopped);
}

// ========================================================================
// get_query_config
// ========================================================================

#[tokio::test]
async fn get_query_config_returns_correct_fields() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-config").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
    .unwrap();
    core.add_query(config).await.unwrap();

    let retrieved = core
        .get_query_config_by_name(
            &drasi_core_types::ComponentName::try_new("q-config").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(
        &retrieved.id,
        core.component_by_name(&retrieved.name).unwrap().id()
    );
    assert_eq!(retrieved.name.as_str(), "q-config");
    assert_eq!(retrieved.query, "MATCH (n:Person) RETURN n.name");
    assert!(!retrieved.auto_start);
    assert_eq!(retrieved.inputs.len(), 1);
    assert_eq!(
        retrieved.inputs[0].component.as_id(),
        Some(
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("test-source")
                    .expect("fixture component name")
            )
            .unwrap()
            .id()
        )
    );
}
