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

use async_trait::async_trait;
use drasi_query_ast::ast;

use crate::evaluation::functions::{checked_float, ScalarFunction};
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};

#[derive(Debug)]
pub struct Abs {}

#[async_trait]
impl ScalarFunction for Abs {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match &args[0] {
            VariableValue::Null => Ok(VariableValue::Null),
            VariableValue::Integer(n) => Ok(VariableValue::Integer(
                n.as_i64()
                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                    .abs()
                    .into(),
            )),
            VariableValue::Float(n) => Ok(VariableValue::Float(checked_float(
                &expression.name,
                n.as_f64()
                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                    .abs(),
            )?)),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
