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

use drasi_query_ast::ast;

use super::text;
use crate::evaluation::context::QueryVariables;
use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{
    ExpressionEvaluationContext, FunctionError, FunctionEvaluationError, InstantQueryClock,
};

fn get_func_expr() -> ast::FunctionExpression {
    ast::FunctionExpression {
        name: Arc::from("function"),
        args: vec![],
        position_in_query: 10,
    }
}

#[tokio::test]
async fn test_substring() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![
        VariableValue::String("drasi".to_string()),
        VariableValue::Integer(1.into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert_eq!(result.unwrap(), VariableValue::String("rasi".to_string()));

    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![
        VariableValue::String("drasiReactivegraph".to_string()),
        VariableValue::Integer(4.into()),
        VariableValue::Integer(9.into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert_eq!(
        result.unwrap(),
        VariableValue::String("iReactive".to_string())
    );
}

#[tokio::test]
async fn test_substring_character_boundaries() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    for (input, start, length, expected) in [
        ("héllo", 2, None, "llo"),
        ("héllo", 3, None, "lo"),
        ("héllo", 1, Some(2), "él"),
        ("a😀éz", 1, Some(2), "😀é"),
        ("héllo", 5, None, ""),
        ("héllo", 5, Some(0), ""),
        ("", 0, Some(0), ""),
    ] {
        let mut args = vec![
            VariableValue::String(input.to_string()),
            VariableValue::Integer(start.into()),
        ];
        if let Some(length) = length {
            args.push(VariableValue::Integer(length.into()));
        }
        let result = substring.call(&context, &get_func_expr(), args).await;
        assert_eq!(result.unwrap(), VariableValue::String(expected.to_string()));
    }
}

#[tokio::test]
async fn test_substring_character_bounds() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    for (input, start, length) in [
        ("abc", 1, 3),
        ("héllo", 4, 2),
        ("héllo", 6, 0),
        ("abc", 1, i64::MAX),
        ("abc", i64::MAX, i64::MAX),
    ] {
        let args = vec![
            VariableValue::String(input.to_string()),
            VariableValue::Integer(start.into()),
            VariableValue::Integer(length.into()),
        ];
        let result = substring.call(&context, &get_func_expr(), args).await;
        assert!(matches!(
            result.unwrap_err().error,
            FunctionEvaluationError::InvalidType { .. }
        ));
    }

    let args = vec![
        VariableValue::String("héllo".to_string()),
        VariableValue::Integer(6.into()),
    ];
    let result = substring.call(&context, &get_func_expr(), args).await;
    assert!(matches!(
        result.unwrap_err().error,
        FunctionEvaluationError::InvalidArgument(1)
    ));
}

#[tokio::test]
async fn test_substring_zero_length() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![
        VariableValue::String("drasi".to_string()),
        VariableValue::Integer(1.into()),
        VariableValue::Integer(0.into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert_eq!(result.unwrap(), VariableValue::String("".to_string()));
}

#[tokio::test]
async fn test_substring_too_many_args() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![
        VariableValue::String("drasi".to_string()),
        VariableValue::Integer(1.into()),
        VariableValue::Integer(2.into()),
        VariableValue::String("WORLD".to_string()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidArgumentCount
        }
    ));
}

#[tokio::test]
async fn test_substring_too_few_args() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidArgumentCount
        }
    ));
}

#[tokio::test]
async fn test_substring_invalid_input_values() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![
        VariableValue::String("drasi".to_string()),
        VariableValue::Integer(10.into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidArgument(1),
        }
    ));

    let args = vec![
        VariableValue::String("drasiReactivegraph".to_string()),
        VariableValue::Integer(4.into()),
        VariableValue::Integer(19.into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidType { expected: _ },
        }
    ));

    let args = vec![
        VariableValue::String("drasiReactivegraph".to_string()),
        VariableValue::Integer((-1).into()),
        VariableValue::Integer(4.into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    // Negative start index
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidType { expected: _ },
        }
    ));

    let args = vec![
        VariableValue::String("drasiReactivegraph".to_string()),
        VariableValue::Integer(4.into()),
        VariableValue::Integer((-1).into()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidType { expected: _ },
        }
    ));
}

#[tokio::test]
async fn test_substring_invalid_inputs() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![
        VariableValue::String("drasi".to_string()),
        VariableValue::String("reactive".to_string()),
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidArgument(1),
        }
    ));
}

#[tokio::test]
async fn test_substring_null() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    let args = vec![VariableValue::Null, VariableValue::Integer(1.into())];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert_eq!(result.unwrap(), VariableValue::Null);

    let args = vec![
        VariableValue::String("drasi".to_string()),
        VariableValue::Null,
    ];
    let result = substring
        .call(&context, &get_func_expr(), args.clone())
        .await;
    assert!(matches!(
        result.unwrap_err(),
        FunctionError {
            function_name: _,
            error: FunctionEvaluationError::InvalidArgument(1),
        }
    ));
}
