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

use std::{fmt::Debug, sync::Arc};

use crate::{evaluation::FunctionError, interface::LazySortedSetStore};

use async_trait::async_trait;

use drasi_query_ast::ast;

use crate::evaluation::{
    variable_value::duration::Duration, variable_value::VariableValue, ExpressionEvaluationContext,
};

use super::{
    super::{checked_float, AggregatingFunction},
    Accumulator, ValueAccumulator,
};
use chrono::Duration as ChronoDuration;

#[derive(Clone)]
pub struct Sum {}

#[async_trait]
impl AggregatingFunction for Sum {
    fn initialize_accumulator(
        &self,
        _context: &ExpressionEvaluationContext,
        _expression: &ast::FunctionExpression,
        _grouping_keys: &Vec<VariableValue>,
        _index: Arc<dyn LazySortedSetStore>,
    ) -> Accumulator {
        Accumulator::Value(ValueAccumulator::Sum { value: 0.0 })
    }

    fn accumulator_is_lazy(&self) -> bool {
        false
    }

    async fn apply(
        &self,
        _context: &ExpressionEvaluationContext,
        args: Vec<VariableValue>,
        accumulator: &mut Accumulator,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count("Sum"));
        }

        let accumulator = match accumulator {
            Accumulator::Value(super::ValueAccumulator::Sum { value }) => value,
            _ => {
                return Err(FunctionError::corrupt_data("Sum"));
            }
        };

        match &args[0] {
            VariableValue::Float(n) => {
                *accumulator += n.as_f64().ok_or_else(|| FunctionError::overflow("Sum"))?;
                Ok(VariableValue::Float(checked_float("Sum", *accumulator)?))
            }
            VariableValue::Integer(n) => {
                *accumulator += n.as_i64().ok_or_else(|| FunctionError::overflow("Sum"))? as f64;
                Ok(VariableValue::Float(checked_float("Sum", *accumulator)?))
            }
            VariableValue::Duration(d) => {
                *accumulator += d.duration().num_milliseconds() as f64;
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::milliseconds(*accumulator as i64),
                    0,
                    0,
                )))
            }
            VariableValue::Null => Ok(VariableValue::Float(checked_float("Sum", *accumulator)?)),
            _ => Err(FunctionError::invalid_argument("Sum", 0)),
        }
    }

    async fn revert(
        &self,
        _context: &ExpressionEvaluationContext,
        args: Vec<VariableValue>,
        accumulator: &mut Accumulator,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count("Sum"));
        }
        let accumulator = match accumulator {
            Accumulator::Value(super::ValueAccumulator::Sum { value }) => value,
            _ => return Err(FunctionError::corrupt_data("Sum")),
        };

        match &args[0] {
            VariableValue::Float(n) => {
                *accumulator -= n.as_f64().ok_or_else(|| FunctionError::overflow("Sum"))?;
                Ok(VariableValue::Float(checked_float("Sum", *accumulator)?))
            }
            VariableValue::Integer(n) => {
                *accumulator -= n.as_i64().ok_or_else(|| FunctionError::overflow("Sum"))? as f64;
                Ok(VariableValue::Float(checked_float("Sum", *accumulator)?))
            }
            VariableValue::Duration(d) => {
                *accumulator -= d.duration().num_milliseconds() as f64;
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::milliseconds(*accumulator as i64),
                    0,
                    0,
                )))
            }
            VariableValue::Null => Ok(VariableValue::Float(checked_float("Sum", *accumulator)?)),
            _ => Err(FunctionError::invalid_argument("Sum", 0)),
        }
    }

    async fn snapshot(
        &self,
        _context: &ExpressionEvaluationContext,
        args: Vec<VariableValue>,
        accumulator: &Accumulator,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count("Sum"));
        }
        let accumulator_value = match accumulator {
            Accumulator::Value(super::ValueAccumulator::Sum { value }) => value,
            _ => {
                return Err(FunctionError::corrupt_data("Sum"));
            }
        };

        match &args[0] {
            VariableValue::Float(_) => Ok(VariableValue::Float(checked_float(
                "Sum",
                *accumulator_value,
            )?)),
            VariableValue::Integer(_) => Ok(VariableValue::Float(checked_float(
                "Sum",
                *accumulator_value,
            )?)),
            VariableValue::Duration(_) => Ok(VariableValue::Duration(Duration::new(
                ChronoDuration::milliseconds(*accumulator_value as i64),
                0,
                0,
            ))),
            VariableValue::Null => Ok(VariableValue::Float(checked_float(
                "Sum",
                *accumulator_value,
            )?)),
            _ => Err(FunctionError::invalid_argument("Sum", 0)),
        }
    }
}

impl Debug for Sum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sum")
    }
}
