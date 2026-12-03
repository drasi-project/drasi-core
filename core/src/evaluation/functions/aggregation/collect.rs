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

use async_trait::async_trait;
use drasi_query_ast::ast;

use crate::{
    evaluation::{variable_value::VariableValue, ExpressionEvaluationContext, FunctionError},
    interface::LazySortedSetStore,
    models::ElementValue,
};

use super::{super::AggregatingFunction, Accumulator, ValueAccumulator};

/// Collect aggregation function that collects all values into a list
pub struct Collect {}

#[async_trait]
impl AggregatingFunction for Collect {
    fn initialize_accumulator(
        &self,
        _context: &ExpressionEvaluationContext,
        _expression: &ast::FunctionExpression,
        _grouping_keys: &Vec<VariableValue>,
        _index: Arc<dyn LazySortedSetStore>,
    ) -> Accumulator {
        // Initialize with an empty list
        Accumulator::Value(ValueAccumulator::Value(ElementValue::List(vec![])))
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
            return Err(FunctionError::invalid_argument_count("Collect"));
        }

        let list = match accumulator {
            Accumulator::Value(ValueAccumulator::Value(ElementValue::List(list))) => list,
            _ => return Err(FunctionError::corrupt_data("Collect")),
        };

        // Convert VariableValue to ElementValue and add to list
        // Skip null values (similar to how other aggregation functions handle nulls)
        if !args[0].is_null() {
            if let Ok(elem_value) = (&args[0]).try_into() {
                list.push(elem_value);
            }
        }

        // Return current list as VariableValue
        Ok((&ElementValue::List(list.clone())).into())
    }

    async fn revert(
        &self,
        _context: &ExpressionEvaluationContext,
        args: Vec<VariableValue>,
        accumulator: &mut Accumulator,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count("Collect"));
        }

        let list = match accumulator {
            Accumulator::Value(ValueAccumulator::Value(ElementValue::List(list))) => list,
            _ => return Err(FunctionError::corrupt_data("Collect")),
        };

        // For revert, we need to remove the value from the list
        // This is tricky because we need to find and remove the exact value
        // For now, we'll remove the first occurrence
        if !args[0].is_null() {
            if let Ok(elem_value) = (&args[0]).try_into() {
                // Find and remove the first matching value
                if let Some(pos) = list.iter().position(|x| x == &elem_value) {
                    list.remove(pos);
                }
            }
        }

        // Return current list as VariableValue
        Ok((&ElementValue::List(list.clone())).into())
    }

    async fn snapshot(
        &self,
        _context: &ExpressionEvaluationContext,
        _args: Vec<VariableValue>,
        accumulator: &Accumulator,
    ) -> Result<VariableValue, FunctionError> {
        let list = match accumulator {
            Accumulator::Value(ValueAccumulator::Value(ElementValue::List(list))) => list,
            _ => return Err(FunctionError::corrupt_data("Collect")),
        };

        Ok((&ElementValue::List(list.clone())).into())
    }
}

impl Debug for Collect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Collect")
    }
}

#[cfg(test)]
mod tests;
