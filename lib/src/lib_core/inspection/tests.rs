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

use crate::builder::QueryConfigBuilder;
use crate::error::DrasiError;
use crate::graph::LifecycleState;
use crate::lib_core::DrasiLib;
use crate::status::LogSelector;
use crate::test_fixtures::creation::{BuilderFixtures, CoreFixtures};
use futures::StreamExt as _;

// ========================================================================
// Helpers
// ========================================================================

async fn build_and_start() -> DrasiLib {
    let core = DrasiLib::builder()
        .with_test_query_factory()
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
        .with_test_query_factory()
        .with_id("test")
        .with_graph_source("test-source")
        .build_with_queries([QueryConfigBuilder::cypher(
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
// components (sources)
// ========================================================================

#[tokio::test]
async fn list_sources_empty() {
    let core = build_and_start().await;
    let sources = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Source,
        ))
        .await
        .unwrap();
    assert!(sources.is_empty(), "No sources initially");
}

#[tokio::test]
async fn list_sources_after_adding() {
    let core = build_and_start().await;
    core.add_graph_source("src-a").await.unwrap();
    core.add_graph_source("src-b").await.unwrap();

    let sources = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Source,
        ))
        .await
        .unwrap();
    assert_eq!(sources.len(), 2);
    assert!(sources.iter().any(|entry| entry.name == "src-a"));
    assert!(sources.iter().any(|entry| entry.name == "src-b"));
}

// ========================================================================
// component state (source)
// ========================================================================

#[tokio::test]
async fn get_source_status_found() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("test")
        .with_graph_source("status-src")
        .build()
        .await
        .unwrap();

    let status = core.component("status-src").await.unwrap().state;
    assert_eq!(status, LifecycleState::Stopped);
}

#[tokio::test]
async fn get_source_status_not_found() {
    let core = build_and_start().await;
    let err = core.component("nonexistent").await.unwrap_err();
    assert!(
        matches!(err, DrasiError::NotFound { .. }),
        "Expected NotFound, got: {err:?}"
    );
}

// ========================================================================
// components (continuous models)
// ========================================================================

#[tokio::test]
async fn list_queries_empty() {
    let core = build_and_start().await;
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert!(queries.is_empty(), "No queries initially");
}

#[tokio::test]
async fn list_queries_after_adding() {
    let core = build_with_source_and_query().await;
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].name, "q1");
}

// ========================================================================
// component state (query)
// ========================================================================

#[tokio::test]
async fn get_query_status_found() {
    let core = build_with_source_and_query().await;
    let status = core.component("q1").await.unwrap().state;
    assert_eq!(status, LifecycleState::Stopped);
}

#[tokio::test]
async fn get_query_status_not_found() {
    let core = build_and_start().await;
    let err = core.component("nonexistent").await.unwrap_err();
    assert!(
        matches!(err, DrasiError::NotFound { .. }),
        "Expected NotFound, got: {err:?}"
    );
}

// ========================================================================
// components (reactions)
// ========================================================================

#[tokio::test]
async fn list_reactions_empty() {
    let core = build_and_start().await;
    let reactions = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Reaction,
        ))
        .await
        .unwrap();
    assert!(reactions.is_empty(), "No reactions initially");
}

#[tokio::test]
async fn list_reactions_after_adding() {
    let core = build_with_source_and_query().await;
    let (_reaction, _output) = core
        .add_application_reaction("r1", &["q1"], false)
        .await
        .unwrap();

    let reactions = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::Reaction,
        ))
        .await
        .unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].name, "r1");
}

// ========================================================================
// component state (reaction)
// ========================================================================

#[tokio::test]
async fn get_reaction_status_found() {
    let core = build_with_source_and_query().await;
    let (_reaction, _output) = core
        .add_application_reaction("r1", &["q1"], false)
        .await
        .unwrap();

    let status = core.component("r1").await.unwrap().state;
    assert_eq!(status, LifecycleState::Stopped);
}

#[tokio::test]
async fn get_reaction_status_not_found() {
    let core = build_and_start().await;
    let err = core.component("nonexistent").await.unwrap_err();
    assert!(
        matches!(err, DrasiError::NotFound { .. }),
        "Expected NotFound, got: {err:?}"
    );
}

// ========================================================================
// configuration
// ========================================================================

#[tokio::test]
async fn get_current_config_returns_snapshot() {
    let core = build_with_source_and_query().await;
    assert_eq!(core.id(), "test");
    let configuration = core.configuration().unwrap();
    let q1 = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .unwrap()
        .id()
        .clone();
    let stored = configuration
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == &q1)
        .expect("the query is in the accepted configuration");
    assert_eq!(
        stored.name,
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
    );
}

#[tokio::test]
async fn get_current_config_empty_queries() {
    let core = build_and_start().await;
    assert_eq!(core.id(), "test");
    assert!(core
        .configuration()
        .unwrap()
        .desired
        .topology
        .components
        .is_empty());
}

// ========================================================================
// logs — kept lines, then live ones
// ========================================================================

#[tokio::test]
async fn subscribe_source_logs_returns_history_and_receiver() {
    let core = build_and_start().await;
    core.add_graph_source("log-src").await.unwrap();

    let mut lines = Box::pin(
        core.logs(LogSelector::Component("log-src".into()))
            .await
            .unwrap(),
    );
    // Freshly added source should have no log history yet
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), lines.next())
            .await
            .is_err(),
        "No logs emitted yet"
    );
}

#[tokio::test]
async fn subscribe_source_logs_not_found() {
    let core = build_and_start().await;
    let Err(err) = core.logs(LogSelector::Component("ghost".into())).await else {
        panic!("logs of an unknown component");
    };
    assert!(
        matches!(err, DrasiError::NotFound { .. }),
        "Expected NotFound, got: {err:?}"
    );
}
