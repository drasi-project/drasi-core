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
pub struct Right {}

#[async_trait]
impl ScalarFunction for Right {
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
            (VariableValue::Null, VariableValue::Integer(_length)) => Ok(VariableValue::Null),
            (VariableValue::Null, VariableValue::Null) => Ok(VariableValue::Null),
            (VariableValue::String(original), VariableValue::Integer(length)) => {
                let len = match length.as_i64() {
                    Some(l) => {
                        if l <= 0 {
                            return Err(FunctionError::overflow(&expression.name));
                        }
                        l as usize
                    }
                    None => return Err(FunctionError::invalid_argument(&expression.name, 1)),
                };
                // The last `len` characters, or the whole string when it is
                // shorter.
                let result = original
                    .char_indices()
                    .nth_back(len - 1)
                    .map_or(original.as_str(), |(start, _)| &original[start..]);
                Ok(VariableValue::String(result.to_string()))
            }
            (VariableValue::String(_), _) => {
                return Err(FunctionError::invalid_argument(&expression.name, 1))
            }
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
