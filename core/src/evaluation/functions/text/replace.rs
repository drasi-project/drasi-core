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
pub struct Replace {}

#[async_trait]
impl ScalarFunction for Replace {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 3 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match (&args[0], &args[1], &args[2]) {
            (
                VariableValue::String(original),
                VariableValue::String(search),
                VariableValue::String(replace),
            ) => {
                if search.is_empty() {
                    return Ok(VariableValue::String(original.to_string()));
                }
                let result = original.replace(search, replace);
                return Ok(VariableValue::String(result));
            }

            (VariableValue::Null, _, _) => Ok(VariableValue::Null),
            (_, VariableValue::Null, _) => Ok(VariableValue::Null),
            (_, _, VariableValue::Null) => Ok(VariableValue::Null),
            (VariableValue::String(_), VariableValue::String(_), _) => {
                Err(FunctionError::invalid_argument(&expression.name, 2))
            }
            (_, VariableValue::String(_), _) => {
                Err(FunctionError::invalid_argument(&expression.name, 0))
            }
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
