// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(test)]

use std::sync::Arc;

use drasi_core::{
    evaluation::{
        functions::{aggregation::ValueAccumulator, FunctionRegistry},
        EvaluationError,
    },
    graph::{QueryExecution, QueryExecutionError, StateStore},
    interface::{IndexError, ResultKey, ResultOwner},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::QueryBuilder,
};
use drasi_lib::graph::*;
use drasi_query_cypher::CypherParser;
use serde_json::json;

const GRAPH: &str = "mutation-integrity";
const QUERY: &str = "00000000-0000-4000-8000-000000000001";
const TEXT: &str = "MATCH (n:Item) RETURN n.key AS key, n.value AS value";

fn provider(path: &std::path::Path) -> Arc<dyn StateStore> {
    Arc::new(drasi_state_store_rocksdb::testing::provider(path))
}

fn metadata(source: &str, id: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(source, id),
        labels: Arc::from([Arc::from("Item")]),
        effective_from: time,
    }
}

fn node(source: &str, id: &str, time: u64, value: i64) -> Element {
    Element::Node {
        metadata: metadata(source, id, time),
        properties: ElementPropertyMap::from(json!({"key":format!("{source}/{id}"),"value":value})),
    }
}

async fn core_query(provider: &Arc<dyn StateStore>) -> QueryExecution {
    let functions = Arc::new(FunctionRegistry::new());
    QueryExecution::try_build(
        QueryBuilder::new(TEXT, Arc::new(CypherParser::new(functions.clone())))
            .with_function_registry(functions),
        provider
            .create_indexes(GRAPH, &ComponentId::try_new(QUERY).unwrap())
            .await
            .unwrap(),
    )
    .await
    .unwrap()
}

async fn assert_element(query: &QueryExecution, value: Option<i64>, deleted_at: Option<u64>) {
    let reference = ElementReference::new("a", "one");
    let mut stored = None;
    let mut tombstone = None;
    query
        .resource_transaction(|| async {
            stored = query
                .resources()
                .indexes()
                .element_index
                .get_element(&reference)
                .await?;
            tombstone = query
                .resources()
                .indexes()
                .result_index
                .get(
                    &ResultKey::Element(reference.clone()),
                    &ResultOwner::ElementTombstone,
                )
                .await?;
            Ok(())
        })
        .await
        .unwrap();
    match (stored, value) {
        (Some(element), Some(value)) => {
            assert_eq!(element.get_property("value"), &(&json!(value)).into())
        }
        (None, None) => {}
        (stored, value) => panic!("unexpected element {stored:?}, expected {value:?}"),
    }
    match (tombstone, deleted_at) {
        (Some(ValueAccumulator::TimeMarker { timestamp }), Some(expected)) => {
            assert_eq!(timestamp, expected)
        }
        (None, None) => {}
        (stored, expected) => panic!("unexpected tombstone {stored:?}, expected {expected:?}"),
    }
}

#[tokio::test]
async fn deletion_and_recreation_frontiers_share_the_real_index_transaction() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    {
        let query = core_query(&provider).await;
        query
            .process_source_change(SourceChange::Insert {
                element: node("a", "one", 10, 1),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![SourceChange::Delete {
                    metadata: metadata("a", "one", 30),
                }],
                Some(&transaction),
                |_| async { Err(IndexError::IoError) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            QueryExecutionError::Index(IndexError::IoError)
        ));
        query.shutdown().await.unwrap();
    }
    {
        let query = core_query(&provider).await;
        assert_element(&query, Some(1), None).await;
        query
            .process_source_change(SourceChange::Update {
                removed_properties: Default::default(),
                element: node("a", "one", 20, 2),
            })
            .await
            .unwrap();
        query
            .process_source_change(SourceChange::Delete {
                metadata: metadata("a", "one", 30),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![SourceChange::Insert {
                    element: node("a", "one", 40, 4),
                }],
                Some(&transaction),
                |_| async { Err(IndexError::IoError) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            QueryExecutionError::Index(IndexError::IoError)
        ));
        query.shutdown().await.unwrap();
    }
    let query = core_query(&provider).await;
    assert_element(&query, None, Some(30)).await;
    assert!(query
        .process_source_change(SourceChange::Insert {
            element: node("a", "one", 20, 2)
        })
        .await
        .unwrap()
        .is_empty());
    query
        .process_source_change(SourceChange::Insert {
            element: node("a", "one", 50, 5),
        })
        .await
        .unwrap();
    assert_element(&query, Some(5), None).await;
    query.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_delete_rolls_back_the_frontier_and_cross_kind_batch_rolls_back_every_change() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    {
        let query = core_query(&provider).await;
        query
            .process_source_change(SourceChange::Insert {
                element: node("a", "one", 10, 1),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let entered = tokio::sync::Notify::new();
        {
            let work = query.process_source_changes_with_result_hook(
                vec![SourceChange::Delete {
                    metadata: metadata("a", "one", 30),
                }],
                Some(&transaction),
                |_| async {
                    entered.notify_one();
                    std::future::pending::<std::result::Result<(), IndexError>>().await
                },
            );
            tokio::pin!(work);
            tokio::select! {
                result = &mut work => panic!("gated commit completed: {result:?}"),
                _ = entered.notified() => {}
            }
        }
        assert!(query.recovery_required());
        query.shutdown().await.unwrap();
    }
    {
        let query = core_query(&provider).await;
        assert_element(&query, Some(1), None).await;
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![
                    SourceChange::Update {
                        removed_properties: Default::default(),
                        element: node("a", "one", 20, 2),
                    },
                    SourceChange::Insert {
                        element: Element::Relation {
                            metadata: metadata("a", "one", 21),
                            in_node: ElementReference::new("a", "left"),
                            out_node: ElementReference::new("a", "right"),
                            properties: ElementPropertyMap::new(),
                        },
                    },
                ],
                Some(&transaction),
                |_| async { panic!("invalid batch must not reach the output hook") },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            QueryExecutionError::Evaluation(EvaluationError::ElementKindConflict { .. })
        ));
        query.shutdown().await.unwrap();
    }
    let query = core_query(&provider).await;
    assert_element(&query, Some(1), None).await;
    query
        .process_source_change(SourceChange::Update {
            removed_properties: Default::default(),
            element: node("a", "one", 15, 15),
        })
        .await
        .unwrap();
    assert_element(&query, Some(15), None).await;
    query.shutdown().await.unwrap();
}
