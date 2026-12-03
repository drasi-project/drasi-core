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

//! The `time` function.

use super::*;

#[derive(Debug, PartialEq)]
pub struct Time {}

#[async_trait]
impl ScalarFunction for Time {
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
            let timezone = *temporal_constants::UTC_FIXED_OFFSET;
            return Ok(VariableValue::ZonedTime(ZonedTime::new(local, timezone)));
        }
        match &args[0] {
            VariableValue::String(s) => {
                let time_str = s.as_str();
                let time = parse_zoned_time_input(time_str).await;
                match time {
                    Ok(result_time) => Ok(VariableValue::ZonedTime(result_time)),
                    _ => Err(FunctionError::invalid_format(
                        &expression.name,
                        temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR.to_string(),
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
                    "timezone",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();

                let invalid_keys: Vec<_> =
                    o.keys().filter(|&key| !valid_keys.contains(key)).collect();
                if !invalid_keys.is_empty() {
                    error!("Invalid keys in the time object");
                    return Err(FunctionError::invalid_argument(&expression.name, 0));
                }

                let timezone = match o.get("timezone") {
                    Some(tz) => {
                        let tz_str = match tz {
                            VariableValue::String(s) => s.as_str(),
                            _ => "UTC",
                        };
                        match handle_iana_timezone(tz_str) {
                            Some(tz) => tz,
                            None => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR.to_string(),
                                ))
                            }
                        }
                    }
                    None => Tz::UTC,
                };

                // if only the timezone is specified, return the current time in that timezone
                if o.get("timezone").is_some() && o.len() == 1 {
                    let local: chrono::DateTime<Tz> = Local::now().with_timezone(&timezone);
                    let fixed_offset = local.offset().fix();
                    return Ok(VariableValue::ZonedTime(ZonedTime::new(
                        local.time(),
                        fixed_offset,
                    )));
                }

                let result = create_time_from_component(o.clone()).await;
                match result {
                    Ok(time) => {
                        let dummy_date = *temporal_constants::EPOCH_NAIVE_DATE;
                        let local_time = match time.as_local_time() {
                            Some(time) => time,
                            None => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR.to_string(),
                                ))
                            }
                        };
                        let datetime = dummy_date.and_time(local_time);
                        let zoned_datetime = match timezone.from_local_datetime(&datetime) {
                            LocalResult::Single(zoned_datetime) => zoned_datetime.fixed_offset(),
                            _ => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR.to_string(),
                                ))
                            }
                        };
                        let zoned_time = zoned_datetime.time();
                        let offset = zoned_datetime.offset();
                        let default = VariableValue::String("UTC".to_string());
                        let timezone_str = match o.get("timezone").unwrap_or(&default) {
                            VariableValue::String(s) => s.as_str(),
                            _ => "UTC",
                        };
                        if timezone_str.contains('+') || timezone_str.contains('-') {
                            let offset = match FixedOffset::from_str(timezone_str) {
                                Ok(offset) => offset,
                                Err(_) => {
                                    return Err(FunctionError::invalid_format(
                                        &expression.name,
                                        temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR
                                            .to_string(),
                                    ))
                                }
                            };
                            return Ok(VariableValue::ZonedTime(ZonedTime::new(
                                zoned_time, offset,
                            )));
                        }
                        return Ok(VariableValue::ZonedTime(ZonedTime::new(
                            zoned_time, *offset,
                        )));
                    }
                    Err(e) => Err(FunctionError::new(&expression.name, e)),
                }
            }
            VariableValue::ZonedTime(t) => Ok(VariableValue::ZonedTime(*t)),
            VariableValue::Null => Ok(VariableValue::Null),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
