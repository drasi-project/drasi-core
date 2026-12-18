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

use std::sync::Arc;

use crate::evaluation::context::QueryVariables;
use crate::evaluation::functions::FunctionRegistry;
use crate::evaluation::variable_value::float::Float;
use crate::evaluation::variable_value::integer::Integer;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{
    EvaluationError, ExpressionEvaluationContext, ExpressionEvaluator, InstantQueryClock,
};

use crate::in_memory_index::in_memory_result_index::InMemoryResultIndex;

#[tokio::test]
async fn evaluate_addition() {
    let expr = "$param1 + $param2 + 1";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());
    let clock = Arc::new(InstantQueryClock::new(0, 0));

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::Integer(Integer::from(3)));
    variables.insert("param2".into(), VariableValue::Integer(Integer::from(2)));
    {
        let context = ExpressionEvaluationContext::new(&variables, clock);
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(6))
        );
    }
}

#[tokio::test]
async fn evaluate_subtraction() {
    let expr = "$param1 - $param2";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());
    let clock = Arc::new(InstantQueryClock::new(0, 0));

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::Integer(Integer::from(3)));
    variables.insert("param2".into(), VariableValue::Integer(Integer::from(2)));
    {
        let context = ExpressionEvaluationContext::new(&variables, clock);
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(1))
        );
    }
}

#[tokio::test]
async fn evaluate_multiplication() {
    let expr = "$param1 * $param2";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());
    let clock = Arc::new(InstantQueryClock::new(0, 0));

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::Integer(Integer::from(3)));
    variables.insert("param2".into(), VariableValue::Integer(Integer::from(2)));
    {
        let context = ExpressionEvaluationContext::new(&variables, clock);
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(6))
        );
    }
}

#[tokio::test]
async fn evaluate_division() {
    let expr = "$param1 / $param2";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());
    let clock = Arc::new(InstantQueryClock::new(0, 0));

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::Integer(Integer::from(10)));
    variables.insert("param2".into(), VariableValue::Integer(Integer::from(2)));
    {
        let context = ExpressionEvaluationContext::new(&variables, clock);
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Float(Float::from(5))
        );
    }
}

#[tokio::test]
async fn evaluate_modulo() {
    let expr = "$param1 % $param2";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());
    let clock = Arc::new(InstantQueryClock::new(0, 0));

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::Integer(Integer::from(10)));
    variables.insert("param2".into(), VariableValue::Integer(Integer::from(3)));
    {
        let context = ExpressionEvaluationContext::new(&variables, clock);
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(1))
        );
    }
}

#[tokio::test]
async fn evaluate_exponent() {
    let expr = "$param1 ^ $param2";
    let expr = drasi_query_cypher::parse_expression(expr).unwrap();

    let function_registry = Arc::new(FunctionRegistry::new());
    let ari = Arc::new(InMemoryResultIndex::new());
    let evaluator = ExpressionEvaluator::new(function_registry.clone(), ari.clone());
    let clock = Arc::new(InstantQueryClock::new(0, 0));

    let mut variables = QueryVariables::new();

    variables.insert("param1".into(), VariableValue::Integer(Integer::from(2)));
    variables.insert("param2".into(), VariableValue::Integer(Integer::from(3)));
    {
        let context = ExpressionEvaluationContext::new(&variables, clock);
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expr)
                .await
                .unwrap(),
            VariableValue::Integer(Integer::from(8))
        );
    }
}

/// Integer `%` by zero gives the error `/` by zero gives, and an integer
/// result outside the `i64` range is an overflow error, not a panic or a
/// wrapped value.
#[tokio::test]
async fn integer_arithmetic_errors_instead_of_panicking() {
    let evaluator = ExpressionEvaluator::new(
        Arc::new(FunctionRegistry::new()),
        Arc::new(InMemoryResultIndex::new()),
    );
    let variables = QueryVariables::from([
        (
            "max".into(),
            VariableValue::Integer(Integer::from(i64::MAX)),
        ),
        (
            "min".into(),
            VariableValue::Integer(Integer::from(i64::MIN)),
        ),
    ]);
    let context =
        ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
    for (text, want) in [
        ("5 / 0", EvaluationError::DivideByZero),
        ("5 % 0", EvaluationError::DivideByZero),
        ("$max + 1", EvaluationError::OverflowError),
        ("$min - 1", EvaluationError::OverflowError),
        ("$max * 2", EvaluationError::OverflowError),
        ("2 ^ 64", EvaluationError::OverflowError),
    ] {
        let expression = drasi_query_cypher::parse_expression(text).unwrap();
        assert_eq!(
            evaluator.evaluate_expression(&context, &expression).await,
            Err(want),
            "{text}"
        );
    }
    let expression = drasi_query_cypher::parse_expression("$min % -1").unwrap();
    assert_eq!(
        evaluator.evaluate_expression(&context, &expression).await,
        Ok(VariableValue::Integer(Integer::from(0))),
        "the remainder of the smallest integer by -1 is 0"
    );
}
