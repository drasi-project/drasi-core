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

use super::Between;
use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::temporal_constants;
use crate::evaluation::variable_value::duration::Duration;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};
use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use drasi_query_ast::ast;

#[derive(Debug)]
pub struct InSeconds {}

#[async_trait]
impl ScalarFunction for InSeconds {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 2 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }

        let between = Between {};
        let result = between.call(_context, expression, args.clone()).await;
        match result {
            Ok(return_value) => {
                let seconds = match return_value.as_duration() {
                    Some(duration) => match duration.duration().num_nanoseconds() {
                        Some(seconds) => seconds,
                        None => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                            ))
                        }
                    },
                    None => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let duration = VariableValue::Duration(Duration::new(
                    ChronoDuration::nanoseconds(seconds),
                    0,
                    0,
                ));
                Ok(duration)
            }
            Err(_error) => Err(FunctionError::invalid_type(&expression.name, "Duration")),
        }
    }
}
