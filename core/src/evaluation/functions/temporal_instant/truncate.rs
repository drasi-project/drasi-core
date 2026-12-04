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

//! The `truncate` functions of the temporal types.

use super::*;

#[derive(Debug, PartialEq)]
pub struct Truncate {}

#[async_trait]
impl ScalarFunction for Truncate {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() < 2 || args.len() > 3 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match (&args[0], &args[1], &args.get(2)) {
            (VariableValue::String(s), VariableValue::Date(d), None) => {
                let truncated_date = match truncate_date(s.to_string(), *d).await {
                    Ok(date) => date,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                Ok(VariableValue::Date(truncated_date))
            }
            (VariableValue::String(s), VariableValue::Date(d), Some(VariableValue::Object(m))) => {
                let truncated_date =
                    match truncate_date_with_map(s.to_string(), *d, m.clone()).await {
                        Ok(date) => date,
                        Err(e) => return Err(FunctionError::new(&expression.name, e)),
                    };
                Ok(VariableValue::Date(truncated_date))
            }
            (VariableValue::String(s), VariableValue::LocalTime(d), None) => {
                let truncated_time = match truncate_local_time(s.to_string(), *d).await {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                Ok(VariableValue::LocalTime(truncated_time))
            }
            (
                VariableValue::String(s),
                VariableValue::LocalTime(d),
                Some(VariableValue::Object(m)),
            ) => {
                let truncated_time =
                    match truncate_local_time_with_map(s.to_string(), *d, m.clone()).await {
                        Ok(time) => time,
                        Err(e) => return Err(FunctionError::new(&expression.name, e)),
                    };
                Ok(VariableValue::LocalTime(truncated_time))
            }
            (VariableValue::String(s), VariableValue::LocalDateTime(dt), None) => {
                let truncated_date = match truncate_date(s.to_string(), dt.date()).await {
                    Ok(date) => date,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let truncated_time = match truncate_local_time(s.to_string(), dt.time()).await {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let truncated_date_time = NaiveDateTime::new(truncated_date, truncated_time);
                Ok(VariableValue::LocalDateTime(truncated_date_time))
            }
            (
                VariableValue::String(s),
                VariableValue::LocalDateTime(dt),
                Some(VariableValue::Object(m)),
            ) => {
                let truncated_date =
                    match truncate_date_with_map(s.to_string(), dt.date(), m.clone()).await {
                        Ok(date) => date,
                        Err(e) => return Err(FunctionError::new(&expression.name, e)),
                    };
                let truncated_time =
                    match truncate_local_time_with_map(s.to_string(), dt.time(), m.clone()).await {
                        Ok(time) => time,
                        Err(e) => return Err(FunctionError::new(&expression.name, e)),
                    };
                let truncated_date_time = NaiveDateTime::new(truncated_date, truncated_time);
                Ok(VariableValue::LocalDateTime(truncated_date_time))
            }
            (VariableValue::String(s), VariableValue::ZonedTime(t), None) => {
                let naive_time = *t.time();
                let offset = *t.offset();
                let truncated_time = match truncate_local_time(s.to_string(), naive_time).await {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let zoned_time_result = ZonedTime::new(truncated_time, offset);
                Ok(VariableValue::ZonedTime(zoned_time_result))
            }
            (
                VariableValue::String(s),
                VariableValue::ZonedTime(t),
                Some(VariableValue::Object(m)),
            ) => {
                let naive_time = *t.time();
                let offset = *t.offset();
                let truncated_time = match truncate_local_time_with_map(
                    s.to_string(),
                    naive_time,
                    m.clone(),
                )
                .await
                {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let zoned_time_result = ZonedTime::new(truncated_time, offset);
                Ok(VariableValue::ZonedTime(zoned_time_result))
            }
            (VariableValue::String(s), VariableValue::ZonedDateTime(dt), None) => {
                let datetime = *dt.datetime();
                let timezone = dt.timezone_name().clone();
                let naive_date = datetime.date_naive();
                let naive_time = datetime.time();
                let offset = datetime.offset();
                let truncated_time = match truncate_local_time(s.to_string(), naive_time).await {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let truncate_date = match truncate_date(s.to_string(), naive_date).await {
                    Ok(date) => date,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let truncated_naive_date_time = NaiveDateTime::new(truncate_date, truncated_time);
                let truncated_date_time =
                    match truncated_naive_date_time.and_local_timezone(*offset) {
                        LocalResult::Single(dt) => dt,
                        _ => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };
                let zoned_date_time = ZonedDateTime::new(truncated_date_time, timezone);
                Ok(VariableValue::ZonedDateTime(zoned_date_time))
            }
            (
                VariableValue::String(s),
                VariableValue::ZonedDateTime(dt),
                Some(VariableValue::Object(m)),
            ) => {
                let datetime = *dt.datetime();
                let timezone = dt.timezone_name().clone();
                let naive_date = datetime.date_naive();
                let naive_time = datetime.time();
                let offset = datetime.offset();
                let truncated_time = match truncate_local_time_with_map(
                    s.to_string(),
                    naive_time,
                    m.clone(),
                )
                .await
                {
                    Ok(time) => time,
                    Err(e) => return Err(FunctionError::new(&expression.name, e)),
                };
                let truncate_date =
                    match truncate_date_with_map(s.to_string(), naive_date, m.clone()).await {
                        Ok(date) => date,
                        Err(e) => return Err(FunctionError::new(&expression.name, e)),
                    };
                let truncated_naive_date_time = NaiveDateTime::new(truncate_date, truncated_time);
                if m.get("timezone").is_some() {
                    let timezone = match m.get("timezone") {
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
                        // INVARIANT: the unmatched arm is excluded by the checks above it.
                        #[allow(clippy::unreachable)]
                        None => unreachable!(),
                    };
                    let datetime_tz = match timezone.from_local_datetime(&truncated_naive_date_time)
                    {
                        LocalResult::Single(dt) => dt,
                        _ => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };
                    let datetime_fixed_offset = datetime_tz.fixed_offset();
                    let timezone_string = match m.get("timezone") {
                        Some(tz) => match tz.as_str() {
                            Some(tz_str) => tz_str,
                            None => {
                                return Err(FunctionError::invalid_format(
                                    &expression.name,
                                    temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR
                                        .to_string(),
                                ))
                            }
                        },
                        None => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };
                    let zoned_date_time = ZonedDateTime::new(
                        datetime_fixed_offset,
                        Some(timezone_string.to_string()),
                    );
                    return Ok(VariableValue::ZonedDateTime(zoned_date_time));
                }
                let truncated_date_time =
                    match truncated_naive_date_time.and_local_timezone(*offset) {
                        LocalResult::Single(dt) => dt,
                        _ => {
                            return Err(FunctionError::invalid_format(
                                &expression.name,
                                temporal_constants::INVALID_ZONED_DATETIME_FORMAT_ERROR.to_string(),
                            ))
                        }
                    };
                let zoned_date_time = ZonedDateTime::new(truncated_date_time, timezone);
                Ok(VariableValue::ZonedDateTime(zoned_date_time))
            }
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}

pub(super) async fn truncate_date(
    unit: String,
    date: NaiveDate,
) -> Result<NaiveDate, FunctionEvaluationError> {
    let year = date.year();
    let month = date.month();
    let day = date.day();

    let date_lowercase = unit.to_lowercase();
    let truncation_unit = date_lowercase.as_str();
    match truncation_unit {
        "millennium" => {
            let year = year / 1000 * 1000;
            Ok(match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            })
        }
        "century" => {
            let year = year / 100 * 100;
            Ok(match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            })
        }
        "decade" => {
            let year = year / 10 * 10;
            Ok(match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            })
        }
        "year" => Ok(match NaiveDate::from_ymd_opt(year, 1, 1) {
            Some(date) => date,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        }),
        "quarter" => {
            let month = month / 3 * 3 + 1;
            Ok(match NaiveDate::from_ymd_opt(year, month, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            })
        }
        "month" => Ok(match NaiveDate::from_ymd_opt(year, month, 1) {
            Some(date) => date,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        }),
        "week" => {
            let weekday = date.weekday();
            let days_to_subtract = match weekday {
                Weekday::Mon => 0,
                Weekday::Tue => 1,
                Weekday::Wed => 2,
                Weekday::Thu => 3,
                Weekday::Fri => 4,
                Weekday::Sat => 5,
                Weekday::Sun => 6,
            };

            Ok(date - chrono::Duration::days(days_to_subtract as i64))
        }
        "day" => Ok(match NaiveDate::from_ymd_opt(year, month, day) {
            Some(date) => date,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                })
            }
        }),
        "weekyear" => {
            // First day of the first week of the year
            let date_string = format!("{year}-1-1");
            let date = match NaiveDate::parse_from_str(&date_string, "%Y-%W-%u") {
                Ok(date) => date,
                Err(_) => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
            Ok(date)
        }
        "hour" | "minute" | "second" | "millisecond" | "microsecond" => {
            Ok(match NaiveDate::from_ymd_opt(year, month, day) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            })
        }
        _ => Err(FunctionEvaluationError::InvalidType {
            expected: "Valid truncation unit".to_string(),
        }),
    }
}

pub(super) async fn truncate_date_with_map(
    unit: String,
    date: NaiveDate,
    map: BTreeMap<String, VariableValue>,
) -> Result<NaiveDate, FunctionEvaluationError> {
    let year = date.year();
    let month = date.month();
    let day = date.day();

    let years_to_add = match map.get("year") {
        Some(year) => match year.as_i64() {
            Some(year) => year - 1,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let months_to_add = match map.get("month") {
        Some(month) => match month.as_i64() {
            Some(month) => month - 1,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let days_to_add = match map.get("day") {
        Some(day) => match day.as_i64() {
            Some(day) => day - 1,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let days_of_week_to_add = match map.get("dayOfWeek") {
        Some(day_of_week) => match day_of_week.as_i64() {
            Some(day_of_week) => day_of_week - 1,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };

    let date_lowercase = unit.to_lowercase();
    let truncation_unit = date_lowercase.as_str();

    let mut truncated_date;
    match truncation_unit {
        "millennium" => {
            let year = year / 1000 * 1000;
            truncated_date = match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "century" => {
            let year = year / 100 * 100;
            truncated_date = match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "decade" => {
            let year = year / 10 * 10;
            truncated_date = match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "year" => {
            truncated_date = match NaiveDate::from_ymd_opt(year, 1, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "quarter" => {
            let month = month / 3 * 3 + 1;
            truncated_date = match NaiveDate::from_ymd_opt(year, month, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "month" => {
            truncated_date = match NaiveDate::from_ymd_opt(year, month, 1) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "week" => {
            let weekday = date.weekday();
            let days_to_subtract = match weekday {
                Weekday::Mon => 0,
                Weekday::Tue => 1,
                Weekday::Wed => 2,
                Weekday::Thu => 3,
                Weekday::Fri => 4,
                Weekday::Sat => 5,
                Weekday::Sun => 6,
            };

            truncated_date = date - chrono::Duration::days(days_to_subtract as i64);
        }
        "day" => {
            truncated_date = match NaiveDate::from_ymd_opt(year, month, day) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "weekyear" => {
            // First day of the first week of the year
            let date_string = format!("{year}-1-1");
            let date = match NaiveDate::parse_from_str(&date_string, "%Y-%W-%u") {
                Ok(date) => date,
                Err(_) => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
            truncated_date = date;
        }
        "hour" | "minute" | "second" | "millisecond" | "microsecond" => {
            truncated_date = match NaiveDate::from_ymd_opt(year, month, day) {
                Some(date) => date,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        _ => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            });
        }
    };

    truncated_date = match NaiveDate::from_ymd_opt(
        truncated_date.year() + years_to_add as i32,
        truncated_date.month() + months_to_add as u32,
        truncated_date.day() + days_to_add as u32,
    ) {
        Some(date) => date,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_DATE_FORMAT_ERROR.to_string(),
            })
        }
    };
    if truncation_unit == "week" || truncation_unit == "weekyear" {
        truncated_date += chrono::Duration::days(days_of_week_to_add);
    }

    Ok(truncated_date)
}

pub(super) async fn truncate_local_time(
    unit: String,
    time: NaiveTime,
) -> Result<NaiveTime, FunctionEvaluationError> {
    let hour = time.hour();
    let minute = time.minute();
    let second = time.second();
    let nanosecond = time.nanosecond();

    let time_lowercase = unit.to_lowercase();
    let truncation_unit = time_lowercase.as_str();
    match truncation_unit {
        "millennium" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "century" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "decade" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "year" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "month" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "week" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "quarter" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "weekyear" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "day" => Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME),
        "hour" => Ok(match NaiveTime::from_hms_opt(hour, 0, 0) {
            Some(time) => time,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                })
            }
        }),
        "minute" => Ok(match NaiveTime::from_hms_opt(hour, minute, 0) {
            Some(time) => time,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                })
            }
        }),
        "second" => Ok(match NaiveTime::from_hms_opt(hour, minute, second) {
            Some(time) => time,
            None => {
                return Err(FunctionEvaluationError::InvalidFormat {
                    expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                })
            }
        }),
        "millisecond" => {
            let divisor = 10u32.pow(6);

            let truncated_nanos = (nanosecond / divisor) * divisor;

            Ok(
                match NaiveTime::from_hms_nano_opt(hour, minute, second, truncated_nanos) {
                    Some(time) => time,
                    None => {
                        return Err(FunctionEvaluationError::InvalidFormat {
                            expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR
                                .to_string(),
                        })
                    }
                },
            )
        }
        "microsecond" => {
            let divisor = 10u32.pow(3);
            let truncated_nanos = (nanosecond / divisor) * divisor;

            Ok(
                match NaiveTime::from_hms_nano_opt(hour, minute, second, truncated_nanos) {
                    Some(time) => time,
                    None => {
                        return Err(FunctionEvaluationError::InvalidFormat {
                            expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR
                                .to_string(),
                        })
                    }
                },
            )
        }
        _ => Err(FunctionEvaluationError::InvalidType {
            expected: "Valid truncation unit".to_string(),
        }),
    }
}

pub(super) async fn truncate_local_time_with_map(
    unit: String,
    time: NaiveTime,
    map: BTreeMap<String, VariableValue>,
) -> Result<NaiveTime, FunctionEvaluationError> {
    let hour = time.hour();
    let minute = time.minute();
    let second = time.second();
    let nanosecond = time.nanosecond();

    let hour_to_add = match map.get("hour") {
        Some(hour) => match hour.as_i64() {
            Some(hour) => hour,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let minute_to_add = match map.get("minute") {
        Some(minute) => match minute.as_i64() {
            Some(minute) => minute,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let second_to_add = match map.get("second") {
        Some(second) => match second.as_i64() {
            Some(second) => second,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let milliseconds_to_add = match map.get("millisecond") {
        Some(millisecond) => match millisecond.as_i64() {
            Some(millisecond) => millisecond,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let microseconds_to_add = match map.get("microsecond") {
        Some(microsecond) => match microsecond.as_i64() {
            Some(microsecond) => microsecond,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };
    let nanoseconds_to_add = match map.get("nanosecond") {
        Some(nanosecond) => match nanosecond.as_i64() {
            Some(nanosecond) => nanosecond,
            None => return Err(FunctionEvaluationError::OverflowError),
        },
        None => 0,
    };

    let time_lowercase = unit.to_lowercase();
    let truncation_unit = time_lowercase.as_str();

    let mut truncated_time;
    match truncation_unit {
        "millennium" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "century" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "decade" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "weekyear" => {
            return Ok(*temporal_constants::MIDNIGHT_NAIVE_TIME);
        }
        "year" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "month" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "week" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "quarter" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "day" => {
            truncated_time = *temporal_constants::MIDNIGHT_NAIVE_TIME;
        }
        "hour" => {
            truncated_time = match NaiveTime::from_hms_opt(hour, 0, 0) {
                Some(time) => time,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "minute" => {
            truncated_time = match NaiveTime::from_hms_opt(hour, minute, 0) {
                Some(time) => time,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "second" => {
            truncated_time = match NaiveTime::from_hms_opt(hour, minute, second) {
                Some(time) => time,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        "millisecond" => {
            let divisor = 10u32.pow(6);

            let truncated_nanos = (nanosecond / divisor) * divisor;

            truncated_time =
                match NaiveTime::from_hms_nano_opt(hour, minute, second, truncated_nanos) {
                    Some(time) => time,
                    None => {
                        return Err(FunctionEvaluationError::InvalidFormat {
                            expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR
                                .to_string(),
                        })
                    }
                };
        }
        "microsecond" => {
            let divisor = 10u32.pow(3);
            let truncated_nanos = (nanosecond / divisor) * divisor;

            truncated_time =
                match NaiveTime::from_hms_nano_opt(hour, minute, second, truncated_nanos) {
                    Some(time) => time,
                    None => {
                        return Err(FunctionEvaluationError::InvalidFormat {
                            expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR
                                .to_string(),
                        })
                    }
                };
        }
        "timezone" => {
            // don't truncate timezone
            truncated_time = match NaiveTime::from_hms_nano_opt(hour, minute, second, nanosecond) {
                Some(time) => time,
                None => {
                    return Err(FunctionEvaluationError::InvalidFormat {
                        expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
                    })
                }
            };
        }
        _ => {
            return Err(FunctionEvaluationError::InvalidType {
                expected: "Valid truncation unit".to_string(),
            });
        }
    }

    truncated_time = match NaiveTime::from_hms_nano_opt(
        truncated_time.hour() + hour_to_add as u32,
        truncated_time.minute() + minute_to_add as u32,
        truncated_time.second() + second_to_add as u32,
        truncated_time.nanosecond()
            + milliseconds_to_add as u32 * 1_000_000
            + microseconds_to_add as u32 * 1_000
            + nanoseconds_to_add as u32,
    ) {
        Some(time) => time,
        None => {
            return Err(FunctionEvaluationError::InvalidFormat {
                expected: temporal_constants::INVALID_LOCAL_TIME_FORMAT_ERROR.to_string(),
            })
        }
    };
    Ok(truncated_time)
}
