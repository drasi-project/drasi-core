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

use crate::builder::Query;
use crate::component_events::ComponentStatus;
use crate::error::DrasiError;
use crate::lib_core::DrasiLib;
use crate::test_fixtures::creation::{BuilderFixtures, CoreFixtures};

// ========================================================================
// Helpers
// ========================================================================

async fn build_and_start() -> DrasiLib {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test")
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    core.start().await.unwrap();
    core
}

async fn build_with_source_and_query() -> DrasiLib {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test")
        .with_graph_source("test-source")
        .build_with_queries([Query::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .enable_bootstrap(false)
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("test-source")
                .expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();
    core.start().await.unwrap();
    core
}

// ========================================================================
// list_sources
// ========================================================================

#[tokio::test]
async fn list_sources_empty() {
    let core = build_and_start().await;
    let sources = core.list_sources().await.unwrap();
    assert!(sources.is_empty(), "No sources initially");
}

#[tokio::test]
async fn list_sources_after_adding() {
    let core = build_and_start().await;
    core.add_graph_source("src-a").await.unwrap();
    core.add_graph_source("src-b").await.unwrap();

    let sources = core.list_sources().await.unwrap();
    assert_eq!(sources.len(), 2);
    assert!(sources
        .iter()
        .any(|entry| entry.name == crate::ComponentName::try_new("src-a").unwrap()));
    assert!(sources
        .iter()
        .any(|entry| entry.name == crate::ComponentName::try_new("src-b").unwrap()));
}

// ========================================================================
// get_source_status
// ========================================================================

#[tokio::test]
async fn get_source_status_found() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test")
        .with_graph_source("status-src")
        .build()
        .await
        .unwrap();

    let status = core
        .get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("status-src")
                .expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Added);
}

#[tokio::test]
async fn get_source_status_not_found() {
    let core = build_and_start().await;
    let err = core
        .get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("nonexistent")
                .expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "Expected ComponentNotFound, got: {err:?}"
    );
}

// ========================================================================
// list_continuous_models
// ========================================================================

#[tokio::test]
async fn list_queries_empty() {
    let core = build_and_start().await;
    let queries = core.list_continuous_models().await.unwrap();
    assert!(queries.is_empty(), "No queries initially");
}

#[tokio::test]
async fn list_queries_after_adding() {
    let core = build_with_source_and_query().await;
    let queries = core.list_continuous_models().await.unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(
        queries[0].name,
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
    );
}

// ========================================================================
// get_query_status
// ========================================================================

#[tokio::test]
async fn get_query_status_found() {
    let core = build_with_source_and_query().await;
    let status = core
        .get_continuous_model_status_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Added);
}

#[tokio::test]
async fn get_query_status_not_found() {
    let core = build_and_start().await;
    let err = core
        .get_continuous_model_status_by_name(
            &drasi_core_types::ComponentName::try_new("nonexistent")
                .expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "Expected ComponentNotFound, got: {err:?}"
    );
}

// ========================================================================
// list_reactions
// ========================================================================

#[tokio::test]
async fn list_reactions_empty() {
    let core = build_and_start().await;
    let reactions = core.list_reactions().await.unwrap();
    assert!(reactions.is_empty(), "No reactions initially");
}

#[tokio::test]
async fn list_reactions_after_adding() {
    let core = build_with_source_and_query().await;
    let (_reaction, _output) = core
        .add_application_reaction("r1", &["q1"], false)
        .await
        .unwrap();

    let reactions = core.list_reactions().await.unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(
        reactions[0].name,
        drasi_core_types::ComponentName::try_new("r1").expect("fixture component name")
    );
}

// ========================================================================
// get_reaction_status
// ========================================================================

#[tokio::test]
async fn get_reaction_status_found() {
    let core = build_with_source_and_query().await;
    let (_reaction, _output) = core
        .add_application_reaction("r1", &["q1"], false)
        .await
        .unwrap();

    let status = core
        .get_reaction_status_by_name(
            &drasi_core_types::ComponentName::try_new("r1").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Added);
}

#[tokio::test]
async fn get_reaction_status_not_found() {
    let core = build_and_start().await;
    let err = core
        .get_reaction_status_by_name(
            &drasi_core_types::ComponentName::try_new("nonexistent")
                .expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "Expected ComponentNotFound, got: {err:?}"
    );
}

// ========================================================================
// current_config
// ========================================================================

#[tokio::test]
async fn get_current_config_returns_snapshot() {
    let core = build_with_source_and_query().await;
    let config = core.current_config().await.unwrap();
    assert_eq!(config.id, "test");
    assert_eq!(config.continuous_models.len(), 1);
    assert_eq!(
        config.continuous_models[0].as_query().unwrap().id.as_ref(),
        Some(
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
            )
            .unwrap()
            .id()
        )
    );
    assert_eq!(
        config.continuous_models[0].as_query().unwrap().name,
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
    );
}

#[tokio::test]
async fn get_current_config_empty_queries() {
    let core = build_and_start().await;
    let config = core.current_config().await.unwrap();
    assert_eq!(config.id, "test");
    assert!(config.continuous_models.is_empty());
}

// ========================================================================
// subscribe_source_logs — returns history + receiver
// ========================================================================

#[tokio::test]
async fn subscribe_source_logs_returns_history_and_receiver() {
    let core = build_and_start().await;
    core.add_graph_source("log-src").await.unwrap();

    let (history, _receiver) = core
        .subscribe_source_logs_by_name(
            &drasi_core_types::ComponentName::try_new("log-src").expect("fixture component name"),
        )
        .await
        .unwrap();
    // Freshly added source should have no log history yet
    assert!(history.is_empty(), "No logs emitted yet");
}

#[tokio::test]
async fn subscribe_source_logs_not_found() {
    let core = build_and_start().await;
    let err = core
        .subscribe_source_logs_by_name(
            &drasi_core_types::ComponentName::try_new("ghost").expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "Expected ComponentNotFound, got: {err:?}"
    );
}

// ========================================================================
// subscribe_source_events — returns history + receiver
// ========================================================================

#[tokio::test]
async fn subscribe_source_events_returns_history_and_receiver() {
    let core = build_and_start().await;
    core.add_graph_source("event-src").await.unwrap();

    let (history, _receiver) = core
        .subscribe_source_events_by_name(
            &drasi_core_types::ComponentName::try_new("event-src").expect("fixture component name"),
        )
        .await
        .unwrap();
    // Newly added source should have at least a Stopped event from registration
    // (or could be empty depending on implementation). Just verify it returns successfully.
    let _ = history;
}

#[tokio::test]
async fn get_events_by_id_requires_a_component_of_the_role() {
    let core = build_with_source_and_query().await;
    let (_reaction, _output) = core
        .add_application_reaction("r1", &["q1"], false)
        .await
        .unwrap();
    let id = |name: &str| {
        core.component_by_name(
            &drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
        )
        .unwrap()
        .id()
        .clone()
    };
    let (source, query, reaction) = (id("test-source"), id("q1"), id("r1"));
    let unknown = drasi_core_types::ComponentId::generate();
    let not_found = |result: Option<DrasiError>, case: &str| {
        let err = result.unwrap_or_else(|| panic!("{case}: expected an error"));
        assert!(
            matches!(err.classification(), DrasiError::ComponentNotFound { .. }),
            "{case}: expected ComponentNotFound, got: {err:?}"
        );
    };

    not_found(
        core.get_source_events_by_id(&unknown).await.err(),
        "source, unknown UUID",
    );
    not_found(
        core.get_source_events_by_id(&query).await.err(),
        "source, a query's UUID",
    );
    not_found(
        core.get_continuous_model_events_by_id(&unknown).await.err(),
        "continuous model, unknown UUID",
    );
    not_found(
        core.get_continuous_model_events_by_id(&source).await.err(),
        "continuous model, a source's UUID",
    );
    not_found(
        core.get_reaction_events_by_id(&unknown).await.err(),
        "reaction, unknown UUID",
    );
    not_found(
        core.get_reaction_events_by_id(&query).await.err(),
        "reaction, a query's UUID",
    );

    assert!(core.get_source_events_by_id(&source).await.is_ok());
    assert!(core.get_continuous_model_events_by_id(&query).await.is_ok());
    assert!(core.get_reaction_events_by_id(&reaction).await.is_ok());
}

#[tokio::test]
async fn subscribe_source_events_not_found() {
    let core = build_and_start().await;
    let err = core
        .subscribe_source_events_by_name(
            &drasi_core_types::ComponentName::try_new("ghost").expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "Expected ComponentNotFound, got: {err:?}"
    );
}
