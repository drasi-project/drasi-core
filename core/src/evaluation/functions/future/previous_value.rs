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

use std::sync::{Arc, Weak};

use crate::evaluation::context::SideEffects;
use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::ExpressionEvaluationContext;
use crate::evaluation::ExpressionEvaluator;
use crate::evaluation::FunctionError;
use crate::interface::ResultIndex;
use async_trait::async_trait;
use drasi_query_ast::ast;

use super::previous_state::PreviousState;

pub(super) struct PreviousValue(PreviousState);

impl PreviousValue {
    pub(super) fn new(
        result_index: Arc<dyn ResultIndex>,
        expression_evaluator: Weak<ExpressionEvaluator>,
    ) -> Self {
        Self(PreviousState::new(result_index, expression_evaluator))
    }
}

#[async_trait]
impl ScalarFunction for PreviousValue {
    async fn call(
        &self,
        context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        let call = self.0.load(context, expression, &args).await?;
        let [last_value, value_before_last] = call.stored.clone();
        match context.side_effects() {
            SideEffects::Apply => {
                let result = call.decode(&last_value)?;
                self.0
                    .store(&call, call.current.clone(), last_value)
                    .await?;
                Ok(result)
            }
            SideEffects::Snapshot | SideEffects::RevertForUpdate | SideEffects::RevertForDelete => {
                call.decode(&value_before_last)
            }
        }
    }
}
