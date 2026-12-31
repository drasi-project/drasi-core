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

use crate::test_fixtures::scripted;
use crate::{Bootstrap, ComponentRole, DrasiLib, Query};
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_scripted_components::Scripts;

/// The kind of a Continuous Query.
const QUERY: &str = "drasi.continuous-model/query";

/// The instance `id` with the source `src1` and the query `q1` that reads it.
async fn core_with_query(id: &str) -> DrasiLib {
    let query = Query::cypher("MATCH (n:Test) RETURN n")
        .input("src1")
        .bootstrap(Bootstrap::None)
        .auto_start(false);
    scripted::builder(&Scripts::of(id))
        .with_component::<ContinuousQuery>()
        .with_source("src1", scripted::source(true))
        .with_continuous_model("q1", query)
        .build()
        .await
        .unwrap()
}

// ========================================================================
// graph
// ========================================================================

#[tokio::test]
async fn get_graph_empty_has_no_part() {
    let core = DrasiLib::builder()
        .with_id("empty-graph")
        .build()
        .await
        .unwrap();

    core.start().await.unwrap();
    let graph = core.graph().await.expect("the graph");
    // The instance is not a part of its graph.
    assert_eq!(graph.components, []);
    assert_eq!(graph.connections, []);
    assert_eq!(graph.resources, []);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn get_graph_with_components() {
    let core = core_with_query("graph-test").await;

    let graph = core.graph().await.expect("the graph");
    let components: Vec<_> = graph
        .components
        .iter()
        .map(|it| (it.name.as_str(), it.role, it.kind.as_deref()))
        .collect();
    // The Continuous Query is a continuous model of the query plugin's kind.
    let expected = [
        ("q1", ComponentRole::ContinuousModel, Some(QUERY)),
        ("src1", ComponentRole::Source, Some(scripted::SOURCE)),
    ];
    assert_eq!(components, expected);
    let connections = graph.connections.iter();
    let connections: Vec<_> = connections.map(ToString::to_string).collect();
    assert_eq!(connections, ["src1.out -> q1.src1: connected"]);
}

// ========================================================================
// dependents
// ========================================================================

#[tokio::test]
async fn get_dependents_source_with_query() {
    let core = core_with_query("dep-test").await;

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
    let dependent = core.component("q1").await.unwrap();
    assert_eq!(dependent.role, ComponentRole::ContinuousModel);
    assert_eq!(dependent.kind.as_deref(), Some(QUERY));
}

#[tokio::test]
async fn get_dependents_leaf_returns_empty() {
    let core = core_with_query("leaf-test").await;

    // q1 is a leaf — nothing depends on it
    let dependents = core.component("q1").await.unwrap().dependents;
    assert!(dependents.is_empty());
}

// ========================================================================
// dependencies
// ========================================================================

#[tokio::test]
async fn get_dependencies_query_depends_on_source() {
    let core = core_with_query("deps-test").await;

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
    let core = scripted::builder(&Scripts::of("no-deps-test"))
        .with_source("src1", scripted::source(true))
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
    let core = core_with_query("remove-safe").await;

    // q1 is a leaf — safe to remove
    assert!(core
        .preview(crate::management::Request::removal("q1"))
        .await
        .is_ok());
}
