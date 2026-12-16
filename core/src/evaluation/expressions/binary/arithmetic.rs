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

//! Arithmetic operators (`+`, `-`, `*`, `/`, `%`, `^`) over evaluated operands,
//! including string concatenation and temporal plus/minus duration.

use crate::evaluation::variable_value::float::Float;
use crate::evaluation::variable_value::integer::Integer;
use crate::evaluation::variable_value::zoned_datetime::ZonedDateTime;
use crate::evaluation::variable_value::zoned_time::ZonedTime;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::EvaluationError;

/// Applies a checked `i64` operation to two integers. An operand outside the
/// `i64` range, or a result that overflows it, is an `OverflowError`.
fn checked_integer(
    n1: &Integer,
    n2: &Integer,
    operation: impl FnOnce(i64, i64) -> Option<i64>,
) -> Result<VariableValue, EvaluationError> {
    let m1 = n1.as_i64().ok_or(EvaluationError::OverflowError)?;
    let m2 = n2.as_i64().ok_or(EvaluationError::OverflowError)?;
    operation(m1, m2)
        .map(|result| VariableValue::Integer(Integer::from(result)))
        .ok_or(EvaluationError::OverflowError)
}

pub(super) fn add(n1: VariableValue, n2: VariableValue) -> Result<VariableValue, EvaluationError> {
    Ok(match (n1, n2) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => {
            checked_integer(&n1, &n2, i64::checked_add)?
        }
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Float(Float::from(
            n1.as_f64().unwrap_or_default() + n2.as_f64().unwrap_or_default(),
        )),
        (VariableValue::Float(n1), VariableValue::Integer(n2)) => VariableValue::Float(
            Float::from(n1.as_f64().unwrap_or_default() + n2.as_i64().unwrap_or_default() as f64),
        ),
        (VariableValue::Integer(n1), VariableValue::Float(n2)) => VariableValue::Float(
            Float::from(n1.as_i64().unwrap_or_default() as f64 + n2.as_f64().unwrap_or_default()),
        ),
        (VariableValue::Integer(n1), VariableValue::String(s2)) => {
            VariableValue::String(n1.to_string() + &s2)
        }
        (VariableValue::Float(n1), VariableValue::String(s2)) => {
            VariableValue::String(n1.to_string() + &s2)
        }
        (VariableValue::String(s1), VariableValue::Bool(b2)) => {
            VariableValue::String(s1 + &b2.to_string())
        }
        (VariableValue::String(s1), VariableValue::Integer(n2)) => {
            VariableValue::String(s1 + &n2.to_string())
        }
        (VariableValue::String(s1), VariableValue::Float(n2)) => {
            VariableValue::String(s1 + &n2.to_string())
        }
        (VariableValue::String(s1), VariableValue::String(s2)) => VariableValue::String(s1 + &s2),
        (VariableValue::Date(date), VariableValue::Duration(duration)) => date
            .checked_add_signed(*duration.duration())
            .map_or(VariableValue::Null, |new_date| {
                VariableValue::Date(new_date)
            }),
        (VariableValue::LocalTime(time), VariableValue::Duration(duration)) => {
            let new_time = time + *duration.duration();
            VariableValue::LocalTime(new_time)
        }
        (VariableValue::LocalDateTime(dt), VariableValue::Duration(duration)) => dt
            .checked_add_signed(*duration.duration())
            .map_or(VariableValue::Null, |new_dt| {
                VariableValue::LocalDateTime(new_dt)
            }),
        (VariableValue::ZonedTime(time), VariableValue::Duration(duration)) => {
            let new_time = *time.time() + *duration.duration();
            VariableValue::ZonedTime(ZonedTime::new(new_time, *time.offset()))
        }
        (VariableValue::ZonedDateTime(zdt), VariableValue::Duration(d)) => zdt
            .datetime()
            .checked_add_signed(*d.duration())
            .map_or(VariableValue::Null, |new_zdt| {
                VariableValue::ZonedDateTime(ZonedDateTime::new(
                    new_zdt,
                    zdt.timezone_name().clone(),
                ))
            }),
        (VariableValue::Duration(duration1), VariableValue::Duration(duration2)) => {
            VariableValue::Duration(
                duration1
                    .checked_add(&duration2)
                    .ok_or(EvaluationError::OverflowError)?,
            )
        }
        _ => VariableValue::Null,
    })
}

pub(super) fn subtract(
    n1: VariableValue,
    n2: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(match (n1, n2) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => {
            checked_integer(&n1, &n2, i64::checked_sub)?
        }
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Float(Float::from(
            n1.as_f64().unwrap_or_default() - n2.as_f64().unwrap_or_default(),
        )),
        (VariableValue::Float(n1), VariableValue::Integer(n2)) => VariableValue::Float(
            Float::from(n1.as_f64().unwrap_or_default() - n2.as_i64().unwrap_or_default() as f64),
        ),
        (VariableValue::Integer(n1), VariableValue::Float(n2)) => VariableValue::Float(
            Float::from(n1.as_i64().unwrap_or_default() as f64 - n2.as_f64().unwrap_or_default()),
        ),
        (VariableValue::Date(date), VariableValue::Duration(duration)) => date
            .checked_sub_signed(*duration.duration())
            .map_or(VariableValue::Null, |new_date| {
                VariableValue::Date(new_date)
            }),
        (VariableValue::LocalTime(time), VariableValue::Duration(duration)) => {
            let new_time = time - *duration.duration();
            VariableValue::LocalTime(new_time)
        }
        (VariableValue::LocalDateTime(dt), VariableValue::Duration(duration)) => dt
            .checked_sub_signed(*duration.duration())
            .map_or(VariableValue::Null, |new_dt| {
                VariableValue::LocalDateTime(new_dt)
            }),
        (VariableValue::ZonedTime(time), VariableValue::Duration(duration)) => {
            let new_time = *time.time() - *duration.duration();
            VariableValue::ZonedTime(ZonedTime::new(new_time, *time.offset()))
        }
        (VariableValue::ZonedDateTime(zdt), VariableValue::Duration(d)) => zdt
            .datetime()
            .checked_sub_signed(*d.duration())
            .map_or(VariableValue::Null, |new_zdt| {
                VariableValue::ZonedDateTime(ZonedDateTime::new(
                    new_zdt,
                    zdt.timezone_name().clone(),
                ))
            }),
        (VariableValue::Duration(duration1), VariableValue::Duration(duration2)) => {
            VariableValue::Duration(
                duration1
                    .checked_sub(&duration2)
                    .ok_or(EvaluationError::OverflowError)?,
            )
        }
        _ => VariableValue::Null,
    })
}

pub(super) fn multiply(
    n1: VariableValue,
    n2: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(match (n1, n2) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => {
            checked_integer(&n1, &n2, i64::checked_mul)?
        }
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Float(Float::from(
            n1.as_f64().unwrap_or_default() * n2.as_f64().unwrap_or_default(),
        )),
        (VariableValue::Float(n1), VariableValue::Integer(n2)) => VariableValue::Float(
            Float::from(n1.as_f64().unwrap_or_default() * n2.as_i64().unwrap_or_default() as f64),
        ),
        (VariableValue::Integer(n1), VariableValue::Float(n2)) => VariableValue::Float(
            Float::from(n1.as_i64().unwrap_or_default() as f64 * n2.as_f64().unwrap_or_default()),
        ),
        _ => VariableValue::Null,
    })
}

pub(super) fn divide(
    n1: VariableValue,
    n2: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let result = match (n1, n2) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => {
            let m1 = n1.as_i64().ok_or(EvaluationError::OverflowError)?;
            let m2 = n2.as_i64().ok_or(EvaluationError::OverflowError)?;
            if m2 == 0 {
                return Err(EvaluationError::DivideByZero);
            } else {
                VariableValue::Float(Float::from(m1 as f64 / m2 as f64))
            }
        }
        (VariableValue::Float(n1), VariableValue::Float(n2)) => {
            let m1 = n1.as_f64().ok_or(EvaluationError::OverflowError)?;
            let m2 = n2.as_f64().ok_or(EvaluationError::OverflowError)?;
            if m2 == 0.0 {
                return Err(EvaluationError::DivideByZero);
            } else {
                VariableValue::Float(Float::from(m1 / m2))
            }
        }
        (VariableValue::Float(n1), VariableValue::Integer(n2)) => {
            let m1 = n1.as_f64().ok_or(EvaluationError::OverflowError)?;
            let m2 = n2.as_i64().ok_or(EvaluationError::OverflowError)?;
            if m2 == 0 {
                return Err(EvaluationError::DivideByZero);
            } else {
                VariableValue::Float(Float::from(m1 / m2 as f64))
            }
        }
        (VariableValue::Integer(n1), VariableValue::Float(n2)) => {
            let m1 = n1.as_i64().ok_or(EvaluationError::OverflowError)?;
            let m2 = n2.as_f64().ok_or(EvaluationError::OverflowError)?;
            if m2 == 0.0 {
                return Err(EvaluationError::DivideByZero);
            } else {
                VariableValue::Float(Float::from(m1 as f64 / m2))
            }
        }
        _ => VariableValue::Null,
    };
    Ok(result)
}

pub(super) fn modulo(
    n1: VariableValue,
    n2: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(match (n1, n2) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => {
            if n2.as_i64() == Some(0) {
                return Err(EvaluationError::DivideByZero);
            }
            // The divisor is not zero, so only `i64::MIN % -1` wraps, and its remainder is 0.
            checked_integer(&n1, &n2, |dividend, divisor| {
                Some(dividend.wrapping_rem(divisor))
            })?
        }
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Float(Float::from(
            n1.as_f64().unwrap_or_default() % n2.as_f64().unwrap_or_default(),
        )),
        (VariableValue::Float(n1), VariableValue::Integer(n2)) => VariableValue::Float(
            Float::from(n1.as_f64().unwrap_or_default() % n2.as_i64().unwrap_or_default() as f64),
        ),
        (VariableValue::Integer(n1), VariableValue::Float(n2)) => VariableValue::Float(
            Float::from(n1.as_i64().unwrap_or_default() as f64 % n2.as_f64().unwrap_or_default()),
        ),
        _ => VariableValue::Null,
    })
}

pub(super) fn exponent(
    n1: VariableValue,
    n2: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let result = match (n1, n2) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => {
            checked_integer(&n1, &n2, |base, exponent| {
                base.checked_pow(u32::try_from(exponent).ok()?)
            })?
        }
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Float(Float::from(
            n1.as_f64()
                .unwrap_or_default()
                .powf(n2.as_f64().unwrap_or_default()),
        )),
        (VariableValue::Float(n1), VariableValue::Integer(n2)) => {
            VariableValue::Float(Float::from(
                n1.as_f64()
                    .unwrap_or_default()
                    .powf(n2.as_i64().unwrap_or_default() as f64),
            ))
        }
        (VariableValue::Integer(n1), VariableValue::Float(n2)) => {
            VariableValue::Float(Float::from(
                (n1.as_i64().unwrap_or_default() as f64).powf(n2.as_f64().unwrap_or_default()),
            ))
        }
        _ => VariableValue::Null,
    };
    Ok(result)
}
