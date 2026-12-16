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

use serde_json::json;

use crate::{
    evaluation::{context::QueryVariables, variable_value::VariableValue, InstantQueryClock},
    in_memory_index::in_memory_result_index::InMemoryResultIndex,
};

use super::*;
use crate::evaluation::variable_value::integer::Integer;

mod arithmetic;
mod comparison;
mod cypher_scalar;
mod date;
mod datetime;
mod duration;
mod list_construction;
mod list_functions;
mod list_indexing;
mod list_reduce;
mod logical;
mod mixed_numeric_equality;
mod nullable_lists;
mod numeric;
mod object_comparison;
mod ordering;
mod string;
mod time;
mod trigonometric;

#[tokio::test]
async fn evaluate_property_access() {
    let expr = "o.Name";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());

    let mut variables = QueryVariables::new();

    variables.insert("o".into(), VariableValue::from(json!({"Name" : "foo"})));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::String(String::from("foo"))
        );
    }
}

/// An unknown component of a temporal value is an `UnknownProperty` error in
/// both property forms: `name.key` on a variable, which only directly built
/// AST has, and `expression.key`, which the parsers build.
#[tokio::test]
async fn unknown_temporal_property_is_an_unknown_property_error() {
    let evaluator = ExpressionEvaluator::new(
        Arc::new(FunctionRegistry::new()),
        Arc::new(InMemoryResultIndex::new()),
    );
    let date = chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap();
    let variables = QueryVariables::from([("d".into(), VariableValue::Date(date))]);
    let context =
        ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
    for expression in [
        ast::UnaryExpression::property("d".into(), "foo".into()),
        drasi_query_cypher::parse_expression("d.foo").unwrap(),
    ] {
        assert_eq!(
            evaluator.evaluate_expression(&context, &expression).await,
            Err(EvaluationError::UnknownProperty {
                property_name: "foo".to_string()
            })
        );
    }
    for (text, want) in [("d.year", 2020), ("d.month", 1)] {
        let expression = drasi_query_cypher::parse_expression(text).unwrap();
        assert_eq!(
            evaluator.evaluate_expression(&context, &expression).await,
            Ok(VariableValue::Integer(Integer::from(want))),
            "{text}"
        );
    }
}

#[tokio::test]
async fn evaluate_case() {
    let expr = "CASE
    WHEN $param1 = 'a' THEN 1
    WHEN $param1 = 'b' THEN 2
    ELSE 3
  END";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::String(String::from("a")));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(1))
        );
    }

    variables.insert("param1".into(), VariableValue::String(String::from("b")));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(2))
        );
    }

    variables.insert("param1".into(), VariableValue::String(String::from("z")));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(3))
        );
    }
}

#[tokio::test]
async fn evaluate_case_match() {
    let expr = "CASE $param1
    WHEN 'a' THEN 1
    WHEN 'b' THEN 2
    ELSE 3
  END";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::String(String::from("a")));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(1))
        );
    }

    variables.insert("param1".into(), VariableValue::String(String::from("b")));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(2))
        );
    }

    variables.insert("param1".into(), VariableValue::String(String::from("z")));
    {
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(3))
        );
    }
}

/// Neither parser builds `EXISTS`; directly built AST fails with a typed
/// error instead of panicking.
#[tokio::test]
async fn unary_exists_is_an_unsupported_expression_error() {
    let expr = ast::Expression::UnaryExpression(ast::UnaryExpression::Exists(Box::new(
        drasi_query_cypher::parse_expression("o.Name").unwrap(),
    )));
    let evaluator = ExpressionEvaluator::new(
        Arc::new(FunctionRegistry::new()),
        Arc::new(InMemoryResultIndex::new()),
    );
    let variables = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
    assert!(matches!(
        evaluator.evaluate_expression(&context, &expr).await,
        Err(EvaluationError::UnsupportedExpression("EXISTS"))
    ));
    assert!(
        drasi_query_cypher::parse_expression("exists(o.Name)").map_or(true, |parsed| !matches!(
            parsed,
            ast::Expression::UnaryExpression(ast::UnaryExpression::Exists(_))
        ))
    );
}
