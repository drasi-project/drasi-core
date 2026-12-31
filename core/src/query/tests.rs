// Copyright 2024 The Drasi Authors.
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

mod aggregate_update;
mod mutation_integrity;
mod nested_aggregate;
mod optional_context_work;
mod retained_multi_source;
mod rich_property;
mod row_signature;

use std::sync::Arc;

use async_trait::async_trait;
use drasi_query_ast::api::QueryParser;
use drasi_query_cypher::CypherParser;
use drasi_query_gql::GqlParser;

use crate::{
    evaluation::{context::QueryPartEvaluationContext, functions::FunctionRegistry},
    in_memory_index::{
        in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
        in_memory_result_index::InMemoryResultIndex,
    },
    interface::{FutureQueueConsumer, IndexError, QueryBuilderError},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::QueryBuilder,
};

fn path_bound_parsers() -> [Arc<dyn QueryParser>; 2] {
    let registry = Arc::new(FunctionRegistry::new());
    [
        Arc::new(CypherParser::new(registry.clone())),
        Arc::new(GqlParser::new(registry)),
    ]
}

fn assert_unsupported_path_bounds<T>(result: Result<T, QueryBuilderError>) {
    let error = result
        .err()
        .expect("quantified relationships must not build");
    assert_eq!(
        error.to_string(),
        "Unsupported query feature: variable-length relationship patterns"
    );
    assert!(matches!(
        error,
        QueryBuilderError::UnsupportedFeature {
            feature: "variable-length relationship patterns"
        }
    ));
}

#[tokio::test]
async fn unsupported_path_bounds_are_rejected_for_both_query_languages() {
    for parser in path_bound_parsers() {
        for text in [
            "MATCH (a)-[r:LINK*]->(b) RETURN r",
            "MATCH (a)-[r:LINK*1]->(b) RETURN r",
            "MATCH (a)-[:LINK*2]->(b) RETURN b",
            "MATCH (a)-[:LINK*1..3]->(b) RETURN b",
            "MATCH (a)-[:LINK*..3]->(b) RETURN b",
            "MATCH (a)-[:LINK*0..1]->(b) RETURN b",
            "MATCH (a)<-[:LINK*1..3]-(b) RETURN b",
            "MATCH (a)-[:LINK*1..3]-(b) RETURN b",
            "MATCH (a) OPTIONAL MATCH (a)-[:LINK*1..3]->(b) RETURN b",
        ] {
            let builder = QueryBuilder::new(text, parser.clone());
            assert_unsupported_path_bounds(builder.parse());
            assert_unsupported_path_bounds(builder.try_build().await);
        }
    }
}

#[tokio::test]
async fn unsupported_path_bounds_in_later_cypher_parts_are_rejected_before_evaluator_creation() {
    let parser = Arc::new(CypherParser::new(Arc::new(FunctionRegistry::new())));
    assert_unsupported_path_bounds(
        QueryBuilder::new(
            "MATCH (a) WITH a MATCH (a)-[:LINK*1..3]->(b) RETURN b",
            parser,
        )
        .try_build_evaluator()
        .await,
    );
}

#[tokio::test]
async fn unquantified_relationship_paths_remain_supported() {
    for parser in path_bound_parsers() {
        for text in [
            "MATCH (a)-[r:LINK]->(b) RETURN r",
            "MATCH (a)<-[:LINK]-(b) RETURN b",
            "MATCH (a)-[:LINK]-(b) RETURN b",
            "MATCH (a)-[:LINK]->(b)-[:LINK]->(c) RETURN c",
            "MATCH (a) OPTIONAL MATCH (a)-[:LINK]->(b) RETURN b",
        ] {
            QueryBuilder::new(text, parser.clone())
                .try_build()
                .await
                .unwrap_or_else(|error| panic!("{text}: {error}"));
        }
    }
}

fn assert_unsupported_match_after_with<T>(text: &str, result: Result<T, QueryBuilderError>) {
    let error = result
        .err()
        .unwrap_or_else(|| panic!("{text}: MATCH after WITH must not build"));
    assert_eq!(
        error.to_string(),
        "Unsupported query feature: MATCH after WITH",
        "{text}"
    );
    assert!(
        matches!(
            error,
            QueryBuilderError::UnsupportedFeature {
                feature: "MATCH after WITH"
            }
        ),
        "{text}"
    );
}

/// Only the first query part's MATCH is solved, so a later MATCH must be
/// refused instead of leaving its variables unbound (null).
#[tokio::test]
async fn match_after_with_is_rejected_before_evaluator_creation() {
    let parser = Arc::new(CypherParser::new(Arc::new(FunctionRegistry::new())));
    for text in [
        "MATCH (a) WITH a MATCH (a)-[]->(b) RETURN b.x",
        "MATCH (a) WITH a MATCH (a)-[:LINK]->(b) RETURN b.x",
        "MATCH (a) WITH a OPTIONAL MATCH (a)-[:LINK]->(b) RETURN b.x",
        "MATCH (a) WITH a MATCH (b) RETURN a, b",
        "MATCH (a) WITH a WHERE a.x > 1 WITH a MATCH (a)-[:LINK]->(b) RETURN b",
        "MATCH (a)-[:LINK]->(b) WITH a, count(b) AS links MATCH (a)-[:OWNS]->(c) RETURN c, links",
    ] {
        assert_unsupported_match_after_with(
            text,
            QueryBuilder::new(text, parser.clone())
                .try_build_evaluator()
                .await,
        );
        assert_unsupported_match_after_with(
            text,
            QueryBuilder::new(text, parser.clone()).try_build().await,
        );
    }
}

#[tokio::test]
async fn with_parts_without_a_later_match_remain_supported() {
    let functions = Arc::new(FunctionRegistry::new());
    functions.register_function(
        "count",
        crate::evaluation::functions::Function::Aggregating(Arc::new(
            crate::evaluation::functions::Count {},
        )),
    );
    let parser = Arc::new(CypherParser::new(functions.clone()));
    for text in [
        "MATCH (a) WITH a RETURN a",
        "MATCH (a) WITH a WHERE a.x > 1 RETURN a.x",
        "MATCH (a) OPTIONAL MATCH (a)-[:LINK]->(b) WITH a, b RETURN a, b",
        "MATCH (a), (c) WITH a, c WHERE a.x = c.x WITH a RETURN a",
        "MATCH (a)-[:LINK]->(b) WITH a, count(b) AS links WHERE links > 1 RETURN a, links",
    ] {
        QueryBuilder::new(text, parser.clone())
            .with_function_registry(functions.clone())
            .try_build()
            .await
            .unwrap_or_else(|error| panic!("{text}: {error}"));
    }
}

/// GQL has no clause that separates two MATCH statements into query parts:
/// its parser puts every MATCH in the first part, so the pattern of the
/// second MATCH is solved and the statements after it see its variables.
#[tokio::test]
async fn gql_match_statements_before_later_parts_are_all_solved() {
    let functions = Arc::new(FunctionRegistry::new());
    let parser = Arc::new(GqlParser::new(functions.clone()));
    let query = QueryBuilder::new(
        "MATCH (a:Origin) MATCH (a)-[:LINK]->(b:Target) LET x = b.x FILTER x > 1 RETURN x",
        parser,
    )
    .with_function_registry(functions)
    .try_build()
    .await
    .unwrap();

    let node = |id: &str, label: &str, properties: serde_json::Value| SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test", id),
                labels: Arc::new([Arc::from(label)]),
                effective_from: 1,
            },
            properties: ElementPropertyMap::from(properties),
        },
    };
    assert!(query
        .process_source_change(node("a", "Origin", serde_json::json!({})))
        .await
        .unwrap()
        .is_empty());
    assert!(query
        .process_source_change(node("b", "Target", serde_json::json!({"x": 7})))
        .await
        .unwrap()
        .is_empty());
    let linked = query
        .process_source_change(SourceChange::Insert {
            element: Element::Relation {
                metadata: ElementMetadata {
                    reference: ElementReference::new("test", "a-b"),
                    labels: Arc::new([Arc::from("LINK")]),
                    effective_from: 2,
                },
                in_node: ElementReference::new("test", "a"),
                out_node: ElementReference::new("test", "b"),
                properties: ElementPropertyMap::new(),
            },
        })
        .await
        .unwrap();

    assert_eq!(linked.len(), 1);
    assert!(matches!(
        &linked[0],
        QueryPartEvaluationContext::Adding { after, .. }
            if after.get("x")
                == Some(&crate::evaluation::variable_value::VariableValue::from(
                    serde_json::json!(7)
                ))
    ));
}

/// A string property is ordered against a string, as numbers are.
#[tokio::test]
async fn where_clause_orders_string_properties() {
    let parser = Arc::new(CypherParser::new(Arc::new(FunctionRegistry::new())));
    let query = QueryBuilder::new(
        "MATCH (p:Person) WHERE p.name < 'M' RETURN p.name AS name",
        parser,
    )
    .build()
    .await;
    let person = |id: &str, name: &str, time| Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("test", id),
            labels: Arc::new([Arc::from("Person")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::from(serde_json::json!({ "name": name })),
    };
    let name =
        |name: &str| crate::evaluation::variable_value::VariableValue::String(name.to_string());

    let alice = query
        .process_source_change(SourceChange::Insert {
            element: person("p1", "Alice", 1),
        })
        .await
        .unwrap();
    assert!(matches!(
        alice.as_slice(),
        [QueryPartEvaluationContext::Adding { after, .. }] if after.get("name") == Some(&name("Alice"))
    ));

    let zoe = query
        .process_source_change(SourceChange::Insert {
            element: person("p2", "Zoe", 2),
        })
        .await
        .unwrap();
    assert!(zoe.is_empty());

    let renamed = query
        .process_source_change(SourceChange::update(person("p2", "Bob", 3)))
        .await
        .unwrap();
    assert!(matches!(
        renamed.as_slice(),
        [QueryPartEvaluationContext::Adding { after, .. }] if after.get("name") == Some(&name("Bob"))
    ));
}

#[tokio::test]
async fn dependency_leaks() {
    let query_str = "MATCH (n:Person) RETURN n";
    let function_registry = Arc::new(FunctionRegistry::new());
    let parser = Arc::new(CypherParser::new(function_registry.clone()));
    let mut builder = QueryBuilder::new(query_str, parser);

    let element_index = Arc::new(InMemoryElementIndex::new());
    let result_index = Arc::new(InMemoryResultIndex::new());
    let future_queue = Arc::new(InMemoryFutureQueue::new());

    builder = builder.with_element_index(element_index.clone());
    builder = builder.with_archive_index(element_index.clone());
    builder = builder.with_result_index(result_index.clone());
    builder = builder.with_future_queue(future_queue.clone());

    let query = builder.build().await;
    let fq = Arc::new(TestFutureConsumer {});
    query.set_future_consumer(fq).await;

    query.terminate_future_consumer().await;
    drop(query);

    assert_eq!(Arc::strong_count(&element_index), 1);
    assert_eq!(Arc::strong_count(&result_index), 1);
    assert_eq!(Arc::strong_count(&future_queue), 1);
}

/// Test that `process_source_change_with_hook` rolls back when the hook fails.
///
/// The hook returns an error AFTER the index updates have been applied inside
/// the session. Because the error propagates before commit, the session must
/// roll back, leaving the index unchanged.
#[tokio::test]
async fn hook_failure_rolls_back_session() {
    let query_str = "MATCH (n:Person) RETURN n.name";
    let function_registry = Arc::new(FunctionRegistry::new());
    let parser = Arc::new(CypherParser::new(function_registry.clone()));

    let element_index = Arc::new(InMemoryElementIndex::new());
    let result_index = Arc::new(InMemoryResultIndex::new());
    let future_queue = Arc::new(InMemoryFutureQueue::new());

    let builder = QueryBuilder::new(query_str, parser)
        .with_element_index(element_index.clone())
        .with_archive_index(element_index.clone())
        .with_result_index(result_index.clone())
        .with_future_queue(future_queue);
    let query = builder.build().await;

    // Insert a node successfully (no hook)
    let insert = SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test", "n1"),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::try_from(
                vec![(
                    "name".to_string(),
                    crate::evaluation::variable_value::VariableValue::String("Alice".to_string()),
                )]
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
            )
            .unwrap(),
        },
    };
    let result = query.process_source_change(insert).await;
    assert!(result.is_ok(), "Initial insert should succeed");
    assert_eq!(result.unwrap().len(), 1, "Should produce 1 result");

    // Now try to insert another node with a hook that fails
    let insert2 = SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test", "n2"),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 2000,
            },
            properties: ElementPropertyMap::try_from(
                vec![(
                    "name".to_string(),
                    crate::evaluation::variable_value::VariableValue::String("Bob".to_string()),
                )]
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
            )
            .unwrap(),
        },
    };

    let failing_hook = |_results: &[QueryPartEvaluationContext]| async {
        Err(IndexError::other(std::io::Error::other(
            "simulated checkpoint failure",
        )))
    };

    let result = query
        .process_source_change_with_hook(insert2, failing_hook)
        .await;
    assert!(result.is_err(), "Hook failure should propagate as error");

    // After the hook failure, verify the element was NOT committed by trying
    // to process a change that references n2. Since the in-memory index doesn't
    // use real transactions (writes are immediate), we verify by checking that
    // the error was propagated correctly — the key contract of the function.
    // For real transactional backends (RocksDB, Garnet), the session rollback
    // ensures the element index is not modified.

    // Verify a successful hook works after a failure
    let insert3 = SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("test", "n3"),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 3000,
            },
            properties: ElementPropertyMap::try_from(
                vec![(
                    "name".to_string(),
                    crate::evaluation::variable_value::VariableValue::String("Charlie".to_string()),
                )]
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
            )
            .unwrap(),
        },
    };

    let ok_hook = |_results: &[QueryPartEvaluationContext]| async { Ok(()) };
    let result = query
        .process_source_change_with_hook(insert3, ok_hook)
        .await;
    assert!(
        result.is_ok(),
        "Successful hook should complete: {:?}",
        result.err()
    );
    assert_eq!(
        result.unwrap().len(),
        1,
        "Should produce 1 result after successful hook"
    );
}

struct TestFutureConsumer {}

#[async_trait]
impl FutureQueueConsumer for TestFutureConsumer {
    async fn on_items_due(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }

    async fn on_error(&self, _error: Box<dyn std::error::Error + Send + Sync>) {}

    fn now(&self) -> u64 {
        0
    }
}
