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
pub struct Substring {}

#[async_trait]
impl ScalarFunction for Substring {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() < 2 || args.len() > 3 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match (&args[0], &args[1], &args.get(2)) {
            (VariableValue::Null, _, _) => Ok(VariableValue::Null),
            (_, VariableValue::Null, _) => {
                Err(FunctionError::invalid_argument(&expression.name, 1))
            }
            (_, _, Some(VariableValue::Null)) => {
                Err(FunctionError::invalid_argument(&expression.name, 2))
            }
            (VariableValue::String(original), VariableValue::Integer(start), None) => {
                // Handle case with two arguments
                let start_index = match start.as_i64() {
                    Some(s) => {
                        if s < 0 {
                            return Err(FunctionError::invalid_type(
                                &expression.name,
                                "positive integer",
                            ));
                        }
                        s as usize
                    }
                    None => return Err(FunctionError::invalid_argument(&expression.name, 1)),
                };
                let start = char_offset(original, start_index)
                    .ok_or_else(|| FunctionError::invalid_argument(&expression.name, 1))?;
                return Ok(VariableValue::String(original[start..].to_string()));
            }
            (VariableValue::String(_), _, None) => {
                return Err(FunctionError::invalid_argument(&expression.name, 1));
            }
            (
                VariableValue::String(original),
                VariableValue::Integer(start),
                Some(VariableValue::Integer(length)),
            ) => {
                let start_index = match start.as_i64() {
                    Some(s) => {
                        if s < 0 {
                            return Err(FunctionError::invalid_type(
                                &expression.name,
                                "positive integer",
                            ));
                        }
                        s as usize
                    }
                    None => return Err(FunctionError::invalid_argument(&expression.name, 1)),
                };

                let len = match length.as_i64() {
                    Some(l) => {
                        if l < 0 {
                            return Err(FunctionError::invalid_type(
                                &expression.name,
                                "positive integer",
                            ));
                        }
                        l as usize
                    }
                    None => return Err(FunctionError::invalid_argument(&expression.name, 2)),
                };
                // A length greater than the length of the string is an
                // error. A start plus a length past the end of the string
                // takes the rest of it.
                let start = char_offset(original, start_index)
                    .filter(|_| len <= original.chars().count())
                    .ok_or_else(|| {
                        FunctionError::invalid_type(&expression.name, "Valid index or length")
                    })?;
                let rest = &original[start..];
                let end = char_offset(rest, len).unwrap_or(rest.len());
                return Ok(VariableValue::String(rest[..end].to_string()));
            }
            (VariableValue::String(_), VariableValue::Integer(_), _) => {
                return Err(FunctionError::invalid_argument(&expression.name, 2));
            }
            _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}

/// The byte offset of the character at `index` in `text`, `text.len()` for
/// the index just past the last character, or `None` beyond that. Indexes
/// count characters, not UTF-8 bytes.
fn char_offset(text: &str, index: usize) -> Option<usize> {
    text.char_indices()
        .map(|(offset, _)| offset)
        .chain(std::iter::once(text.len()))
        .nth(index)
}
