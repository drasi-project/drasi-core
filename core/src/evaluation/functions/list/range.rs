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

use crate::evaluation::variable_value::VariableValue;
use async_trait::async_trait;
use drasi_query_ast::ast;

use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};

#[derive(Debug)]
pub struct Range {}

#[async_trait]
impl ScalarFunction for Range {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() < 2 || args.len() > 3 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match args.len() {
            2 => match (&args[0], &args[1]) {
                (VariableValue::Integer(start), VariableValue::Integer(end)) => {
                    let start = start
                        .as_i64()
                        .ok_or_else(|| FunctionError::overflow(&expression.name))?;
                    let end = end
                        .as_i64()
                        .ok_or_else(|| FunctionError::overflow(&expression.name))?;
                    Ok(VariableValue::List(stepped(start, end, 1)))
                }
                (VariableValue::Integer(_), _) => {
                    Err(FunctionError::invalid_argument(&expression.name, 1))
                }
                _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
            },
            3 => match (&args[0], &args[1], &args[2]) {
                (
                    VariableValue::Integer(start),
                    VariableValue::Integer(end),
                    VariableValue::Integer(step),
                ) => {
                    let start = start
                        .as_i64()
                        .ok_or_else(|| FunctionError::overflow(&expression.name))?;
                    let end = end
                        .as_i64()
                        .ok_or_else(|| FunctionError::overflow(&expression.name))?;
                    let step = step
                        .as_i64()
                        .ok_or_else(|| FunctionError::overflow(&expression.name))?;
                    if step == 0 {
                        return Err(FunctionError::invalid_argument(&expression.name, 2));
                    }
                    Ok(VariableValue::List(stepped(start, end, step)))
                }
                (VariableValue::Integer(_), VariableValue::Integer(_), _) => {
                    Err(FunctionError::invalid_argument(&expression.name, 2))
                }
                (_, VariableValue::Integer(_), VariableValue::Integer(_)) => {
                    Err(FunctionError::invalid_argument(&expression.name, 0))
                }
                (VariableValue::Integer(_), _, VariableValue::Integer(_)) => {
                    Err(FunctionError::invalid_argument(&expression.name, 1))
                }
                _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
            },
            // INVARIANT: the argument count is checked above.
            #[allow(clippy::unreachable)]
            _ => unreachable!(),
        }
    }
}

/// The integers from `start` to `end` inclusive, `step` apart: ascending for
/// a positive step and descending for a negative one, so the list is empty
/// when `end` is on the other side of `start`. `step` is not zero.
fn stepped(start: i64, end: i64, step: i64) -> Vec<VariableValue> {
    let mut range = Vec::new();
    let mut next = Some(start);
    while let Some(i) = next {
        if (step > 0 && i > end) || (step < 0 && i < end) {
            break;
        }
        range.push(VariableValue::Integer(i.into()));
        next = i.checked_add(step);
    }
    range
}
