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
use crate::test_fixtures::scripted;
use crate::DrasiLib;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;

#[tokio::test]
async fn test_drasi_lib_builder_empty() {
    let core = DrasiLibBuilder::new().build().await.unwrap();

    assert!(!core.status().await.is_ok_and(|status| status.running));
}

#[tokio::test]
async fn test_drasi_lib_builder_with_id() {
    let core = DrasiLibBuilder::new()
        .with_id("test-server")
        .build()
        .await
        .unwrap();

    assert_eq!(core.settings().id, "test-server");
}

#[tokio::test]
async fn test_drasi_lib_builder_with_query_no_source() {
    // A query is accepted before the source that it reads.
    let core = DrasiLibBuilder::new()
        .with_component::<ContinuousQuery>()
        .with_id("test-server")
        .build()
        .await
        .unwrap();
    let query = Query::cypher("MATCH (n) RETURN n")
        .input("later")
        .auto_start(false);
    core.add_continuous_model("query1", query).await.unwrap();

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
    let core = DrasiLib::builder().with_id("builder-test").build().await;

    assert!(core.is_ok(), "Builder should create initialized server");
    let core = core.unwrap();
    assert!(
        core.state_guard.is_initialized(),
        "Server should be initialized"
    );
}

#[tokio::test]
async fn test_builder_then_add_query() {
    // The source is registered before a query names it.
    let scripts = drasi_scripted_components::Scripts::new();
    let core = scripted::builder(&scripts)
        .with_component::<ContinuousQuery>()
        .with_source("source1", scripted::source(true))
        .build()
        .await;

    assert!(core.is_ok(), "Builder with a query plugin should succeed");
    let core = core.unwrap();
    assert!(core.state_guard.is_initialized());
    let query = Query::cypher("MATCH (n) RETURN n").input("source1");
    core.add_continuous_model("query1", query).await.unwrap();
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
    let builder = DrasiLibBuilder::new().with_id("my-server");
    assert_eq!(builder.server_id, Some("my-server".to_string()));
}

#[test]
fn test_builder_with_id_accepts_string() {
    let builder = DrasiLibBuilder::new().with_id(String::from("owned-id"));
    assert_eq!(builder.server_id, Some("owned-id".to_string()));
}

#[test]
fn test_builder_default_values() {
    let builder = DrasiLibBuilder::new();
    assert_eq!(builder.server_id, None);
    assert!(builder.state_stores.is_empty());
}

#[test]
fn test_builder_fluent_chaining() {
    let builder = DrasiLibBuilder::new()
        .with_id("chained")
        .with_state_store("mem", Arc::new(drasi_core::graph::InMemoryStateStore));

    assert_eq!(builder.server_id, Some("chained".to_string()));
    assert_eq!(builder.state_stores.len(), 1);
}

#[tokio::test]
async fn test_builder_default_id_when_none_set() {
    let core = DrasiLibBuilder::new().build().await.unwrap();
    assert_eq!(core.settings().id, "drasi-lib");
}
