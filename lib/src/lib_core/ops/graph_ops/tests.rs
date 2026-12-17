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

use crate::test_fixtures::creation::BuilderFixtures;
use crate::ComponentRole;
use crate::{DrasiLib, Query};

// ========================================================================
// graph
// ========================================================================

#[tokio::test]
async fn get_graph_empty_has_instance_root() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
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
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn get_graph_with_components() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("graph-test")
        .with_graph_source("src1")
        .build_with_queries([Query::cypher(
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
// get_dependents
// ========================================================================

#[tokio::test]
async fn get_dependents_source_with_query() {
    let (builder, _source) = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("dep-test")
        .with_application_source("src1");
    let core = builder
        .build_with_queries([Query::cypher(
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

    let dependents = core
        .get_dependents_by_name(
            &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .await
        .unwrap();

    assert_eq!(dependents.len(), 1);
    assert_eq!(
        dependents[0].id,
        crate::graph::GraphEntityId::Component(
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
            )
            .unwrap()
            .id()
            .clone()
        )
    );
    assert_eq!(dependents[0].role, Some(ComponentRole::ContinuousModel));
    assert_eq!(
        dependents[0].kind.as_deref(),
        Some(crate::graph::TEST_QUERY_KIND)
    );
    assert!(dependents[0].metadata.contains_key("query"));
}

#[tokio::test]
async fn get_dependents_leaf_returns_empty() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("leaf-test")
        .with_graph_source("src1")
        .build_with_queries([Query::cypher(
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
    let dependents = core
        .get_dependents_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert!(dependents.is_empty());
}

// ========================================================================
// get_dependencies
// ========================================================================

#[tokio::test]
async fn get_dependencies_query_depends_on_source() {
    let (builder, _source) = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("deps-test")
        .with_application_source("src1");
    let core = builder
        .build_with_queries([Query::cypher(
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

    let deps = core
        .get_dependencies_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .unwrap();

    assert_eq!(deps.len(), 1);
    assert_eq!(
        deps[0].id,
        crate::graph::GraphEntityId::Component(
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name")
            )
            .unwrap()
            .id()
            .clone()
        )
    );
    assert_eq!(deps[0].role, Some(ComponentRole::Source));
}

#[tokio::test]
async fn get_dependencies_source_has_none() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("no-deps-test")
        .with_graph_source("src1")
        .build()
        .await
        .unwrap();

    let deps = core
        .get_dependencies_by_name(
            &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert!(deps.is_empty());
}

// ========================================================================
// can_remove_component
// ========================================================================

#[tokio::test]
async fn can_remove_component_safe() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("remove-safe")
        .with_graph_source("src1")
        .build_with_queries([Query::cypher(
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
        .can_remove_component_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        )
        .await
        .is_ok());
}

#[tokio::test]
async fn can_remove_component_unsafe_has_dependents() {
    let (builder, _source) = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("remove-unsafe")
        .with_application_source("src1");
    let core = builder
        .build_with_queries([Query::cypher(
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

    let source_id = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .unwrap()
        .id()
        .to_string();
    let query_id = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .unwrap()
        .id()
        .to_string();

    // src1 has q1 depending on it — cannot remove
    let result = core
        .can_remove_component_by_name(
            &drasi_core_types::ComponentName::try_new("src1").expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());

    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains(&source_id),
        "Error should mention the component ID"
    );
    assert!(
        err_msg.contains(&query_id),
        "Error should mention the dependent ID"
    );
}

#[tokio::test]
async fn can_remove_component_refuses_an_unknown_uuid_as_the_removal_does() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("remove-unknown")
        .build()
        .await
        .unwrap();
    let unknown = drasi_core_types::ComponentId::generate();

    let checked = core
        .can_remove_component_by_id(&unknown)
        .await
        .expect_err("no component has this UUID");
    assert!(
        matches!(
            checked.classification(),
            crate::DrasiError::ComponentNotFound { .. }
        ),
        "{checked:?}"
    );
    let removed = core
        .remove_source_by_id(&unknown)
        .await
        .expect_err("no source has this UUID");
    assert!(
        matches!(
            removed.classification(),
            crate::DrasiError::ComponentNotFound { .. }
        ),
        "{removed:?}"
    );
    core.shutdown().await.unwrap();
}
