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

use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::temporal_constants;
use crate::evaluation::variable_value::duration::Duration;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};
use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use drasi_query_ast::ast;
use iso8601_duration::Duration as IsoDuration;
use log::error;
use regex::Regex;
use std::collections::HashSet;

#[derive(Debug)]
pub struct DurationFunc {}

#[async_trait]
impl ScalarFunction for DurationFunc {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match &args[0] {
            VariableValue::String(s) => {
                let duration_str = s.as_str();
                let duration = match parse_duration_input(duration_str).await {
                    Ok(duration) => duration,
                    Err(e) => return Err(e),
                };
                Ok(VariableValue::Duration(duration))
            }
            VariableValue::Object(o) => {
                let valid_keys: HashSet<String> = [
                    "years",
                    "months",
                    "weeks",
                    "days",
                    "hours",
                    "minutes",
                    "seconds",
                    "milliseconds",
                    "microseconds",
                    "nanoseconds",
                ]
                .iter()
                .map(|&s| s.to_string())
                .collect();

                let invalid_keys: Vec<_> =
                    o.keys().filter(|&key| !valid_keys.contains(key)).collect();
                if !invalid_keys.is_empty() {
                    error!("Invalid keys in duration object");
                    return Err(FunctionError::invalid_argument(&expression.name, 0));
                }

                let year = match o.get("years") {
                    Some(f) => f
                        .as_f64()
                        .ok_or_else(|| FunctionError::overflow(&expression.name))?,
                    _ => 0.0,
                };
                let week = match o.get("weeks") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => 0.0,
                };
                let month = match o.get("months") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + year.fract() * 12.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => year.fract() * 12.0,
                };
                let day = match o.get("days") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + month.fract() * 30.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => month.fract() * 30.0,
                };
                let hour = match o.get("hours") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + day.fract() * 24.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => day.fract() * 24.0,
                };
                let minute = match o.get("minutes") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + hour.fract() * 60.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => hour.fract() * 60.0,
                };
                let second = match o.get("seconds") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + minute.fract() * 60.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => minute.fract() * 60.0,
                };
                let millisecond = match o.get("milliseconds") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + second.fract() * 1000.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => second.fract() * 1000.0,
                };
                let microsecond = match o.get("microseconds") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + millisecond.fract() * 1000.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => millisecond.fract() * 1000.0,
                };
                let nanosecond = match o.get("nanoseconds") {
                    Some(f) => match f.as_f64() {
                        Some(f) => f + microsecond.fract() * 1000.0,
                        None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                    },
                    _ => microsecond.fract() * 1000.0,
                };

                let chrono_duration = ChronoDuration::days(day.floor() as i64)
                    + ChronoDuration::weeks(week.floor() as i64)
                    + ChronoDuration::hours(hour.floor() as i64)
                    + ChronoDuration::minutes(minute.floor() as i64)
                    + ChronoDuration::seconds(second.floor() as i64)
                    + ChronoDuration::milliseconds(millisecond.floor() as i64)
                    + ChronoDuration::microseconds(microsecond.floor() as i64)
                    + ChronoDuration::nanoseconds(nanosecond.floor() as i64);
                let duration =
                    Duration::new(chrono_duration, year.floor() as i64, month.floor() as i64);
                Ok(VariableValue::Duration(duration))
            }
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}

async fn parse_duration_input(duration_str: &str) -> Result<Duration, FunctionError> {
    let mut duration_result = ChronoDuration::days(0);

    //Durtion string must start with 'P'
    let duration = match duration_str.strip_prefix('P') {
        Some(duration) => duration,
        None => {
            return Err(FunctionError::invalid_format(
                "Duration",
                temporal_constants::INVALID_DURATION_FORMAT_ERROR,
            ))
        }
    };

    let date_duration = duration.split('T').next();
    let mut time_duration = None;
    if duration.contains('T') {
        time_duration = duration.split('T').next_back();
    }

    let mut duration_years = 0;
    let mut duration_months = 0;

    if let Some(date_duration) = date_duration {
        let pattern = r"(\d{1,19}Y)?(\d{1,19}M)?(\d{1,19}W)?(\d{1,19}(?:\.\d{1,9})?D)?";
        let re = match Regex::new(pattern) {
            Ok(re) => re,
            Err(_) => return Err(FunctionError::invalid_type("Duration", "a valid regex")),
        };

        if let Some(cap) = re.captures(date_duration) {
            for part in cap.iter().skip(1).flatten() {
                let matched_value = part.as_str();
                if matched_value.contains('Y') {
                    let substring = &matched_value[..(matched_value.len() - 1)];
                    if let Ok(years) = substring.parse::<i64>() {
                        duration_years = years;
                    } else {
                        return Err(FunctionError::invalid_format(
                            "Duration",
                            temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                        ));
                    }
                }
                if matched_value.contains('M') {
                    let substring = &matched_value[..(matched_value.len() - 1)];
                    if let Ok(months) = substring.parse::<i64>() {
                        duration_months = months;
                    } else {
                        return Err(FunctionError::invalid_format(
                            "Duration",
                            temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                        ));
                    }
                }
                if matched_value.contains('W') {
                    let substring = &matched_value[..(matched_value.len() - 1)];
                    if let Ok(weeks) = substring.parse::<i64>() {
                        duration_result += ChronoDuration::weeks(weeks);
                    } else {
                        return Err(FunctionError::invalid_format(
                            "Duration",
                            temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                        ));
                    }
                }
                if matched_value.contains('D') {
                    let substring = &matched_value[..(matched_value.len() - 1)];
                    if substring.contains('.') {
                        if let Ok(days) = substring.parse::<f64>() {
                            duration_result +=
                                ChronoDuration::nanoseconds((days * 86400000000000.0) as i64);
                        } else {
                            return Err(FunctionError::invalid_format(
                                "Duration",
                                temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                            ));
                        }
                    } else if let Ok(days) = substring.parse::<i64>() {
                        duration_result += ChronoDuration::days(days);
                    } else {
                        return Err(FunctionError::invalid_format(
                            "Duration",
                            temporal_constants::INVALID_DURATION_FORMAT_ERROR.to_string(),
                        ));
                    }
                }
            }
        }
    }

    if let Some(time_duration) = time_duration {
        let time_duration_string = format!("PT{time_duration}");

        let iso_duration = match time_duration_string.parse::<IsoDuration>() {
            Ok(iso_duration) => iso_duration,
            Err(_) => {
                return Err(FunctionError::invalid_format(
                    "Duration",
                    temporal_constants::INVALID_DURATION_FORMAT_ERROR,
                ))
            }
        };
        let seconds = match iso_duration.num_seconds() {
            Some(seconds) => seconds,
            None => {
                return Err(FunctionError::invalid_format(
                    "Duration",
                    temporal_constants::INVALID_DURATION_FORMAT_ERROR,
                ))
            }
        };

        if let Some((_, fract_string)) = time_duration_string.rsplit_once('.') {
            // The digits between the decimal point and the unit letter.
            let digits = fract_string
                .char_indices()
                .next_back()
                .map(|(unit, _)| &fract_string[..unit])
                .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
            let Some(digits) = digits else {
                return Err(FunctionError::invalid_format(
                    "Duration",
                    temporal_constants::INVALID_DURATION_FORMAT_ERROR,
                ));
            };
            // The first nine fraction digits are the nanoseconds: a shorter
            // fraction is padded with zeros, and later digits are dropped.
            let nanoseconds = format!("{digits:0<9}")
                .get(..9)
                .and_then(|nine| nine.parse::<i64>().ok())
                .ok_or_else(|| {
                    FunctionError::invalid_format(
                        "Duration",
                        temporal_constants::INVALID_DURATION_FORMAT_ERROR,
                    )
                })?;
            duration_result += ChronoDuration::nanoseconds(nanoseconds);
        }
        duration_result += ChronoDuration::seconds(seconds.trunc() as i64);
    }

    let result = Duration::new(duration_result, duration_years, duration_months);
    Ok(result)
}
