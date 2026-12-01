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

use std::{fmt::Debug, sync::Arc};

use async_trait::async_trait;
use chrono::{offset::LocalResult, DateTime, Duration as ChronoDuration, FixedOffset};
use drasi_query_ast::ast;

use super::{super::AggregatingFunction, lazy_sorted_set::LazySortedSet, Accumulator};
use crate::{
    evaluation::{
        temporal_constants,
        variable_value::{
            duration::Duration, float::Float, zoned_datetime::ZonedDateTime, zoned_time::ZonedTime,
            VariableValue,
        },
        ExpressionEvaluationContext, FunctionError, FunctionEvaluationError,
    },
    interface::LazySortedSetStore,
};

/// The shared `min`/`max` accumulator.
///
/// Values are kept in a [`LazySortedSet`] as `f64` keys, whose head is the
/// smallest key. `min` stores each value as is; `max` stores it negated
/// (`sign` is -1), so the head is always the wanted extreme.
struct Extremum {
    name: &'static str,
    sign: f64,
}

impl Extremum {
    fn error(&self, error: FunctionEvaluationError) -> FunctionError {
        FunctionError {
            function_name: self.name.to_string(),
            error,
        }
    }

    fn sorted_set<'a>(
        &self,
        args: &[VariableValue],
        accumulator: &'a Accumulator,
    ) -> Result<&'a LazySortedSet, FunctionError> {
        if args.len() != 1 {
            return Err(self.error(FunctionEvaluationError::InvalidArgumentCount));
        }
        match accumulator {
            Accumulator::LazySortedSet(accumulator) => Ok(accumulator),
            _ => Err(self.error(FunctionEvaluationError::CorruptData)),
        }
    }

    fn sorted_set_mut<'a>(
        &self,
        args: &[VariableValue],
        accumulator: &'a mut Accumulator,
    ) -> Result<&'a mut LazySortedSet, FunctionError> {
        if args.len() != 1 {
            return Err(self.error(FunctionEvaluationError::InvalidArgumentCount));
        }
        match accumulator {
            Accumulator::LazySortedSet(accumulator) => Ok(accumulator),
            _ => Err(self.error(FunctionEvaluationError::CorruptData)),
        }
    }

    /// The epoch date at the time and offset of `time`.
    fn on_epoch_date(&self, time: &ZonedTime) -> Result<DateTime<FixedOffset>, FunctionError> {
        match temporal_constants::EPOCH_NAIVE_DATE
            .and_time(*time.time())
            .and_local_timezone(*time.offset())
        {
            LocalResult::Single(dt) => Ok(dt),
            _ => Err(self.error(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR.to_string(),
            })),
        }
    }

    /// The numeric position of `value` in the sorted set, before the sign.
    fn encode(&self, value: &VariableValue) -> Result<f64, FunctionError> {
        Ok(match value {
            VariableValue::Float(n) => n
                .as_f64()
                .ok_or_else(|| self.error(FunctionEvaluationError::OverflowError))?,
            VariableValue::Integer(n) => n
                .as_i64()
                .ok_or_else(|| self.error(FunctionEvaluationError::OverflowError))?
                as f64,
            VariableValue::ZonedDateTime(zdt) => zdt.datetime().timestamp_millis() as f64,
            VariableValue::Duration(d) => d.duration().num_milliseconds() as f64,
            VariableValue::Date(d) => d
                .signed_duration_since(*temporal_constants::EPOCH_NAIVE_DATE)
                .num_days() as f64,
            VariableValue::LocalTime(t) => t
                .signed_duration_since(*temporal_constants::MIDNIGHT_NAIVE_TIME)
                .num_milliseconds() as f64,
            VariableValue::LocalDateTime(dt) => dt.and_utc().timestamp_millis() as f64,
            VariableValue::ZonedTime(t) => self.on_epoch_date(t)?.timestamp_millis() as f64,
            _ => return Err(self.error(FunctionEvaluationError::InvalidArgument(0))),
        })
    }

    /// Turns the extreme `value` back into a value of the same type as `like`.
    ///
    /// A snapshot returns integers as integers and reads zoned times from
    /// midnight UTC; a change (apply or revert) returns integers as floats and
    /// reads zoned times from the changed value's own time.
    fn decode(
        &self,
        like: &VariableValue,
        value: f64,
        snapshot: bool,
    ) -> Result<VariableValue, FunctionError> {
        Ok(match like {
            VariableValue::Integer(_) if snapshot => VariableValue::Integer((value as i64).into()),
            VariableValue::Float(_) | VariableValue::Integer(_) => VariableValue::Float(
                Float::from_f64(value)
                    .ok_or_else(|| self.error(FunctionEvaluationError::OverflowError))?,
            ),
            VariableValue::ZonedDateTime(_) => {
                VariableValue::ZonedDateTime(ZonedDateTime::from_epoch_millis(value as i64))
            }
            VariableValue::Duration(_) => VariableValue::Duration(Duration::new(
                ChronoDuration::milliseconds(value as i64),
                0,
                0,
            )),
            VariableValue::Date(_) => VariableValue::Date(
                *temporal_constants::EPOCH_NAIVE_DATE + ChronoDuration::days(value as i64),
            ),
            VariableValue::LocalTime(_) => VariableValue::LocalTime(
                *temporal_constants::MIDNIGHT_NAIVE_TIME
                    + ChronoDuration::milliseconds(value as i64),
            ),
            VariableValue::LocalDateTime(_) => VariableValue::LocalDateTime(
                DateTime::from_timestamp_millis(value as i64)
                    .unwrap_or_default()
                    .naive_local(),
            ),
            VariableValue::ZonedTime(t) => {
                let base = if snapshot {
                    self.on_epoch_date(&ZonedTime::new(
                        *temporal_constants::MIDNIGHT_NAIVE_TIME,
                        *temporal_constants::UTC_FIXED_OFFSET,
                    ))?
                } else {
                    self.on_epoch_date(t)?
                };
                VariableValue::ZonedTime(ZonedTime::new(
                    (base + ChronoDuration::milliseconds(value as i64)).time(),
                    *temporal_constants::UTC_FIXED_OFFSET,
                ))
            }
            VariableValue::Null => VariableValue::Null,
            _ => return Err(self.error(FunctionEvaluationError::InvalidArgument(0))),
        })
    }

    async fn head(&self, accumulator: &LazySortedSet) -> Result<Option<f64>, FunctionError> {
        match accumulator.get_head().await {
            Ok(head) => Ok(head.map(|head| self.sign * head)),
            Err(e) => Err(self.error(FunctionEvaluationError::IndexError(e))),
        }
    }

    async fn change(
        &self,
        args: Vec<VariableValue>,
        accumulator: &mut Accumulator,
        revert: bool,
    ) -> Result<VariableValue, FunctionError> {
        let accumulator = self.sorted_set_mut(&args, accumulator)?;
        let arg = &args[0];
        if let VariableValue::Null = arg {
            return Ok(VariableValue::Null);
        }
        let value = self.sign * self.encode(arg)?;
        if revert {
            accumulator.remove(value).await;
        } else {
            accumulator.insert(value).await;
        }
        match self.head(accumulator).await? {
            Some(head) => self.decode(arg, head, false),
            None => Ok(VariableValue::Null),
        }
    }

    async fn snapshot(
        &self,
        args: Vec<VariableValue>,
        accumulator: &Accumulator,
    ) -> Result<VariableValue, FunctionError> {
        let accumulator = self.sorted_set(&args, accumulator)?;
        match self.head(accumulator).await? {
            Some(head) => self.decode(&args[0], head, true),
            None => Ok(VariableValue::Null),
        }
    }
}

macro_rules! extremum_function {
    ($(#[$meta:meta])* $ty:ident, $name:literal, $sign:literal) => {
        $(#[$meta])*
        #[derive(Clone)]
        pub struct $ty {}

        impl $ty {
            const EXTREMUM: Extremum = Extremum {
                name: $name,
                sign: $sign,
            };
        }

        #[async_trait]
        impl AggregatingFunction for $ty {
            fn initialize_accumulator(
                &self,
                _context: &ExpressionEvaluationContext,
                expression: &ast::FunctionExpression,
                grouping_keys: &Vec<VariableValue>,
                index: Arc<dyn LazySortedSetStore>,
            ) -> Accumulator {
                Accumulator::LazySortedSet(LazySortedSet::new(
                    expression.position_in_query,
                    grouping_keys,
                    index,
                ))
            }

            fn accumulator_is_lazy(&self) -> bool {
                true
            }

            async fn apply(
                &self,
                _context: &ExpressionEvaluationContext,
                args: Vec<VariableValue>,
                accumulator: &mut Accumulator,
            ) -> Result<VariableValue, FunctionError> {
                Self::EXTREMUM.change(args, accumulator, false).await
            }

            async fn revert(
                &self,
                _context: &ExpressionEvaluationContext,
                args: Vec<VariableValue>,
                accumulator: &mut Accumulator,
            ) -> Result<VariableValue, FunctionError> {
                Self::EXTREMUM.change(args, accumulator, true).await
            }

            async fn snapshot(
                &self,
                _context: &ExpressionEvaluationContext,
                args: Vec<VariableValue>,
                accumulator: &Accumulator,
            ) -> Result<VariableValue, FunctionError> {
                Self::EXTREMUM.snapshot(args, accumulator).await
            }
        }

        impl Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, $name)
            }
        }
    };
}

extremum_function!(
    /// The `min` aggregating function.
    Min,
    "Min",
    1.0
);
extremum_function!(
    /// The `max` aggregating function.
    Max,
    "Max",
    -1.0
);
