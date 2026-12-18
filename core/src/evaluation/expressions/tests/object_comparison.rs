// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::sync::Arc;

use crate::{
    evaluation::{
        context::QueryVariables, functions::FunctionRegistry, variable_value::VariableValue,
        ExpressionEvaluationContext, ExpressionEvaluator, InstantQueryClock,
    },
    in_memory_index::in_memory_result_index::InMemoryResultIndex,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
};
use serde_json::json;

async fn evaluate(text: &str, variables: &QueryVariables) -> VariableValue {
    let expression = drasi_query_cypher::parse_expression(text).expect("expression");
    let evaluator = ExpressionEvaluator::new(
        Arc::new(FunctionRegistry::new()),
        Arc::new(InMemoryResultIndex::new()),
    );
    let context =
        ExpressionEvaluationContext::new(variables, Arc::new(InstantQueryClock::new(0, 0)));
    evaluator
        .evaluate_expression(&context, &expression)
        .await
        .expect("evaluation")
}

#[tokio::test]
async fn object_equality_and_inequality_compare_all_keys_and_nested_values() {
    for (left, right, equal) in [
        (json!({}), json!({}), true),
        (json!({"a":1,"b":2}), json!({"b":2,"a":1}), true),
        (
            json!({"nested":{"items":[1,2,null]}}),
            json!({"nested":{"items":[1.0,2,null]}}),
            true,
        ),
        (json!({"a":1}), json!({"a":2}), false),
        (json!({"a":1}), json!({"a":1,"b":2}), false),
        (json!({"a":null}), json!({}), false),
        (json!({"revision":"1"}), json!({"revision":1}), false),
        (
            json!({"nested":{"items":[1,2]}}),
            json!({"nested":{"items":[2,1]}}),
            false,
        ),
    ] {
        let variables = QueryVariables::from([
            ("left".into(), VariableValue::from(left)),
            ("right".into(), VariableValue::from(right)),
        ]);
        assert_eq!(
            evaluate("left = right", &variables).await,
            VariableValue::Bool(equal)
        );
        assert_eq!(
            evaluate("left <> right", &variables).await,
            VariableValue::Bool(!equal)
        );
    }
}

fn node(id: &str, properties: serde_json::Value) -> VariableValue {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("test", id),
            labels: Arc::new([Arc::from("P")]),
            effective_from: 0,
        },
        properties: ElementPropertyMap::from(properties),
    }
    .to_expression_variable()
}

/// Two node or relation variables are equal when they are the same element,
/// whatever their properties.
#[tokio::test]
async fn element_equality_and_inequality_compare_element_identity() {
    let variables = QueryVariables::from([
        ("a".into(), node("p1", json!({"name": "x"}))),
        ("a2".into(), node("p1", json!({"name": "y"}))),
        ("b".into(), node("p2", json!({"name": "x"}))),
    ]);
    for (left, right, equal) in [("a", "a", true), ("a", "a2", true), ("a", "b", false)] {
        assert_eq!(
            evaluate(&format!("{left} = {right}"), &variables).await,
            VariableValue::Bool(equal),
            "{left} = {right}"
        );
        assert_eq!(
            evaluate(&format!("{left} <> {right}"), &variables).await,
            VariableValue::Bool(!equal),
            "{left} <> {right}"
        );
    }
}

#[tokio::test]
async fn list_comprehension_matches_equal_property_maps() {
    let assignment = json!({"gpu_id":"gpu-1","workload_revision":"1","memory_mib":4096});
    let variables = QueryVariables::from([
        (
            "p".into(),
            VariableValue::from(json!({"assignments":[assignment.clone()]})),
        ),
        (
            "w".into(),
            VariableValue::from(json!({"assignment":assignment.clone()})),
        ),
    ]);
    assert_eq!(
        evaluate("[d IN p.assignments WHERE d = w.assignment]", &variables).await,
        VariableValue::List(vec![VariableValue::from(assignment)]),
    );
}
