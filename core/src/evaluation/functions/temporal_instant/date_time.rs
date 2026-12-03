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

//! The `datetime` function.

use super::*;

#[derive(Debug, PartialEq)]
pub struct DateTime {}

#[async_trait]
impl ScalarFunction for DateTime {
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
            let local = Local::now();
            let datetime = local.with_timezone(&*temporal_constants::UTC_FIXED_OFFSET);
            return Ok(VariableValue::ZonedDateTime(ZonedDateTime::new(
                datetime, None,
            )));
        }
        match &args[0] {
            VariableValue::String(s) => {
                let time_str = s.as_str();
                let time = ZonedDateTime::from_string(time_str);
                match time {
                    Ok(result_time) => Ok(VariableValue::ZonedDateTime(result_time)),
                    _ => Err(FunctionError::invalid_format(
                        &expression.name,
                        temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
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
                    "epochSeconds",
                    "epochMillis",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();

                let invalid_keys: Vec<_> =
                    o.keys().filter(|&key| !valid_keys.contains(key)).collect();
                if !invalid_keys.is_empty() {
                    error!("Invalid keys in the datetime object");
                    return Err(FunctionError::invalid_argument(&expression.name, 0));
                }
                if o.contains_key("epochSeconds") || o.contains_key("epochMillis") {
                    let result = match create_date_time_from_epoch(o.clone()).await {
                        Some(datetime) => datetime,
                        None => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };

                    return Ok(result);
                }
                let timezone = match o.get("timezone") {
                    Some(tz) => {
                        let tz_str = match tz.as_str() {
                            Some(tz_str) => tz_str,
                            None => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                        .to_string(),
                                ))
                            }
                        };
                        match handle_iana_timezone(tz_str) {
                            Some(tz) => tz,
                            None => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                        .to_string(),
                                ))
                            }
                        }
                    }
                    None => Tz::UTC,
                };

                if o.get("timezone").is_some() && o.len() == 1 {
                    let local: chrono::DateTime<Tz> = Local::now().with_timezone(&timezone);
                    let zoned_time = match timezone.from_local_datetime(&local.naive_local()) {
                        LocalResult::Single(zoned_time) => zoned_time.fixed_offset(),
                        _ => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };
                    return Ok(VariableValue::ZonedDateTime(ZonedDateTime::new(
                        zoned_time, None,
                    )));
                }
                let naive_date = match create_date_from_component(o.clone()).await {
                    Ok(date) => match date.as_date() {
                        Some(date) => date,
                        None => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    },
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let result = create_time_from_component(o.clone()).await;
                match result {
                    Ok(time) => {
                        let local_time = match time.as_local_time() {
                            Some(time) => time,
                            None => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                        .to_string(),
                                ))
                            }
                        };
                        let datetime = naive_date.and_time(local_time);
                        let timezone_str = match o.get("timezone") {
                            Some(VariableValue::String(s)) => s.as_str(),
                            _ => "UTC",
                        };
                        if timezone_str.contains('+') || timezone_str.contains('-') {
                            let offset = match FixedOffset::from_str(timezone_str) {
                                Ok(offset) => offset,
                                Err(_) => {
                                    return Err(FunctionError::invalid_format(
                                        &expression.name,
                                        temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                            .to_string(),
                                    ))
                                }
                            };
                            let datetime_offset = match datetime.and_local_timezone(offset) {
                                LocalResult::Single(offset) => offset.fixed_offset(),
                                _ => {
                                    return Err(FunctionError::invalid_format(
                                        &expression.name,
                                        temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                            .to_string(),
                                    ))
                                }
                            };
                            return Ok(VariableValue::ZonedDateTime(ZonedDateTime::new(
                                datetime_offset,
                                Some(timezone_str.to_string()),
                            )));
                        }
                        let zoned_datetime = match timezone.from_local_datetime(&datetime) {
                            LocalResult::Single(zoned_datetime) => zoned_datetime.fixed_offset(),
                            _ => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                        .to_string(),
                                ))
                            }
                        };
                        return Ok(VariableValue::ZonedDateTime(ZonedDateTime::new(
                            zoned_datetime,
                            Some(timezone_str.to_string()),
                        )));
                    }
                    Err(e) => Err(FunctionError::new(&expression.name, e)),
                }
            }
            VariableValue::ZonedDateTime(t) => Ok(VariableValue::ZonedDateTime(t.clone())),
            VariableValue::Null => Ok(VariableValue::Null),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
