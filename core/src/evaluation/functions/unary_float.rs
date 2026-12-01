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

use drasi_query_ast::ast;

use super::checked_float;
use crate::evaluation::{variable_value::VariableValue, FunctionError};

/// Evaluates a scalar function of one number that returns a float.
///
/// Integers are converted to floats before `f` is applied, and null stays
/// null.
pub(crate) fn unary_float(
    expression: &ast::FunctionExpression,
    args: &[VariableValue],
    f: fn(f64) -> f64,
) -> Result<VariableValue, FunctionError> {
    if args.len() != 1 {
        return Err(FunctionError::invalid_argument_count(&expression.name));
    }
    let value = match &args[0] {
        VariableValue::Null => return Ok(VariableValue::Null),
        VariableValue::Integer(n) => {
            n.as_i64()
                .ok_or_else(|| FunctionError::overflow(&expression.name))? as f64
        }
        VariableValue::Float(n) => n
            .as_f64()
            .ok_or_else(|| FunctionError::overflow(&expression.name))?,
        _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
    };
    Ok(VariableValue::Float(checked_float(
        &expression.name,
        f(value),
    )?))
}

/// Declares a [`ScalarFunction`](super::ScalarFunction) that applies `f` to
/// its one numeric argument through [`unary_float`].
macro_rules! unary_float_function {
    ($(#[$meta:meta])* $ty:ident, $f:expr) => {
        $(#[$meta])*
        #[derive(Debug)]
        pub struct $ty {}

        #[async_trait::async_trait]
        impl $crate::evaluation::functions::ScalarFunction for $ty {
            async fn call(
                &self,
                _context: &$crate::evaluation::ExpressionEvaluationContext,
                expression: &drasi_query_ast::ast::FunctionExpression,
                args: Vec<$crate::evaluation::variable_value::VariableValue>,
            ) -> Result<
                $crate::evaluation::variable_value::VariableValue,
                $crate::evaluation::FunctionError,
            > {
                $crate::evaluation::functions::unary_float::unary_float(expression, &args, $f)
            }
        }
    };
}

pub(crate) use unary_float_function;
