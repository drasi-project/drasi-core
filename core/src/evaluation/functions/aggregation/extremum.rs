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

use super::{
    super::{checked_float, AggregatingFunction},
    lazy_sorted_set::LazySortedSet,
    Accumulator,
};
use crate::{
    evaluation::{
        temporal_constants,
        variable_value::{
            duration::Duration, zoned_datetime::ZonedDateTime, zoned_time::ZonedTime, VariableValue,
        },
        ExpressionEvaluationContext, FunctionError, FunctionEvaluationError,
    },
    interface::{IndexError, LazySortedSetStore},
};

/// The shared `min`/`max` accumulator.
///
/// Values are kept in a [`LazySortedSet`] as `f64` keys, whose head is the
/// smallest key. `min` stores each value as is; `max` stores it negated
/// (`sign` is -1), so the head is always the wanted extreme. The set's tags
/// count the kinds of the values (see [`Extremum::kind_tag`]), so a null
/// argument, which changes nothing, still gets the extreme as a value of its
/// group's kind.
struct Extremum {
    name: &'static str,
    sign: f64,
}

impl Extremum {
    fn sorted_set<'a>(
        &self,
        args: &[VariableValue],
        accumulator: &'a Accumulator,
    ) -> Result<&'a LazySortedSet, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count(self.name));
        }
        match accumulator {
            Accumulator::LazySortedSet(accumulator) => Ok(accumulator),
            _ => Err(FunctionError::corrupt_data(self.name)),
        }
    }

    fn sorted_set_mut<'a>(
        &self,
        args: &[VariableValue],
        accumulator: &'a mut Accumulator,
    ) -> Result<&'a mut LazySortedSet, FunctionError> {
        if args.len() != 1 {
            return Err(FunctionError::invalid_argument_count(self.name));
        }
        match accumulator {
            Accumulator::LazySortedSet(accumulator) => Ok(accumulator),
            _ => Err(FunctionError::corrupt_data(self.name)),
        }
    }

    /// The epoch date at the time and offset of `time`.
    fn on_epoch_date(&self, time: &ZonedTime) -> Result<DateTime<FixedOffset>, FunctionError> {
        match temporal_constants::EPOCH_NAIVE_DATE
            .and_time(*time.time())
            .and_local_timezone(*time.offset())
        {
            LocalResult::Single(dt) => Ok(dt),
            _ => Err(FunctionError::invalid_format(
                self.name,
                temporal_constants::INVALID_ZONED_TIME_FORMAT_ERROR,
            )),
        }
    }

    /// The tag of the kind of `value`, or `None` for a kind `min` and `max`
    /// do not order. When a group holds several kinds its extreme is decoded
    /// as the smallest tag's kind: a float sorts before an integer, so the
    /// extreme of a group of both is not cut to an integer.
    fn kind_tag(value: &VariableValue) -> Option<f64> {
        Some(match value {
            VariableValue::Float(_) => 0.0,
            VariableValue::Integer(_) => 1.0,
            VariableValue::ZonedDateTime(_) => 2.0,
            VariableValue::Duration(_) => 3.0,
            VariableValue::Date(_) => 4.0,
            VariableValue::LocalTime(_) => 5.0,
            VariableValue::LocalDateTime(_) => 6.0,
            VariableValue::ZonedTime(_) => 7.0,
            _ => return None,
        })
    }

    /// A value of the kind `tag` names, to decode an extreme as; `None` for a
    /// tag [`Extremum::kind_tag`] does not give.
    fn kind_sample(tag: f64) -> Option<VariableValue> {
        Some(match tag as i64 {
            0 => VariableValue::Float(Default::default()),
            1 => VariableValue::Integer(0.into()),
            2 => VariableValue::ZonedDateTime(ZonedDateTime::from_epoch_millis(0)?),
            3 => VariableValue::Duration(Duration::new(ChronoDuration::zero(), 0, 0)),
            4 => VariableValue::Date(*temporal_constants::EPOCH_NAIVE_DATE),
            5 => VariableValue::LocalTime(*temporal_constants::MIDNIGHT_NAIVE_TIME),
            6 => VariableValue::LocalDateTime(*temporal_constants::EPOCH_MIDNIGHT_NAIVE_DATETIME),
            7 => VariableValue::ZonedTime(ZonedTime::new(
                *temporal_constants::MIDNIGHT_NAIVE_TIME,
                *temporal_constants::UTC_FIXED_OFFSET,
            )),
            _ => return None,
        })
    }

    /// The numeric position of `value` in the sorted set, before the sign.
    fn encode(&self, value: &VariableValue) -> Result<f64, FunctionError> {
        Ok(match value {
            VariableValue::Float(n) => n
                .as_f64()
                .ok_or_else(|| FunctionError::overflow(self.name))?,
            VariableValue::Integer(n) => {
                n.as_i64()
                    .ok_or_else(|| FunctionError::overflow(self.name))? as f64
            }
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
            _ => return Err(FunctionError::invalid_argument(self.name, 0)),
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
            VariableValue::Float(_) | VariableValue::Integer(_) => {
                VariableValue::Float(checked_float(self.name, value)?)
            }
            VariableValue::ZonedDateTime(_) => VariableValue::ZonedDateTime(
                ZonedDateTime::from_epoch_millis(value as i64)
                    .ok_or_else(|| FunctionError::overflow(self.name))?,
            ),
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
            _ => return Err(FunctionError::invalid_argument(self.name, 0)),
        })
    }

    fn index_error(&self, error: IndexError) -> FunctionError {
        FunctionError::new(self.name, FunctionEvaluationError::IndexError(error))
    }

    /// The extreme of the set. Adding zero turns `-0.0` into `0.0`: a store may
    /// keep either zero, as they are one value, and `max` negates it.
    async fn head(&self, accumulator: &LazySortedSet) -> Result<Option<f64>, FunctionError> {
        match accumulator.head().await {
            Ok(head) => Ok(head.map(|head| self.sign * head + 0.0)),
            Err(e) => Err(self.index_error(e)),
        }
    }

    /// The group's extreme as a value of the group's kind, or null for an
    /// empty group: the result for a null argument.
    async fn current(
        &self,
        accumulator: &LazySortedSet,
        snapshot: bool,
    ) -> Result<VariableValue, FunctionError> {
        let Some(head) = self.head(accumulator).await? else {
            return Ok(VariableValue::Null);
        };
        let tag = accumulator
            .first_tag()
            .await
            .map_err(|e| self.index_error(e))?;
        let like = tag
            .and_then(Self::kind_sample)
            .ok_or_else(|| FunctionError::corrupt_data(self.name))?;
        self.decode(&like, head, snapshot)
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
            return self.current(accumulator, false).await;
        }
        let kind =
            Self::kind_tag(arg).ok_or_else(|| FunctionError::invalid_argument(self.name, 0))?;
        let value = self.sign * self.encode(arg)?;
        if revert {
            accumulator.remove(value).await
        } else {
            accumulator.insert(value).await
        }
        .map_err(|e| self.index_error(e))?;
        accumulator.change_tag(kind, if revert { -1 } else { 1 });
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
        if let VariableValue::Null = &args[0] {
            return self.current(accumulator, true).await;
        }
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

#[cfg(test)]
mod tests;
