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

use chrono::{Duration, LocalResult, NaiveDateTime};

use crate::evaluation::temporal_constants::{self, MIDNIGHT_NAIVE_TIME};
use crate::evaluation::variable_value::VariableValue;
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
        _ => VariableValue::Bool(false),
    }
}

pub(super) fn less_than(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let result = match (left, right) {
        (
            left @ (VariableValue::Integer(_) | VariableValue::Float(_)),
            right @ (VariableValue::Integer(_) | VariableValue::Float(_)),
        ) => VariableValue::Bool(left < right),
        (VariableValue::Date(date1), VariableValue::Date(date2)) => {
            VariableValue::Bool(date1 < date2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalTime(time2)) => {
            VariableValue::Bool(time1 < time2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time1);
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::Date(date1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedTime(time2)) => {
            let dt1 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time())
                .and_local_timezone(*time1.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            let dt2 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time())
                .and_local_timezone(*time2.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(zdt1.datetime() < zdt2.datetime())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(zdt1.datetime() < &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(zdt1.datetime().naive_utc() < dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(zdt1.datetime() < &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time());
            let zdt2 = match dt2.and_local_timezone(*time2.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1.datetime() < &zdt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedDateTime(zdt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let zdt1 = match dt1.and_local_timezone(*time1.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "DateTiie".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1 < *zdt2.datetime())
        }
        (VariableValue::ZonedTime(time1), VariableValue::Date(date2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalTime(time2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 < dt2)
        }
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => {
            let year1 = d1.year();
            let year2 = d2.year();
            let month1 = d1.month() + year1 * 12;
            let month2 = d2.month() + year2 * 12;
            // assume 30 days per month?
            VariableValue::Bool(
                *d1.duration() + Duration::days(30 * month1)
                    < *d2.duration() + Duration::days(30 * month2),
            )
        }
        _ => VariableValue::Bool(false),
    };
    Ok(result)
}

pub(super) fn less_than_or_equal(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let result = match (left, right) {
        (
            left @ (VariableValue::Integer(_) | VariableValue::Float(_)),
            right @ (VariableValue::Integer(_) | VariableValue::Float(_)),
        ) => VariableValue::Bool(left <= right),
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(zdt1.datetime() <= zdt2.datetime())
        }
        (VariableValue::Date(date1), VariableValue::Date(date2)) => {
            VariableValue::Bool(date1 <= date2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalTime(time2)) => {
            VariableValue::Bool(time1 <= time2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time1);
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::Date(date1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedTime(time2)) => {
            let dt1 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time())
                .and_local_timezone(*time1.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            let dt2 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time())
                .and_local_timezone(*time2.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(zdt1.datetime() <= &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(zdt1.datetime().naive_utc() <= dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(zdt1.datetime() <= &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time());
            let zdt2 = match dt2.and_local_timezone(*time2.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1.datetime() <= &zdt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedDateTime(zdt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let zdt1 = match dt1.and_local_timezone(*time1.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "DateTime".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1 <= *zdt2.datetime())
        }
        (VariableValue::ZonedTime(time1), VariableValue::Date(date2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalTime(time2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 <= dt2)
        }
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => {
            let year1 = d1.year();
            let year2 = d2.year();
            let month1 = d1.month() + year1 * 12;
            let month2 = d2.month() + year2 * 12;
            // assume 30 days per month?
            VariableValue::Bool(
                *d1.duration() + Duration::days(30 * month1)
                    <= *d2.duration() + Duration::days(30 * month2),
            )
        }
        _ => VariableValue::Bool(false),
    };
    Ok(result)
}

pub(super) fn greater_than(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let result = match (left, right) {
        (
            left @ (VariableValue::Integer(_) | VariableValue::Float(_)),
            right @ (VariableValue::Integer(_) | VariableValue::Float(_)),
        ) => VariableValue::Bool(left > right),
        (VariableValue::Date(date1), VariableValue::Date(date2)) => {
            VariableValue::Bool(date1 > date2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalTime(time2)) => {
            VariableValue::Bool(time1 > time2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time1);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::Date(date1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedTime(time2)) => {
            let dt1 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time())
                .and_local_timezone(*time1.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            let dt2 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time())
                .and_local_timezone(*time2.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };

            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(zdt1.datetime() > zdt2.datetime())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(zdt1.datetime() > &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(zdt1.datetime().naive_utc() > dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(zdt1.datetime() > &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time());
            let zdt2 = match dt2.and_local_timezone(*time2.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1.datetime() > &zdt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedDateTime(zdt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let zdt1 = match dt1.and_local_timezone(*time1.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1 > *zdt2.datetime())
        }
        (VariableValue::ZonedTime(time1), VariableValue::Date(date2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::Date(date1), VariableValue::ZonedDateTime(zdt2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(&dt1.and_utc() > zdt2.datetime())
        }
        (VariableValue::Date(date1), VariableValue::LocalTime(time2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::Date(date1), VariableValue::ZonedTime(time2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time());
            let zdt2 = match dt2.and_local_timezone(*time2.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(dt1.and_utc() > zdt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalTime(time2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 > dt2)
        }
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => {
            let year1 = d1.year();
            let year2 = d2.year();
            let month1 = d1.month() + year1 * 12;
            let month2 = d2.month() + year2 * 12;
            // assume 30 days per month?
            VariableValue::Bool(
                *d1.duration() + Duration::days(30 * month1)
                    > *d2.duration() + Duration::days(30 * month2),
            )
        }
        _ => VariableValue::Bool(false),
    };
    Ok(result)
}

pub(super) fn greater_than_or_equal(
    left: VariableValue,
    right: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let result = match (left, right) {
        (
            left @ (VariableValue::Integer(_) | VariableValue::Float(_)),
            right @ (VariableValue::Integer(_) | VariableValue::Float(_)),
        ) => VariableValue::Bool(left >= right),
        (VariableValue::Date(date1), VariableValue::Date(date2)) => {
            VariableValue::Bool(date1 >= date2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalTime(time2)) => {
            VariableValue::Bool(time1 >= time2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::LocalTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time1);
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::Date(date1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(date1, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::LocalDateTime(dt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(dt1 >= zdt2.datetime().naive_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::Date(date2)) => {
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(zdt1.datetime() >= &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalDateTime(dt2)) => {
            VariableValue::Bool(zdt1.datetime().naive_utc() >= dt2)
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::LocalTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(zdt1.datetime() >= &dt2.and_utc())
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedTime(time2)) => {
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time());
            let zdt2 = match dt2.and_local_timezone(*time2.offset()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1.datetime() >= &zdt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedDateTime(zdt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let zdt1 = match dt1.and_local_timezone(zdt2.datetime().timezone()) {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(zdt1 >= *zdt2.datetime())
        }
        (VariableValue::ZonedTime(time1), VariableValue::Date(date2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(date2, *MIDNIGHT_NAIVE_TIME);
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalDateTime(dt2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::LocalTime(time2)) => {
            let dt1 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time());
            let dt2 = NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, time2);
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::ZonedTime(time1), VariableValue::ZonedTime(time2)) => {
            let dt1 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time1.time())
                .and_local_timezone(*time1.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            let dt2 = match NaiveDateTime::new(*temporal_constants::EPOCH_NAIVE_DATE, *time2.time())
                .and_local_timezone(*time2.offset())
            {
                LocalResult::Single(dt) => dt,
                _ => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Time".to_string(),
                    })
                }
            };
            VariableValue::Bool(dt1 >= dt2)
        }
        (VariableValue::Duration(d1), VariableValue::Duration(d2)) => {
            let year1 = d1.year();
            let year2 = d2.year();
            let month1 = d1.month() + year1 * 12;
            let month2 = d2.month() + year2 * 12;
            // assume 30 days per month?
            VariableValue::Bool(
                *d1.duration() + Duration::days(30 * month1)
                    >= *d2.duration() + Duration::days(30 * month2),
            )
        }
        (VariableValue::ZonedDateTime(zdt1), VariableValue::ZonedDateTime(zdt2)) => {
            VariableValue::Bool(zdt1.datetime() >= zdt2.datetime())
        }
        _ => VariableValue::Bool(false),
    };
    Ok(result)
}
