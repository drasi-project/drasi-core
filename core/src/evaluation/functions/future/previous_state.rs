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

//! The state `previousValue` and `previousDistinctValue` keep: two encoded
//! values per result key, in the result index.

use std::sync::{Arc, Weak};

use crate::evaluation::functions::aggregation::ValueAccumulator;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::ExpressionEvaluationContext;
use crate::evaluation::ExpressionEvaluator;
use crate::evaluation::{FunctionError, FunctionEvaluationError};
use crate::interface::{ResultIndex, ResultKey, ResultOwner};
use drasi_core_types::models::ElementValue;
use drasi_query_ast::ast;

use super::state_codec::{self, StateCodecError};

/// Reads and writes a previous-value function's two stored values.
pub(super) struct PreviousState {
    result_index: Arc<dyn ResultIndex>,
    expression_evaluator: Weak<ExpressionEvaluator>,
}

/// One call's encoded argument and stored values.
pub(super) struct PreviousCall<'a> {
    expression: &'a ast::FunctionExpression,
    key: ResultKey,
    owner: ResultOwner,
    /// The encoded first argument.
    pub(super) current: ElementValue,
    /// The stored values, or the encoded default (the second argument, else
    /// null) twice when nothing is stored.
    pub(super) stored: [ElementValue; 2],
}

impl PreviousState {
    pub(super) fn new(
        result_index: Arc<dyn ResultIndex>,
        expression_evaluator: Weak<ExpressionEvaluator>,
    ) -> Self {
        Self {
            result_index,
            expression_evaluator,
        }
    }

    /// Encodes the call's arguments and reads its result key's stored values.
    pub(super) async fn load<'a>(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &'a ast::FunctionExpression,
        args: &[VariableValue],
    ) -> Result<PreviousCall<'a>, FunctionError> {
        let Some(value) = args.first() else {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        };
        let owner = ResultOwner::Function(expression.position_in_query);
        let default_value = state_codec::encode(args.get(1).unwrap_or(&VariableValue::Null))
            .map_err(|error| codec_error(expression, error))?;

        let Some(expression_evaluator) = self.expression_evaluator.upgrade() else {
            return Err(FunctionError::corrupt_data(&expression.name));
        };
        let key = expression_evaluator
            .resolve_context_result_key(context)
            .await
            .map_err(|e| {
                FunctionError::new(
                    &expression.name,
                    FunctionEvaluationError::EvaluationError(Box::new(e)),
                )
            })?;

        let current = state_codec::encode(value).map_err(|error| codec_error(expression, error))?;

        let stored = match self.result_index.get(&key, &owner).await {
            Ok(Some(ValueAccumulator::Map(m))) => {
                state_codec::read_state(&m).map_err(|error| codec_error(expression, error))?
            }
            Ok(Some(_)) => {
                return Err(FunctionError::invalid_type(
                    &expression.name,
                    "ElementValue",
                ))
            }
            Ok(None) => [default_value.clone(), default_value],
            Err(e) => {
                return Err(FunctionError::new(
                    &expression.name,
                    FunctionEvaluationError::IndexError(e),
                ))
            }
        };
        Ok(PreviousCall {
            expression,
            key,
            owner,
            current,
            stored,
        })
    }

    /// Stores `first` and `second` as the call's result key's values.
    pub(super) async fn store(
        &self,
        call: &PreviousCall<'_>,
        first: ElementValue,
        second: ElementValue,
    ) -> Result<(), FunctionError> {
        self.result_index
            .set(
                call.key.clone(),
                call.owner.clone(),
                Some(state_codec::write_state(first, second)),
            )
            .await
            .map_err(|e| {
                FunctionError::new(
                    &call.expression.name,
                    FunctionEvaluationError::IndexError(e),
                )
            })
    }
}

impl PreviousCall<'_> {
    /// Decodes a stored value as the call's result.
    pub(super) fn decode(&self, value: &ElementValue) -> Result<VariableValue, FunctionError> {
        state_codec::decode(value).map_err(|error| codec_error(self.expression, error))
    }
}

fn codec_error(expression: &ast::FunctionExpression, error: StateCodecError) -> FunctionError {
    FunctionError::new(&expression.name, error.into())
}
