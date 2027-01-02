// Copyright 2026 The Drasi Authors.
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

//! A query over the store of a graph: its indexes commit together or go back together.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use drasi_core::{
    evaluation::{
        context::QueryPartEvaluationContext,
        functions::{aggregation::RegisterAggregationFunctions, FunctionRegistry},
        variable_value::VariableValue,
    },
    graph::{IndexBundle, QueryExecution, QueryExecutionError, StateStore},
    interface::{IndexBackendPlugin, IndexError, IndexSet, SessionControl, SessionGuard},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::QueryBuilder,
};
use drasi_core_types::{ComponentId, StorageScope};
use drasi_query_cypher::CypherParser;
use drasi_state_store_rocksdb::RocksDbStateStore;
use serde_json::json;

const NAMES: &str = "MATCH (n:Person) RETURN n.name AS name";

fn query_id() -> ComponentId {
    ComponentId::try_new("00000000-0000-0000-0000-000000000336").expect("fixture UUID")
}

async fn resources(path: &Path, graph: &str) -> IndexBundle {
    drasi_state_store_rocksdb::testing::provider(path)
        .create_indexes(graph, &query_id())
        .await
        .expect("graph-owned indexes")
}

async fn execution(resources: IndexBundle, query: &str) -> QueryExecution {
    let functions = Arc::new(FunctionRegistry::new());
    functions.register_aggregation_functions();
    QueryExecution::try_build(
        QueryBuilder::new(query, Arc::new(CypherParser::new(functions.clone())))
            .with_function_registry(functions),
        resources,
    )
    .await
    .expect("computation query")
}

fn person(id: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", id),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::from(json!({ "name": id })),
        },
    }
}

/// Whether the indexes have the person, in a session of its own.
async fn has_person(indexes: &IndexSet, id: &str) -> bool {
    let _session = SessionGuard::begin(indexes.session_control.clone())
        .await
        .expect("begin");
    let person = ElementReference::new("source", id);
    let found = indexes.element_index.get_element(&person).await;
    found.expect("read the person").is_some()
}

struct FailingCommit(Arc<dyn SessionControl>);

#[async_trait]
impl SessionControl for FailingCommit {
    async fn begin(&self) -> Result<(), IndexError> {
        self.0.begin().await
    }

    async fn commit(&self) -> Result<(), IndexError> {
        Err(IndexError::CorruptedData)
    }

    fn rollback(&self) -> Result<(), IndexError> {
        self.0.rollback()
    }
}

#[tokio::test]
async fn failed_commit_rolls_back_the_elements_and_requires_recovery() {
    let temp = tempfile::tempdir().expect("temp dir");
    let original = resources(temp.path(), "failed-commit").await;
    let set = original.indexes();
    let failing = IndexBundle::atomic(IndexSet {
        element_index: set.element_index.clone(),
        archive_index: set.archive_index.clone(),
        result_index: set.result_index.clone(),
        future_queue: set.future_queue.clone(),
        session_control: Arc::new(FailingCommit(set.session_control.clone())),
    })
    .with_cleanup(original.cleanup().expect("graph cleanup owner").clone());
    let query = execution(failing, NAMES).await;
    assert!(matches!(
        query.process_source_change(person("alice")).await,
        Err(QueryExecutionError::Index(IndexError::CorruptedData))
    ));
    assert!(
        query.recovery_required(),
        "a failed commit requires recovery rather than an assumed safe retry"
    );
    assert!(!has_person(original.indexes(), "alice").await);
}

#[tokio::test]
async fn relationship_query_executes_through_scoped_lazy_index_streams() {
    let temp = tempfile::tempdir().expect("temp dir");
    let query = execution(
        resources(temp.path(), "relationship").await,
        "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN 1 AS matched",
    )
    .await;
    query
        .process_source_change(person("alice"))
        .await
        .expect("alice");
    query
        .process_source_change(person("bob"))
        .await
        .expect("bob");
    let results = query
        .process_source_change(SourceChange::Insert {
            element: Element::Relation {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", "knows"),
                    labels: Arc::from([Arc::from("KNOWS")]),
                    effective_from: 2000,
                },
                in_node: ElementReference::new("source", "alice"),
                out_node: ElementReference::new("source", "bob"),
                properties: ElementPropertyMap::new(),
            },
        })
        .await
        .expect("relationship evaluation");
    let [QueryPartEvaluationContext::Adding { after, .. }] = results.as_slice() else {
        panic!("expected the relationship to match");
    };
    assert_eq!(after.get("matched"), Some(&VariableValue::from(1)));
    query.shutdown().await.expect("join query resources");
}

#[tokio::test]
async fn cancelled_hook_rolls_back_and_rejects_unsafe_same_instance_retry() {
    let temp = tempfile::tempdir().expect("temp dir");
    let query = execution(resources(temp.path(), "cancelled").await, NAMES).await;
    let entered = tokio::sync::Notify::new();
    let mut operation = Box::pin(query.process_source_changes_with_result_hook(
        vec![person("alice")],
        |_| {
            entered.notify_one();
            std::future::pending()
        },
    ));
    tokio::select! {
        result = &mut operation => panic!("hook must remain pending: {result:?}"),
        _ = entered.notified() => {}
    }
    drop(operation);
    assert!(query.recovery_required());
    assert!(matches!(
        query.process_source_change(person("alice")).await,
        Err(QueryExecutionError::RecoveryRequired)
    ));
    query
        .shutdown()
        .await
        .expect("await registered resource cleanup");
    drop(query);
    let reopened = resources(temp.path(), "cancelled").await;
    assert!(!has_person(reopened.indexes(), "alice").await);
}

#[tokio::test]
async fn graph_and_core_queries_with_same_id_use_separate_persistent_storage() {
    let temp = tempfile::tempdir().expect("temp dir");
    let of_no_graph = RocksDbStateStore::new(temp.path(), false, false)
        .create_indexes(&query_id())
        .await
        .expect("core provider");
    let query = execution(resources(temp.path(), "graph").await, NAMES).await;
    query
        .process_source_change(person("alice"))
        .await
        .expect("graph commit");
    assert!(has_person(query.resources().indexes(), "alice").await);
    assert!(!has_person(&of_no_graph.set, "alice").await);
    let default_scope = StorageScope::default();
    let graph_scope = StorageScope::new("computation").nested(&StorageScope::new("graph"));
    let default_path = temp.path().join(default_scope.component_key(&query_id()));
    let graph_path = temp.path().join(graph_scope.component_key(&query_id()));
    assert_ne!(default_path, graph_path);
    assert!(default_path.is_dir());
    assert!(graph_path.is_dir());
}
