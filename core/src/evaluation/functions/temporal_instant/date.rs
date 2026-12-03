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

//! The `date` function.

use super::*;

#[derive(Debug, PartialEq)]
pub struct Date {}

#[async_trait]
impl ScalarFunction for Date {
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
            // current date
            let local = Local::now();
            let date = local.date_naive();
            return Ok(VariableValue::Date(date));
        }
        match &args[0] {
            VariableValue::String(s) => {
                let date_str = s.as_str();

                match parse_date_string(date_str).await {
                    Ok(result_date) => Ok(VariableValue::Date(result_date)),
                    Err(e) => Err(FunctionError::new(&expression.name, e)),
                }
            }
            VariableValue::Object(o) => {
                let valid_keys: HashSet<String> = [
                    "year",
                    "month",
                    "week",
                    "day",
                    "ordinalDay",
                    "quarter",
                    "dayOfWeek",
                    "dayOfQuarter",
                    "timezone",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();

                let invalid_keys: Vec<_> =
                    o.keys().filter(|&key| !valid_keys.contains(key)).collect();
                if !invalid_keys.is_empty() {
                    error!("Invalid keys in the date object");
                    return Err(FunctionError::invalid_argument(&expression.name, 0));
                }
                let result = create_date_from_component(o.clone()).await;
                match result {
                    Ok(date) => Ok(date),
                    Err(e) => Err(FunctionError::new(&expression.name, e)),
                }
            }
            VariableValue::Date(d) => Ok(VariableValue::Date(*d)),
            VariableValue::Null => Ok(VariableValue::Null),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
