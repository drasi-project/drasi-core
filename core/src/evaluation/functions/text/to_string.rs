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

pub struct ToString {}

#[async_trait]
impl ScalarFunction for ToString {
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
            VariableValue::Integer(n) => return Ok(VariableValue::String(n.to_string())),
            VariableValue::Float(n) => return Ok(VariableValue::String(n.to_string())),
            VariableValue::String(s) => return Ok(VariableValue::String(s.to_string())),
            VariableValue::Bool(b) => return Ok(VariableValue::String(b.to_string())),
            VariableValue::List(a) => {
                let mut result = String::new();
                result.push('[');
                for v in a {
                    result.push_str(&v.to_string());
                    result.push_str(", ");
                }
                result.truncate(result.len() - 2);
                result.push(']');
                return Ok(VariableValue::String(result));
            }
            VariableValue::Null => return Ok(VariableValue::Null),
            _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}

pub struct ToStringOrNull {}

#[async_trait]
impl ScalarFunction for ToStringOrNull {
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
            VariableValue::Null => return Ok(VariableValue::Null),
            VariableValue::Integer(n) => return Ok(VariableValue::String(n.to_string())),
            VariableValue::Float(n) => return Ok(VariableValue::String(n.to_string())),
            VariableValue::String(s) => return Ok(VariableValue::String(s.to_string())),
            VariableValue::List(a) => {
                let mut result = String::new();
                result.push('[');
                for v in a {
                    result.push_str(&v.to_string());
                    result.push_str(", ");
                }
                result.truncate(result.len() - 2);
                result.push(']');
                return Ok(VariableValue::String(result));
            }
            VariableValue::Object(_o) => {
                // For objects should return null
                return Ok(VariableValue::Null);
            }
            _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
