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
use crate::evaluation::{FunctionError, FunctionEvaluationError};
use async_trait::async_trait;
use drasi_query_ast::ast;

use crate::evaluation::{variable_value::VariableValue, ExpressionEvaluationContext};

#[derive(Clone)]
pub struct DrasiStdevP {}

//NOTE: Do we want this to be an aggregating function instead?
#[async_trait]
impl ScalarFunction for DrasiStdevP {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError {
                function_name: expression.name.to_string(),
                error: FunctionEvaluationError::InvalidArgumentCount,
            });
        }
        match &args[0] {
            VariableValue::Null => Ok(VariableValue::Null),
            VariableValue::List(l) => {
                let mut cleaned_list = vec![];
                for element in l {
                    match element {
                        VariableValue::Integer(i) => {
                            cleaned_list.push(match i.as_i64() {
                                Some(i) => i as f64,
                                None => {
                                    return Err(FunctionError {
                                        function_name: expression.name.to_string(),
                                        error: FunctionEvaluationError::OverflowError,
                                    })
                                }
                            });
                        }
                        VariableValue::Float(f) => {
                            let value = f64::from_bits(f.to_bits());
                            cleaned_list.push(match f.as_f64() {
                                Some(f) => f,
                                None if value.is_nan() => value,
                                None => {
                                    return Err(FunctionError {
                                        function_name: expression.name.to_string(),
                                        error: FunctionEvaluationError::OverflowError,
                                    })
                                }
                            });
                        }
                        VariableValue::Null => {
                            continue;
                        }
                        _ => {
                            continue;
                        }
                    }
                }
                let stdevp = population_standard_deviation(&cleaned_list);

                Ok(VariableValue::Float(stdevp.into()))
            }
            _ => Err(FunctionError {
                function_name: expression.name.to_string(),
                error: FunctionEvaluationError::InvalidArgument(0),
            }),
        }
    }
}

/// The population standard deviation of `values`.
///
/// No values give 0.0, as Cypher's `stDevP` aggregate does over no values,
/// and any NaN value gives NaN.
fn population_standard_deviation(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let len = values.len() as f64;
    let mean = values.iter().sum::<f64>() / len;
    let sum: f64 = values
        .iter()
        .map(|value| (value - mean) * (value - mean))
        .sum();
    (sum / len).sqrt()
}
