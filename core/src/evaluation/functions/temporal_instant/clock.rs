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

//! The clock functions (`transaction`, `statement`, `realtime`) of the temporal types.

use super::*;

pub enum Clock {
    RealTime,
    Statement,
    Transaction,
}

pub enum ClockResult {
    Date,
    LocalTime,
    LocalDateTime,
    ZonedTime,
    ZonedDateTime,
}

pub struct ClockFunction {
    clock: Clock,
    result: ClockResult,
}

impl ClockFunction {
    pub fn new(clock: Clock, result: ClockResult) -> Self {
        Self { clock, result }
    }
}

#[async_trait]
impl ScalarFunction for ClockFunction {
    async fn call(
        &self,
        context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        let timestamp = match self.clock {
            Clock::RealTime => context.realtime(),
            Clock::Statement => context.realtime(),
            Clock::Transaction => context.transaction_time(),
        };

        if args.is_empty() {
            let zdt = ZonedDateTime::from_epoch_millis(timestamp as i64)
                .ok_or_else(|| FunctionError::overflow(&expression.name))?;
            return Ok(match self.result {
                ClockResult::Date => VariableValue::Date(zdt.datetime().date_naive()),
                ClockResult::LocalTime => VariableValue::LocalTime(zdt.datetime().time()),
                ClockResult::LocalDateTime => {
                    VariableValue::LocalDateTime(zdt.datetime().naive_utc())
                }
                ClockResult::ZonedTime => VariableValue::ZonedTime(ZonedTime::new(
                    zdt.datetime().time(),
                    *temporal_constants::UTC_FIXED_OFFSET,
                )),
                ClockResult::ZonedDateTime => VariableValue::ZonedDateTime(zdt),
            });
        } else {
            let timezone_string = match &args[0] {
                VariableValue::String(s) => s.as_str(),
                _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
            };
            let tz = match handle_iana_timezone(timezone_string) {
                Some(tz) => tz,
                None => return Err(FunctionError::invalid_argument(&expression.name, 0)),
            };
            let date_time = match tz.timestamp_millis_opt(timestamp as i64) {
                LocalResult::Single(dt) => dt.fixed_offset(),
                _ => return Err(FunctionError::invalid_argument(&expression.name, 0)),
            };

            return Ok(match self.result {
                ClockResult::Date => VariableValue::Date(date_time.date_naive()),
                ClockResult::LocalTime => VariableValue::LocalTime(date_time.time()),
                ClockResult::LocalDateTime => VariableValue::LocalDateTime(date_time.naive_utc()),
                ClockResult::ZonedTime => {
                    VariableValue::ZonedTime(ZonedTime::new(date_time.time(), *date_time.offset()))
                }
                ClockResult::ZonedDateTime => VariableValue::ZonedDateTime(ZonedDateTime::new(
                    date_time,
                    Some(timezone_string.to_string()),
                )),
            });
        }
    }
}
