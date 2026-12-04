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

use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};
use async_trait::async_trait;
use drasi_query_ast::ast;

#[derive(Debug)]
pub struct Split {}

#[async_trait]
impl ScalarFunction for Split {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 2 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match (&args[0], &args[1]) {
            (VariableValue::Null, _) => Ok(VariableValue::Null),
            (_, VariableValue::Null) => Ok(VariableValue::Null),
            (VariableValue::String(original), VariableValue::String(separator)) => {
                if separator.is_empty() {
                    return Err(FunctionError::invalid_argument(&expression.name, 1));
                }
                let result = original
                    .split(separator)
                    .map(|s| VariableValue::String(s.to_string()))
                    .collect::<Vec<VariableValue>>();
                return Ok(VariableValue::List(result));
            }
            (VariableValue::String(original), VariableValue::List(delimiters)) => {
                // An array of delimiters
                let mut delimiters_vector = Vec::new();
                let mut result = Vec::new();
                let mut current_word = String::new();

                for delimiter in delimiters {
                    match delimiter {
                        VariableValue::String(s) => delimiters_vector.push(s),
                        _ => return Err(FunctionError::invalid_argument(&expression.name, 1)),
                    }
                }
                for c in original.chars() {
                    if delimiters_vector.iter().any(|d| d.contains(c)) {
                        if !current_word.is_empty() {
                            result.push(VariableValue::String(current_word.clone()));
                            current_word.clear();
                        }
                    } else {
                        current_word.push(c);
                    }
                }
                if !current_word.is_empty() {
                    result.push(VariableValue::String(current_word));
                }
                return Ok(VariableValue::List(result));
            }
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
