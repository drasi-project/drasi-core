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
use crate::test_fixtures::creation::BuilderFixtures;
use crate::ComponentRole;
use crate::DrasiLib;

// ========================================================================
// graph
// ========================================================================

#[tokio::test]
async fn get_graph_empty_has_instance_root() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("empty-graph")
        .build()
        .await
        .unwrap();

    core.start().await.unwrap();
    let snapshot = core.graph().await.expect("graph snapshot");

    assert_eq!(snapshot.instance_id, "empty-graph");
    // Instance root must be present
    assert!(snapshot.nodes.iter().any(|n| n.id
        == crate::graph::GraphEntityId::Instance("empty-graph".into())
        && n.role.is_none()
        && n.kind.is_none()));
    // No user-added sources, queries, or reactions
    assert!(!snapshot
        .nodes
        .iter()
        .any(|n| n.role == Some(ComponentRole::Source)));
    assert!(!snapshot
        .nodes
        .iter()
        .any(|n| n.role == Some(ComponentRole::ContinuousModel)));
    assert!(!snapshot
        .nodes
        .iter()
        .any(|n| n.role == Some(ComponentRole::Reaction)));
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn get_graph_with_components() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("graph-test")
        .with_graph_source("src1")
        .build_with_queries([QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();

    let snapshot = core.graph().await.expect("graph snapshot");

    assert_eq!(snapshot.instance_id, "graph-test");
    // instance + source + query
    assert!(snapshot.nodes.len() >= 3);

    let roles: Vec<_> = snapshot.nodes.iter().map(|n| n.role).collect();
    assert!(roles.contains(&None));
    assert!(roles.contains(&Some(ComponentRole::Source)));
    // The Continuous Query is a continuous model of the query factory's kind
    // whose node carries its query text.
    assert!(snapshot.nodes.iter().any(|n| {
        n.role == Some(ComponentRole::ContinuousModel)
            && n.kind.as_deref() == Some(crate::graph::TEST_QUERY_KIND)
            && n.metadata.contains_key("query")
    }));

    // There should be edges connecting the components
    assert!(!snapshot.edges.is_empty());
}

// ========================================================================
// dependents
// ========================================================================

#[tokio::test]
async fn get_dependents_source_with_query() {
    let (builder, _source) = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("dep-test")
        .with_application_source("src1");
    let core = builder
        .build_with_queries([QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();

    let dependents = core.component("src1").await.unwrap().dependents;

    assert_eq!(dependents.len(), 1);
    assert_eq!(
        dependents[0],
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
            )
            .unwrap()
            .id()
            .clone()
    );
    let graph = core.graph().await.unwrap();
    let dependent = graph
        .get_component_by_id(&dependents[0])
        .expect("the dependent's node");
    assert_eq!(dependent.role, Some(ComponentRole::ContinuousModel));
    assert_eq!(
        dependent.kind.as_deref(),
        Some(crate::graph::TEST_QUERY_KIND)
    );
    assert!(dependent.metadata.contains_key("query"));
}

#[tokio::test]
async fn get_dependents_leaf_returns_empty() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("leaf-test")
        .with_graph_source("src1")
        .build_with_queries([QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();

    // q1 is a leaf — nothing depends on it
    let dependents = core.component("q1").await.unwrap().dependents;
    assert!(dependents.is_empty());
}

// ========================================================================
// dependencies
// ========================================================================

#[tokio::test]
async fn get_dependencies_query_depends_on_source() {
    let (builder, _source) = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("deps-test")
        .with_application_source("src1");
    let core = builder
        .build_with_queries([QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();

    let deps = core.component("q1").await.unwrap().dependencies;

    assert_eq!(deps.len(), 1);
    assert_eq!(
        deps[0],
        core.graph_control()
            .unwrap()
            .component_handle_by_name(
                &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name")
            )
            .unwrap()
            .id()
            .clone()
    );
    assert_eq!(
        core.component("src1").await.unwrap().role,
        ComponentRole::Source
    );
}

#[tokio::test]
async fn get_dependencies_source_has_none() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("no-deps-test")
        .with_graph_source("src1")
        .build()
        .await
        .unwrap();

    let deps = core.component("src1").await.unwrap().dependencies;
    assert!(deps.is_empty());
}

// ========================================================================
// removal preview
// ========================================================================

#[tokio::test]
async fn can_remove_component_safe() {
    let core = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("remove-safe")
        .with_graph_source("src1")
        .build_with_queries([QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();

    // q1 is a leaf — safe to remove
    assert!(core
        .preview(crate::management::Request::removal("q1"))
        .await
        .is_ok());
}

#[tokio::test]
async fn can_remove_component_unsafe_has_dependents() {
    let (builder, _source) = DrasiLib::builder()
        .with_test_query_factory()
        .with_id("remove-unsafe")
        .with_application_source("src1");
    let core = builder
        .build_with_queries([QueryConfigBuilder::cypher(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .query("MATCH (n:Test) RETURN n")
        .with_input_by_name(
            drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .auto_start(false)
        .build()])
        .await
        .unwrap();

    // src1 has q1 depending on it — cannot remove
    let result = core
        .preview(crate::management::Request::removal("src1"))
        .await;
    assert!(result.is_err());

    let err_msg = format!("{:#}", result.unwrap_err());
    assert!(
        err_msg.contains("q1"),
        "Error should mention the dependent: {err_msg}"
    );
}
