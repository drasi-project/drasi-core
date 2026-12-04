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
use chrono::{Duration as ChronoDuration, LocalResult, NaiveDate};
use drasi_query_ast::ast;

#[derive(Debug)]
pub struct Between {}

#[async_trait]
impl ScalarFunction for Between {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 2 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match (&args[0], &args[1]) {
            (VariableValue::Date(start), VariableValue::Date(end)) => {
                let duration = end.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::Date(_start), VariableValue::LocalTime(end)) => {
                let start_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
                let duration = end.signed_duration_since(start_time);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::Date(start), VariableValue::LocalDateTime(end)) => {
                let start_datetime = match start.and_hms_opt(0, 0, 0) {
                    Some(start_time) => start_time,
                    // INVARIANT: midnight and 2020-01-01 are always valid, and the unmatched
                    // arm is excluded by the checks above it.
                    #[allow(clippy::unreachable)]
                    None => unreachable!(),
                };
                let duration = end.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::Date(_start), VariableValue::ZonedTime(end)) => {
                let start_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
                let end_time = end.time();
                let duration = end_time.signed_duration_since(start_time);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::Date(start), VariableValue::ZonedDateTime(end)) => {
                let start_time = match start.and_hms_opt(0, 0, 0) {
                    Some(start_time) => start_time,
                    // INVARIANT: midnight and 2020-01-01 are always valid, and the unmatched
                    // arm is excluded by the checks above it.
                    #[allow(clippy::unreachable)]
                    None => unreachable!(),
                };
                let start_datetime = match start_time.and_local_timezone(*end.datetime().offset()) {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let end_datetime = end.datetime().fixed_offset();
                let duration = end_datetime.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalTime(start), VariableValue::LocalTime(end)) => {
                let duration = end.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalTime(start), VariableValue::Date(_end)) => {
                let end_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
                let duration = end_time.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalTime(start), VariableValue::LocalDateTime(end)) => {
                let end_date = end.date();
                let start_datetime = end_date.and_time(*start);
                let duration = end.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalTime(start), VariableValue::ZonedTime(end)) => {
                let end_time = end.time();
                let duration = end_time.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalTime(start), VariableValue::ZonedDateTime(end)) => {
                let end_datetime = end.datetime();
                let start_datetime = match end_datetime
                    .date_naive()
                    .and_time(*start)
                    .and_local_timezone(*end_datetime.offset())
                {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let duration = end_datetime.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedTime(start), VariableValue::ZonedTime(end)) => {
                let dummy_date = match NaiveDate::from_ymd_opt(2020, 1, 1) {
                    Some(date) => date,
                    // INVARIANT: midnight and 2020-01-01 are always valid, and the unmatched
                    // arm is excluded by the checks above it.
                    #[allow(clippy::unreachable)]
                    None => unreachable!(),
                };
                let start_datetime = match dummy_date
                    .and_time(*start.time())
                    .and_local_timezone(*start.offset())
                {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
                };
                let end_datetime = match dummy_date
                    .and_time(*end.time())
                    .and_local_timezone(*end.offset())
                {
                    LocalResult::Single(end_datetime) => end_datetime,
                    _ => return Err(FunctionError::invalid_argument(&expression.name, 1)),
                };

                let start_time = start_datetime.fixed_offset();
                let end_time = end_datetime.fixed_offset();
                let duration = end_time.signed_duration_since(start_time);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedTime(start), VariableValue::Date(_end)) => {
                let end_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
                let start_time = start.time();

                let duration = end_time.signed_duration_since(*start_time);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedTime(start), VariableValue::LocalTime(end)) => {
                let start_time = start.time();

                let duration = end.signed_duration_since(*start_time);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedTime(start), VariableValue::LocalDateTime(end)) => {
                let start_offset = start.offset();
                let end_datetime = match end
                    .date()
                    .and_time(end.time())
                    .and_local_timezone(*start_offset)
                {
                    LocalResult::Single(end_datetime) => end_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let start_datetime = match end
                    .date()
                    .and_time(*start.time())
                    .and_local_timezone(*start_offset)
                {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };

                let duration = end_datetime.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedTime(start), VariableValue::ZonedDateTime(end)) => {
                let start_date = end.datetime().date_naive();

                let start_datetime = match start_date
                    .and_time(*start.time())
                    .and_local_timezone(*start.offset())
                {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };

                let fixed_start_datetime = start_datetime.fixed_offset();
                let fixed_end_datetime = end.datetime().fixed_offset();
                let duration = fixed_end_datetime.signed_duration_since(fixed_start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalDateTime(start), VariableValue::LocalDateTime(end)) => {
                let duration = end.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalDateTime(start), VariableValue::Date(end)) => {
                let end_datetime = match end.and_hms_opt(0, 0, 0) {
                    Some(end_time) => end_time,
                    // INVARIANT: midnight and 2020-01-01 are always valid, and the unmatched
                    // arm is excluded by the checks above it.
                    #[allow(clippy::unreachable)]
                    None => unreachable!(),
                };
                let duration = end_datetime.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalDateTime(start), VariableValue::LocalTime(end)) => {
                let end_date = start.date();
                let end_datetime = end_date.and_time(*end);
                let duration = end_datetime.signed_duration_since(*start);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalDateTime(start), VariableValue::ZonedTime(end)) => {
                let offset = end.offset();
                let end_datetime = match start
                    .date()
                    .and_time(*end.time())
                    .and_local_timezone(*offset)
                {
                    LocalResult::Single(end_datetime) => end_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let start_datetime = match start.and_local_timezone(*offset) {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };

                let duration = end_datetime.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::LocalDateTime(start), VariableValue::ZonedDateTime(end)) => {
                let start_offset = end.datetime().offset();
                let start_datetime = match start.and_local_timezone(*start_offset) {
                    LocalResult::Single(start_datetime) => start_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };

                let duration = end.datetime().signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::ZonedDateTime(end)) => {
                let duration = end.datetime().signed_duration_since(start.datetime());
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::Date(end)) => {
                let start_datetime = start.datetime();
                let end_datetime = match end.and_hms_opt(0, 0, 0) {
                    Some(end_datetime) => {
                        match end_datetime.and_local_timezone(*start_datetime.offset()) {
                            LocalResult::Single(end_datetime) => end_datetime,
                            _ => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR
                                        .to_string(),
                                ))
                            }
                        }
                    }
                    // INVARIANT: midnight and 2020-01-01 are always valid, and the unmatched
                    // arm is excluded by the checks above it.
                    #[allow(clippy::unreachable)]
                    None => unreachable!(),
                };
                let duration = end_datetime.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::LocalTime(end)) => {
                let start_datetime = start.datetime();
                let end_datetime = match start_datetime
                    .date_naive()
                    .and_time(*end)
                    .and_local_timezone(*start_datetime.offset())
                {
                    LocalResult::Single(end_datetime) => end_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };
                let duration = end_datetime.signed_duration_since(start_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::ZonedTime(end)) => {
                let end_date = start.datetime().date_naive();

                let end_datetime = match end_date
                    .and_time(*end.time())
                    .and_local_timezone(*end.offset())
                {
                    LocalResult::Single(end_datetime) => end_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };

                let fixed_end_datetime = end_datetime.fixed_offset();
                let fixed_start_datetime = start.datetime().fixed_offset();
                let duration = fixed_start_datetime.signed_duration_since(fixed_end_datetime);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::LocalDateTime(end)) => {
                let start_offset = start.datetime().offset();
                let end_datetime = match end.and_local_timezone(*start_offset) {
                    LocalResult::Single(end_datetime) => end_datetime,
                    _ => {
                        return Err(FunctionError::invalid_format(
                            &expression.name,
                            temporal_constants::INVALID_LOCAL_DATETIME_FORMAT_ERROR.to_string(),
                        ))
                    }
                };

                let duration = end_datetime.signed_duration_since(*start.datetime());
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::from(duration),
                    0,
                    0,
                )))
            }
            (VariableValue::Null, _) | (_, VariableValue::Null) => Ok(VariableValue::Null),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}
