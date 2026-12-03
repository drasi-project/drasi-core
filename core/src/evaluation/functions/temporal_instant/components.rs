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

//! Construction of temporal values from component maps and epoch values.

use super::*;

pub(super) async fn create_date_from_component(
    o: BTreeMap<String, VariableValue>,
) -> Result<VariableValue, FunctionEvaluationError> {
    let year = match o.get("year") {
        Some(year) => match year.as_i64() {
            Some(year) => year,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let week = match o.get("week") {
        Some(week) => match week.as_i64() {
            Some(week) => week,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    if week > 0 {
        let day_of_week = match o.get("dayOfWeek") {
            Some(day_of_week) => match day_of_week.as_i64() {
                Some(day_of_week) => day_of_week,
                None => return Err(FunctionEvaluationError::OverflowError),
            },
            None => 0,
        };
        let begin_date = match NaiveDate::from_isoywd_opt(year as i32, week as u32, Weekday::Mon) {
            Some(begin_date) => begin_date,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        };
        let date = begin_date + Duration::days(day_of_week - 1);
        return Ok(VariableValue::Date(date));
    }
    let ordinal_day = match o.get("ordinalDay") {
        Some(ordinal_day) => match ordinal_day.as_i64() {
            Some(ordinal_day) => ordinal_day,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    if ordinal_day > 0 {
        let date = match NaiveDate::from_yo_opt(year as i32, ordinal_day as u32) {
            Some(date) => date,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        };
        return Ok(VariableValue::Date(date));
    }
    let quarter = match o.get("quarter") {
        Some(quarter) => match quarter.as_i64() {
            Some(quarter) => quarter,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    if quarter > 0 {
        let day_of_quarter = match o.get("dayOfQuarter") {
            Some(day_of_quarter) => match day_of_quarter.as_i64() {
                Some(day_of_quarter) => day_of_quarter,
                None => return Err(FunctionEvaluationError::OverflowError),
            },
            None => 0,
        };
        let month = (quarter - 1) * 3 + 1;
        let begin_date = match NaiveDate::from_ymd_opt(year as i32, month as u32, 1) {
            Some(begin_date) => begin_date,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        };
        let date = begin_date + Duration::days(day_of_quarter - 1);
        return Ok(VariableValue::Date(date));
    }
    let month = match o.get("month") {
        Some(month) => match month.as_i64() {
            Some(month) => month,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let day = match o.get("day") {
        Some(day) => match day.as_i64() {
            Some(day) => day,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let date = match NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32) {
        Some(date) => date,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };
    Ok(VariableValue::Date(date))
}

pub(super) async fn create_date_time_from_epoch(
    o: BTreeMap<String, VariableValue>,
) -> Option<VariableValue> {
    let nanoseconds = match o.get("nanosecond") {
        Some(nanoseconds) => nanoseconds.as_i64().unwrap_or(0),
        None => 0,
    };
    if o.contains_key("epochSeconds") {
        let epoch_seconds = match o.get("epochSeconds") {
            Some(epoch_seconds) => epoch_seconds.as_i64().unwrap_or(0),
            None => 0,
        };
        let datetime = match chrono::DateTime::from_timestamp(epoch_seconds, nanoseconds as u32) {
            Some(datetime) => datetime.naive_local(),
            None => return None,
        };
        let zoned_datetime =
            match datetime.and_local_timezone(*temporal_constants::UTC_FIXED_OFFSET) {
                LocalResult::Single(zoned_datetime) => zoned_datetime,
                _ => return None,
            };
        return Some(VariableValue::ZonedDateTime(ZonedDateTime::new(
            zoned_datetime,
            None,
        )));
    } else if o.contains_key("epochMillis") {
        let epoch_millis = match o.get("epochMillis") {
            Some(epoch_millis) => epoch_millis.as_i64().unwrap_or(0),
            None => 0,
        };
        let datetime_epoch = match chrono::DateTime::from_timestamp_millis(epoch_millis) {
            Some(datetime_epoch) => datetime_epoch.naive_local(),
            None => return None,
        };
        let datetime = datetime_epoch + Duration::nanoseconds(nanoseconds);
        let zoned_datetime =
            match datetime.and_local_timezone(*temporal_constants::UTC_FIXED_OFFSET) {
                LocalResult::Single(zoned_datetime) => zoned_datetime,
                _ => return None,
            };
        return Some(VariableValue::ZonedDateTime(ZonedDateTime::new(
            zoned_datetime,
            None,
        )));
    }

    None
}

pub(super) async fn create_time_from_component(
    o: BTreeMap<String, VariableValue>,
) -> Result<VariableValue, FunctionEvaluationError> {
    let hour = match o.get("hour") {
        Some(hour) => match hour.as_i64() {
            Some(hour) => hour,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let minute = match o.get("minute") {
        Some(minute) => match minute.as_i64() {
            Some(minute) => minute,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let second = match o.get("second") {
        Some(second) => match second.as_i64() {
            Some(second) => second,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let millisecond = match o.get("millisecond") {
        Some(millisecond) => match millisecond.as_i64() {
            Some(millisecond) => millisecond,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let microsecond = match o.get("microsecond") {
        Some(microsecond) => match microsecond.as_i64() {
            Some(microsecond) => microsecond,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let nanosecond = match o.get("nanosecond") {
        Some(nanosecond) => match nanosecond.as_i64() {
            Some(nanosecond) => nanosecond,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };

    let mut time = match NaiveTime::from_hms_opt(hour as u32, minute as u32, second as u32) {
        Some(time) => time,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
            })
        }
    };
    time = time
        + Duration::nanoseconds(nanosecond)
        + Duration::microseconds(microsecond)
        + Duration::milliseconds(millisecond);
    Ok(VariableValue::LocalTime(time))
}
