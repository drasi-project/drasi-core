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

use crate::evaluation::context::QueryVariables;
use crate::evaluation::functions::text;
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

/// As in openCypher, a start past the end gives the empty string and a length
/// past the end takes the rest of the string.
#[tokio::test]
async fn test_substring_past_the_end() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

    for (args, want) in [
        (
            vec![
                VariableValue::String("drasi".to_string()),
                VariableValue::Integer(10.into()),
            ],
            "",
        ),
        (
            vec![
                VariableValue::String("drasi".to_string()),
                VariableValue::Integer(5.into()),
            ],
            "",
        ),
        (
            vec![
                VariableValue::String("drasiReactivegraph".to_string()),
                VariableValue::Integer(4.into()),
                VariableValue::Integer(19.into()),
            ],
            "iReactivegraph",
        ),
        (
            vec![
                VariableValue::String("drasi".to_string()),
                VariableValue::Integer(10.into()),
                VariableValue::Integer(2.into()),
            ],
            "",
        ),
    ] {
        let result = substring
            .call(&context, &get_func_expr(), args.clone())
            .await;
        assert_eq!(
            result.unwrap(),
            VariableValue::String(want.to_string()),
            "{args:?}"
        );
    }
}

#[tokio::test]
async fn test_substring_invalid_input_values() {
    let substring = text::Substring {};
    let binding = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&binding, Arc::new(InstantQueryClock::new(0, 0)));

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
