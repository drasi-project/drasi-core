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

//! The `localdatetime` function.

use super::*;

#[derive(Debug, PartialEq)]
pub struct LocalDateTime {}

#[async_trait]
impl ScalarFunction for LocalDateTime {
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
            // current datetime
            let local = Local::now();
            let datetime = local.naive_local();
            return Ok(VariableValue::LocalDateTime(datetime));
        }
        match &args[0] {
            VariableValue::String(s) => {
                let datetime_str = s.as_str();
                let datetime = parse_local_date_time_input(datetime_str).await;
                match datetime {
                    Ok(result_datetime) => Ok(VariableValue::LocalDateTime(result_datetime)),
                    _ => Err(FunctionError::invalid_format(
                        &expression.name,
                        temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
                    )),
                }
            }
            VariableValue::Object(o) => {
                let valid_keys: HashSet<String> = vec![
                    "year",
                    "month",
                    "week",
                    "day",
                    "ordinalDay",
                    "quarter",
                    "dayOfWeek",
                    "dayOfQuarter",
                    "hour",
                    "minute",
                    "second",
                    "millisecond",
                    "microsecond",
                    "nanosecond",
                    "timezone",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();

                let invalid_keys: Vec<_> =
                    o.keys().filter(|&key| !valid_keys.contains(key)).collect();
                if !invalid_keys.is_empty() {
                    error!("Invalid keys in the localdatetime object");
                    return Err(FunctionError::invalid_argument(&expression.name, 0));
                }
                if o.get("timezone").is_some() {
                    // retrieve the naivedatetime from the timezone
                    let tz = match o.get("timezone") {
                        Some(tz) => {
                            let tz_str = match tz.as_str() {
                                Some(tz_str) => tz_str,
                                None => {
                                    return Err(FunctionError::invalid_format(
                                        &expression.name,
                                        temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR
                                            .to_string(),
                                    ))
                                }
                            };
                            let tz: Tz = match tz_str.parse() {
                                Ok(tz) => tz,
                                Err(_) => {
                                    return Err(FunctionError::invalid_format(
                                        &expression.name,
                                        temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR
                                            .to_string(),
                                    ))
                                }
                            };
                            tz
                        }
                        None => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };

                    let local: chrono::DateTime<Tz> = Local::now().with_timezone(&tz);
                    return Ok(VariableValue::LocalDateTime(local.naive_local()));
                }

                let date_result = match create_date_from_component(o.clone()).await {
                    Ok(date) => date,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let time_result = match create_time_from_component(o.clone()).await {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let local_time = match time_result.as_local_time() {
                    Some(time) => time,
                    None => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let datetime = match date_result.as_date() {
                    Some(date) => date.and_time(local_time),
                    None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                };
                Ok(VariableValue::LocalDateTime(datetime))
            }
            VariableValue::LocalDateTime(dt) => Ok(VariableValue::LocalDateTime(*dt)),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
