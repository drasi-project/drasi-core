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

//! The `localtime` function.

use super::*;

#[derive(Debug, PartialEq)]
pub struct LocalTime {}

#[async_trait]
impl ScalarFunction for LocalTime {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() > 1 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        if args.is_empty() {
            let local = Local::now().time();
            return Ok(VariableValue::LocalTime(local));
        }
        match &args[0] {
            VariableValue::String(s) => {
                let time_str = s.as_str();
                let time = parse_local_time_input(time_str).await;
                match time {
                    Ok(result_time) => Ok(VariableValue::LocalTime(result_time)),
                    _ => Err(FunctionError::invalid_format(
                        &expression.name,
                        temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                    )),
                }
            }
            VariableValue::Object(o) => {
                let valid_keys: HashSet<String> = [
                    "hour",
                    "minute",
                    "second",
                    "millisecond",
                    "microsecond",
                    "nanosecond",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();

                let invalid_keys: Vec<_> =
                    o.keys().filter(|&key| !valid_keys.contains(key)).collect();
                if !invalid_keys.is_empty() {
                    error!("Invalid keys in the localtime object");
                    return Err(FunctionError::invalid_argument(&expression.name, 0));
                }
                let result = create_time_from_component(o.clone()).await;
                match result {
                    Ok(time) => Ok(time),
                    Err(e) => Err(FunctionError::new(&expression.name, e)),
                }
            }
            VariableValue::LocalTime(t) => Ok(VariableValue::LocalTime(*t)),
            VariableValue::Null => Ok(VariableValue::Null),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
