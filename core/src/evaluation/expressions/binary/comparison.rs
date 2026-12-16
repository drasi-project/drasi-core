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

//! Equality and ordering operators (`=`, `<>`, `<`, `<=`, `>`, `>=`) over
//! evaluated operands, including the numeric and temporal cross-type rules.

use std::cmp::Ordering;

use chrono::{DateTime, FixedOffset, NaiveDateTime};

use crate::evaluation::temporal_constants::{self, MIDNIGHT_NAIVE_TIME};
use crate::evaluation::variable_value::{duration::Duration, VariableValue};
use crate::evaluation::EvaluationError;

pub(super) fn equal(left: VariableValue, right: VariableValue) -> VariableValue {
    match (left, right) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => VariableValue::Bool(n1 == n2),
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Bool(n1 == n2),
        (VariableValue::Integer(integer), VariableValue::Float(float))
        | (VariableValue::Float(float), VariableValue::Integer(integer)) => {
            VariableValue::Bool(float == integer)
        }
        (VariableValue::String(s1), VariableValue::String(s2)) => VariableValue::Bool(s1 == s2),
        (VariableValue::Bool(b1), VariableValue::Bool(b2)) => VariableValue::Bool(b1 == b2),
        (VariableValue::Null, VariableValue::Null) => VariableValue::Bool(true),
        (VariableValue::List(a1), VariableValue::List(a2)) => VariableValue::Bool(a1 == a2),
        (VariableValue::Object(a1), VariableValue::Object(a2)) => VariableValue::Bool(a1 == a2),
        (VariableValue::ElementReference(e1), VariableValue::ElementReference(e2)) => {
            VariableValue::Bool(e1 == e2)
        }
        // Two nodes or relations are equal when they are the same element.
        (VariableValue::Element(e1), VariableValue::Element(e2)) => {
            VariableValue::Bool(e1.reference() == e2.reference())
        }
        (VariableValue::Date(date1), VariableValue::Date(date2)) => {
            VariableValue::Bool(date1 == date2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalTime(time2)) => {
            VariableValue::Bool(time1 == time2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(dt1 == dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedTime(time2)) => {
            VariableValue::Bool(time1 == time2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(zdt1 == zdt2)
        }
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => VariableValue::Bool(d1 == d2),
        (VariableValue::Awaiting, VariableValue::Awaiting) => VariableValue::Bool(true),
        _ => VariableValue::Bool(false),
    }
}

pub(super) fn not_equal(left: VariableValue, right: VariableValue) -> VariableValue {
    match (left, right) {
        (VariableValue::Integer(n1), VariableValue::Integer(n2)) => VariableValue::Bool(n1 != n2),
        (VariableValue::Float(n1), VariableValue::Float(n2)) => VariableValue::Bool(n1 != n2),
        (VariableValue::Integer(integer), VariableValue::Float(float))
        | (VariableValue::Float(float), VariableValue::Integer(integer)) => {
            VariableValue::Bool(float != integer)
        }
        (VariableValue::String(s1), VariableValue::String(s2)) => VariableValue::Bool(s1 != s2),
        (VariableValue::Bool(b1), VariableValue::Bool(b2)) => VariableValue::Bool(b1 != b2),
        (VariableValue::Null, VariableValue::Null) => VariableValue::Bool(false),
        (VariableValue::List(a1), VariableValue::List(a2)) => VariableValue::Bool(a1 != a2),
        (VariableValue::Object(a1), VariableValue::Object(a2)) => VariableValue::Bool(a1 != a2),
        (VariableValue::Date(date1), VariableValue::Date(date2)) => {
            VariableValue::Bool(date1 != date2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalTime(time2)) => {
            VariableValue::Bool(time1 != time2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(dt1 != dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedTime(time2)) => {
            VariableValue::Bool(time1 != time2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(zdt1 != zdt2)
        }
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => VariableValue::Bool(d1 != d2),
        (VariableValue::ElementReference(e1), VariableValue::ElementReference(e2)) => {
            VariableValue::Bool(e1 != e2)
        }
        (VariableValue::Element(e1), VariableValue::Element(e2)) => {
            VariableValue::Bool(e1.reference() != e2.reference())
        }
        _ => VariableValue::Bool(false),
    }
}

/// The order of `left` relative to `right`, or `None` when the pair has no
/// order: a number beside NaN, or two values of kinds that are not compared
/// with each other.
///
/// Numbers are ordered with numbers, strings with strings, durations with
/// durations, and dates and times of every kind with each other. `<`, `<=`,
/// `>` and `>=` all read this one order, so `a < b` is `b > a` and `a <= b`
/// is `b >= a` for every pair of operands.
fn order(left: &VariableValue, right: &VariableValue) -> Result<Option<Ordering>, EvaluationError> {
    Ok(match (left, right) {
        (
            VariableValue::Integer(_) | VariableValue::Float(_),
            VariableValue::Integer(_) | VariableValue::Float(_),
        ) => left.partial_cmp(right),
        // The order of `str` is Unicode code point order.
        (VariableValue::String(s1), VariableValue::String(s2)) => Some(s1.cmp(s2)),
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => {
            Some(comparable_span(d1)?.cmp(&comparable_span(d2)?))
        }
        // Two zoned values are instants; any other two dates or times are
        // compared as local dates and times.
        _ => match (instant(left)?, instant(right)?) {
            (Some(instant1), Some(instant2)) => Some(instant1.cmp(&instant2)),
            _ => match (local_date_time(left), local_date_time(right)) {
                (Some(dt1), Some(dt2)) => Some(dt1.cmp(&dt2)),
                _ => None,
            },
        },
    })
}

/// The instant of a zoned value, with a zoned time on the epoch date; `None`
/// for every other value.
fn instant(value: &VariableValue) -> Result<Option<DateTime<FixedOffset>>, EvaluationError> {
    Ok(match value {
        VariableValue::ZonedTime(time) => Some(
            NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time.time())
                .and_local_timezone(*time.offset())
                .single()
                .ok_or_else(|| EvaluationError::InvalidType {
                    expected: "Time".to_string(),
                })?,
        ),
        VariableValue::ZonedDateTime(zdt) => Some(*zdt.datetime()),
        _ => None,
    })
}

/// The local date and time a date or time is compared as, unless both
/// operands are zoned: a date is its midnight, a time is on the epoch date, a
/// zoned time is its wall-clock time and a zoned date and time is in UTC.
/// `None` for every other value.
fn local_date_time(value: &VariableValue) -> Option<NaiveDateTime> {
    match value {
        VariableValue::Date(date) => Some(NaiveDateTime::new(*date, *MIDNIGHT_NAIVE_TIME)),
        VariableValue::LocalTime(time) => Some(NaiveDateTime::new(
            *temporal_constants::EPOCH_NAIVE_DATE,
            *time,
        )),
        VariableValue::LocalDateTime(dt) => Some(*dt),
        VariableValue::ZonedTime(time) => Some(NaiveDateTime::new(
            *temporal_constants::EPOCH_NAIVE_DATE,
            *time.time(),
        )),
        VariableValue::ZonedDateTime(zdt) => Some(zdt.datetime().naive_utc()),
        _ => None,
    }
}

/// The exact span a duration is compared as. A month counts as 30 days,
/// which is an approximation: its length depends on the date it is added to.
fn comparable_span(duration: &Duration) -> Result<chrono::Duration, EvaluationError> {
    duration
        .year()
        .checked_mul(12)
        .and_then(|months| months.checked_add(*duration.month()))
        .and_then(|months| months.checked_mul(30))
        .and_then(chrono::Duration::try_days)
        .and_then(|days| duration.duration().checked_add(&days))
        .ok_or(EvaluationError::OverflowError)
}

pub(super) fn less_than(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(VariableValue::Bool(matches!(
        order(&left, &right)?,
        Some(Ordering::Less)
    )))
}

pub(super) fn less_than_or_equal(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(VariableValue::Bool(matches!(
        order(&left, &right)?,
        Some(Ordering::Less | Ordering::Equal)
    )))
}

pub(super) fn greater_than(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(VariableValue::Bool(matches!(
        order(&left, &right)?,
        Some(Ordering::Greater)
    )))
}

pub(super) fn greater_than_or_equal(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    Ok(VariableValue::Bool(matches!(
        order(&left, &right)?,
        Some(Ordering::Greater | Ordering::Equal)
    )))
}
