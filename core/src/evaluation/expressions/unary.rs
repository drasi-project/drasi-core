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

//! Unary operators, property access on values (including temporal component
//! properties) and the remaining single-operand expressions.

use async_recursion::async_recursion;
use chrono::{Datelike, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};
use drasi_query_ast::ast;
use std::collections::BTreeMap;

use super::ExpressionEvaluator;
use crate::evaluation::context::ExpressionEvaluationContext;
use crate::evaluation::temporal_constants::{
    self, EPOCH_MIDNIGHT_NAIVE_DATETIME, MIDNIGHT_NAIVE_TIME, UTC_FIXED_OFFSET,
};
use crate::evaluation::variable_value::duration::Duration as DurationStruct;
use crate::evaluation::variable_value::float::Float;
use crate::evaluation::variable_value::integer::Integer;
use crate::evaluation::variable_value::zoned_datetime::ZonedDateTime;
use crate::evaluation::variable_value::zoned_time::ZonedTime;
use crate::evaluation::variable_value::{ListRange, RangeBound, VariableValue};
use crate::evaluation::EvaluationError;

impl ExpressionEvaluator {
    #[async_recursion]
    pub(super) async fn evaluate_unary_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::UnaryExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let result = match expression {
            ast::UnaryExpression::Not(expression) => {
                VariableValue::Bool(!self.evaluate_predicate(context, expression).await?)
            }
            ast::UnaryExpression::Exists(_) => {
                return Err(EvaluationError::UnsupportedExpression("EXISTS"))
            }
            ast::UnaryExpression::IsNull(e) => {
                VariableValue::Bool(self.evaluate_expression(context, e).await?.is_null())
            }
            ast::UnaryExpression::IsNotNull(e) => {
                VariableValue::Bool(!self.evaluate_expression(context, e).await?.is_null())
            }
            ast::UnaryExpression::Literal(l) => match l {
                ast::Literal::Boolean(b) => VariableValue::Bool(*b),
                ast::Literal::Text(t) => VariableValue::String(t.to_string()),
                ast::Literal::Null => VariableValue::Null,
                ast::Literal::Date(_) => VariableValue::Date(*temporal_constants::EPOCH_NAIVE_DATE),
                ast::Literal::Integer(i) => VariableValue::Integer(Integer::from(
                    match serde_json::Number::from(*i).as_i64() {
                        Some(n) => n,
                        None => return Err(EvaluationError::ParseError),
                    },
                )),
                ast::Literal::Real(r) => match serde_json::Number::from_f64(*r) {
                    Some(n) => VariableValue::Float(Float::from(match n.as_f64() {
                        Some(n) => n,
                        None => return Err(EvaluationError::ParseError),
                    })),
                    None => VariableValue::Null,
                },
                ast::Literal::LocalTime(_t) => VariableValue::LocalTime(*MIDNIGHT_NAIVE_TIME),
                ast::Literal::ZonedTime(_t) => VariableValue::ZonedTime(ZonedTime::new(
                    *MIDNIGHT_NAIVE_TIME,
                    *UTC_FIXED_OFFSET,
                )),
                ast::Literal::LocalDateTime(_dt) => {
                    VariableValue::LocalDateTime(*EPOCH_MIDNIGHT_NAIVE_DATETIME)
                }
                ast::Literal::ZonedDateTime(_dt) => {
                    let local_datetime = *EPOCH_MIDNIGHT_NAIVE_DATETIME;
                    VariableValue::ZonedDateTime(ZonedDateTime::new(
                        match local_datetime.and_local_timezone(*UTC_FIXED_OFFSET) {
                            LocalResult::Single(dt) => dt,
                            _ => {
                                return Err(EvaluationError::InvalidType {
                                    expected: "DateTime".to_string(),
                                })
                            }
                        },
                        None,
                    ))
                }
                ast::Literal::Duration(_d) => {
                    VariableValue::Duration(DurationStruct::new(chrono::Duration::zero(), 0, 0))
                }
                ast::Literal::Object(o) => {
                    let mut map = BTreeMap::new();
                    for (key, value) in o {
                        let val = match value {
                            ast::Literal::Integer(i) => VariableValue::Integer(Integer::from(
                                match serde_json::Number::from(*i).as_i64() {
                                    Some(n) => n,
                                    None => return Err(EvaluationError::ParseError),
                                },
                            )),
                            ast::Literal::Text(s) => VariableValue::String(s.to_string()),
                            ast::Literal::Real(r) => match serde_json::Number::from_f64(*r) {
                                Some(n) => VariableValue::Float(Float::from(match n.as_f64() {
                                    Some(n) => n,
                                    None => return Err(EvaluationError::OverflowError),
                                })),
                                None => return Err(EvaluationError::ParseError),
                            },
                            _ => VariableValue::Null,
                        };
                        map.insert(key.to_string(), val);
                    }
                    VariableValue::Object(map)
                }
                ast::Literal::Expression(expr) => {
                    let expression = *expr.clone();
                    VariableValue::Expression(expression)
                }
            },
            ast::UnaryExpression::Property { name, key } => {
                match context.get_variable(name.clone()) {
                    Some(v) => match v {
                        VariableValue::Element(e) => e.get_property(key).into(),

                        //type of object
                        VariableValue::Object(o) => match o.get(&key.to_string()) {
                            Some(v) => v.clone(),
                            None => VariableValue::Null,
                        },
                        VariableValue::Date(d) => {
                            match get_date_property(*d, (*key).to_string()).await {
                                Some(v) => VariableValue::Integer(v.into()),
                                None => {
                                    return Err(EvaluationError::UnknownProperty {
                                        property_name: (*key).to_string(),
                                    })
                                }
                            }
                        }
                        VariableValue::LocalTime(t) => {
                            match get_local_time_property(*t, (*key).to_string()).await {
                                Some(v) => VariableValue::Integer(v.into()),
                                None => {
                                    return Err(EvaluationError::UnknownProperty {
                                        property_name: (*key).to_string(),
                                    })
                                }
                            }
                        }
                        VariableValue::ZonedTime(t) => {
                            match get_time_property(*t, (*key).to_string()).await {
                                Some(v) => {
                                    if (*key).to_string() == "timezone"
                                        || (*key).to_string() == "offset"
                                    {
                                        VariableValue::String(v.to_string())
                                    } else {
                                        match v.parse::<i64>() {
                                            Ok(parsed_num) => {
                                                VariableValue::Integer(parsed_num.into())
                                            }
                                            Err(_) => {
                                                return Err(EvaluationError::ParseError);
                                            }
                                        }
                                    }
                                }
                                None => {
                                    return Err(EvaluationError::UnknownProperty {
                                        property_name: (*key).to_string(),
                                    })
                                }
                            }
                        }
                        VariableValue::LocalDateTime(t) => {
                            match get_local_datetime_property(*t, (*key).to_string()).await {
                                Some(v) => VariableValue::Integer(v.into()),
                                None => {
                                    return Err(EvaluationError::UnknownProperty {
                                        property_name: (*key).to_string(),
                                    })
                                }
                            }
                        }
                        VariableValue::ZonedDateTime(t) => {
                            match get_datetime_property(t.clone(), (*key).to_string()).await {
                                Some(v) => {
                                    if (*key).to_string() == "timezone"
                                        || (*key).to_string() == "offset"
                                    {
                                        VariableValue::String(v.to_string())
                                    } else {
                                        match v.parse::<i64>() {
                                            Ok(parsed_num) => {
                                                VariableValue::Integer(parsed_num.into())
                                            }
                                            Err(_) => {
                                                return Err(EvaluationError::ParseError);
                                            }
                                        }
                                    }
                                }
                                None => {
                                    return Err(EvaluationError::UnknownProperty {
                                        property_name: (*key).to_string(),
                                    })
                                }
                            }
                        }
                        VariableValue::Duration(d) => {
                            match get_duration_property(d.clone(), (*key).to_string()).await {
                                Some(v) => VariableValue::Integer(v.into()),
                                None => {
                                    return Err(EvaluationError::UnknownProperty {
                                        property_name: (*key).to_string(),
                                    })
                                }
                            }
                        }
                        _ => VariableValue::Null,
                    },
                    None => VariableValue::Null,
                }
            }
            ast::UnaryExpression::ExpressionProperty { exp, key } => {
                let v = self.evaluate_expression(context, exp).await?;
                match v {
                    VariableValue::Element(e) => e.get_property(key).into(),

                    //type of object
                    VariableValue::Object(o) => match o.get(&key.to_string()) {
                        Some(v) => v.clone(),
                        None => VariableValue::Null,
                    },
                    VariableValue::Date(d) => {
                        match get_date_property(d, (*key).to_string()).await {
                            Some(v) => VariableValue::Integer(v.into()),
                            None => {
                                return Err(EvaluationError::UnknownFunction((*key).to_string()))
                            }
                        }
                    }
                    VariableValue::LocalTime(t) => {
                        match get_local_time_property(t, (*key).to_string()).await {
                            Some(v) => VariableValue::Integer(v.into()),
                            None => {
                                return Err(EvaluationError::UnknownFunction((*key).to_string()))
                            }
                        }
                    }
                    VariableValue::ZonedTime(t) => match get_time_property(t, (*key).to_string())
                        .await
                    {
                        Some(v) => {
                            if (*key).to_string() == "timezone" || (*key).to_string() == "offset" {
                                VariableValue::String(v.to_string())
                            } else {
                                match v.parse::<i64>() {
                                    Ok(parsed_num) => VariableValue::Integer(parsed_num.into()),
                                    Err(_) => {
                                        return Err(EvaluationError::ParseError);
                                    }
                                }
                            }
                        }
                        None => return Err(EvaluationError::UnknownFunction((*key).to_string())),
                    },
                    VariableValue::LocalDateTime(t) => {
                        match get_local_datetime_property(t, (*key).to_string()).await {
                            Some(v) => VariableValue::Integer(v.into()),
                            None => {
                                return Err(EvaluationError::UnknownFunction((*key).to_string()))
                            }
                        }
                    }
                    VariableValue::ZonedDateTime(t) => {
                        match get_datetime_property(t.clone(), (*key).to_string()).await {
                            Some(v) => {
                                if (*key).to_string() == "timezone"
                                    || (*key).to_string() == "offset"
                                {
                                    VariableValue::String(v.to_string())
                                } else {
                                    match v.parse::<i64>() {
                                        Ok(parsed_num) => VariableValue::Integer(parsed_num.into()),
                                        Err(_) => {
                                            return Err(EvaluationError::ParseError);
                                        }
                                    }
                                }
                            }
                            None => {
                                return Err(EvaluationError::UnknownFunction((*key).to_string()))
                            }
                        }
                    }
                    VariableValue::Duration(d) => {
                        match get_duration_property(d.clone(), (*key).to_string()).await {
                            Some(v) => VariableValue::Integer(v.into()),
                            None => {
                                return Err(EvaluationError::UnknownFunction((*key).to_string()))
                            }
                        }
                    }
                    _ => VariableValue::Null,
                }
            }
            ast::UnaryExpression::Parameter(p) => match context.get_variable(p.clone()) {
                Some(v) => v.clone(),
                None => VariableValue::Null,
            },
            ast::UnaryExpression::Variable { name, value } => {
                //review
                // create an object with name being the key and val being the value
                let variable_value = self.evaluate_expression(context, value).await?;
                let mut map = BTreeMap::new();
                map.insert(name.to_string(), variable_value.clone());
                VariableValue::Object(map)
            }
            ast::UnaryExpression::Alias { source, alias: _ } => {
                self.evaluate_expression(context, source).await?
            }
            ast::UnaryExpression::Identifier(ident) => match context.get_variable(ident.clone()) {
                Some(value) => value.clone(),
                None => return Err(EvaluationError::UnknownIdentifier(ident.to_string())),
            },
            ast::UnaryExpression::ListRange {
                start_bound,
                end_bound,
            } => match (start_bound, end_bound) {
                (Some(start), Some(end)) => {
                    let start = self.evaluate_expression(context, start).await?;
                    if !start.is_i64() {
                        return Err(EvaluationError::OverflowError);
                    }
                    let end = self.evaluate_expression(context, end).await?;
                    if !end.is_i64() {
                        return Err(EvaluationError::OverflowError);
                    }
                    VariableValue::ListRange(ListRange {
                        start: RangeBound::Index(match start.as_i64() {
                            Some(n) => n,
                            None => return Err(EvaluationError::OverflowError),
                        }),
                        end: RangeBound::Index(match end.as_i64() {
                            Some(n) => n,
                            None => return Err(EvaluationError::OverflowError),
                        }),
                    })
                }
                (Some(start), None) => {
                    let start = self.evaluate_expression(context, start).await?;
                    VariableValue::ListRange(ListRange {
                        start: RangeBound::Index(match start.as_i64() {
                            Some(n) => n,
                            None => return Err(EvaluationError::OverflowError),
                        }),
                        end: RangeBound::Unbounded,
                    })
                }
                (None, Some(end)) => {
                    let end = self.evaluate_expression(context, end).await?;
                    VariableValue::ListRange(ListRange {
                        start: RangeBound::Unbounded,
                        end: RangeBound::Index(match end.as_i64() {
                            Some(n) => n,
                            None => return Err(EvaluationError::OverflowError),
                        }),
                    })
                }
                (None, None) => VariableValue::ListRange(ListRange {
                    start: RangeBound::Unbounded,
                    end: RangeBound::Unbounded,
                }),
            },
        };
        Ok(result)
    }
}

async fn get_date_property(date: NaiveDate, property: String) -> Option<u32> {
    match property.as_str() {
        "year" => Some(date.year() as u32),
        "month" => Some(date.month()),
        "day" => Some(date.day()),
        "quarter" => Some((date.month() - 1) / 3 + 1),
        "week" => Some(date.iso_week().week()),
        "dayOfWeek" => {
            let day_of_week = date.weekday();
            let day_of_week_num = match day_of_week {
                Weekday::Mon => 1,
                Weekday::Tue => 2,
                Weekday::Wed => 3,
                Weekday::Thu => 4,
                Weekday::Fri => 5,
                Weekday::Sat => 6,
                Weekday::Sun => 7,
            };
            Some(day_of_week_num)
        }
        "weekDay" => {
            let day_of_week = date.weekday();
            let day_of_week_num = match day_of_week {
                Weekday::Mon => 1,
                Weekday::Tue => 2,
                Weekday::Wed => 3,
                Weekday::Thu => 4,
                Weekday::Fri => 5,
                Weekday::Sat => 6,
                Weekday::Sun => 7,
            };
            Some(day_of_week_num)
        }
        "ordinalDay" => Some(date.ordinal()),
        "weekYear" => Some(date.iso_week().year() as u32),
        "dayOfQuarter" => {
            let quarter = (date.month() - 1) / 3 + 1;
            let start_date = match NaiveDate::from_ymd_opt(date.year(), (quarter - 1) * 3 + 1, 1) {
                Some(date) => date,
                None => return None,
            };

            let duration = date - start_date;
            let num_days = duration.num_days();
            Some((num_days + 1) as u32)
        }
        "quarterDay" => {
            let quarter = (date.month() - 1) / 3 + 1;
            let start_date = match NaiveDate::from_ymd_opt(date.year(), (quarter - 1) * 3 + 1, 1) {
                Some(date) => date,
                None => return None,
            };
            let duration = date - start_date;
            let num_days = duration.num_days();
            Some((num_days + 1) as u32)
        }
        _ => None,
    }
}

async fn get_local_time_property(time: NaiveTime, property: String) -> Option<u32> {
    match property.as_str() {
        "hour" => Some(time.hour()),
        "minute" => Some(time.minute()),
        "second" => Some(time.second()),
        "millisecond" => Some(time.nanosecond() / 1000000),
        "microsecond" => Some(time.nanosecond() / 1000),
        "nanosecond" => Some(time.nanosecond()),
        _ => None,
    }
}

async fn get_time_property(zoned_time: ZonedTime, property: String) -> Option<String> {
    let time = zoned_time.time();
    let offset = zoned_time.offset();
    match property.as_str() {
        "hour" => Some(time.hour().to_string()),
        "minute" => Some(time.minute().to_string()),
        "second" => Some(time.second().to_string()),
        "millisecond" => Some((time.nanosecond() / 1000000).to_string()),
        "microsecond" => Some((time.nanosecond() / 1000).to_string()),
        "nanosecond" => Some(time.nanosecond().to_string()),
        "offset" => Some(offset.to_string()),
        "timezone" => Some(offset.to_string()),
        "offsetSeconds" => {
            let seconds = offset.local_minus_utc();
            Some(seconds.to_string())
        }
        "offsetMinutes" => {
            let minutes = offset.local_minus_utc() / 60;
            Some(minutes.to_string())
        }
        _ => None,
    }
}

async fn get_local_datetime_property(datetime: NaiveDateTime, property: String) -> Option<u32> {
    let date = datetime.date();
    let time = datetime.time();
    match property.as_str() {
        "year" => Some(date.year() as u32),
        "month" => Some(date.month()),
        "day" => Some(date.day()),
        "quarter" => Some((date.month() - 1) / 3 + 1),
        "week" => Some(date.iso_week().week()),
        "dayOfWeek" => {
            let day_of_week = date.weekday();
            let day_of_week_num = match day_of_week {
                Weekday::Mon => 1,
                Weekday::Tue => 2,
                Weekday::Wed => 3,
                Weekday::Thu => 4,
                Weekday::Fri => 5,
                Weekday::Sat => 6,
                Weekday::Sun => 7,
            };
            Some(day_of_week_num)
        }
        "weekDay" => {
            let day_of_week = date.weekday();
            let day_of_week_num = match day_of_week {
                Weekday::Mon => 1,
                Weekday::Tue => 2,
                Weekday::Wed => 3,
                Weekday::Thu => 4,
                Weekday::Fri => 5,
                Weekday::Sat => 6,
                Weekday::Sun => 7,
            };
            Some(day_of_week_num)
        }
        "ordinalDay" => Some(date.ordinal()),
        "weekYear" => Some(date.iso_week().year() as u32),
        "dayOfQuarter" => {
            let quarter = (date.month() - 1) / 3 + 1;
            let start_date = match NaiveDate::from_ymd_opt(date.year(), (quarter - 1) * 3 + 1, 1) {
                Some(date) => date,
                None => return None,
            };
            let duration = date - start_date;
            let num_days = duration.num_days();
            Some((num_days + 1) as u32)
        }
        "quarterDay" => {
            let quarter = (date.month() - 1) / 3 + 1;
            let start_date = match NaiveDate::from_ymd_opt(date.year(), (quarter - 1) * 3 + 1, 1) {
                Some(date) => date,
                None => return None,
            };
            let duration = date - start_date;
            let num_days = duration.num_days();
            Some((num_days + 1) as u32)
        }
        "hour" => Some(time.hour()),
        "minute" => Some(time.minute()),
        "second" => Some(time.second()),
        "millisecond" => Some(time.nanosecond() / 1000000),
        "microsecond" => Some(time.nanosecond() / 1000),
        "nanosecond" => Some(time.nanosecond()),
        _ => None,
    }
}

async fn get_datetime_property(zoned_datetime: ZonedDateTime, property: String) -> Option<String> {
    let datetime = zoned_datetime.datetime();

    let date = datetime.date_naive();
    let time = datetime.time();
    let offset = datetime.offset();
    let timezone = zoned_datetime.timezone_name();

    match property.as_str() {
        "year" => Some(date.year().to_string()),
        "month" => Some(date.month().to_string()),
        "day" => Some(date.day().to_string()),
        "quarter" => Some(((date.month() - 1) / 3 + 1).to_string()),
        "week" => Some(date.iso_week().week().to_string()),
        "dayOfWeek" => {
            let day_of_week = date.weekday();
            let day_of_week_num = match day_of_week {
                Weekday::Mon => "1",
                Weekday::Tue => "2",
                Weekday::Wed => "3",
                Weekday::Thu => "4",
                Weekday::Fri => "5",
                Weekday::Sat => "6",
                Weekday::Sun => "7",
            };
            Some(day_of_week_num.to_string())
        }
        "weekDay" => {
            let day_of_week = date.weekday();
            let day_of_week_num = match day_of_week {
                Weekday::Mon => "1",
                Weekday::Tue => "2",
                Weekday::Wed => "3",
                Weekday::Thu => "4",
                Weekday::Fri => "5",
                Weekday::Sat => "6",
                Weekday::Sun => "7",
            };
            Some(day_of_week_num.to_string())
        }
        "ordinalDay" => Some(date.ordinal().to_string()),
        "weekYear" => Some(date.iso_week().year().to_string()),
        "dayOfQuarter" => {
            let quarter = (date.month() - 1) / 3 + 1;
            let start_date = match NaiveDate::from_ymd_opt(date.year(), (quarter - 1) * 3 + 1, 1) {
                Some(date) => date,
                None => return None,
            };
            let duration = date - start_date;
            let num_days = duration.num_days();
            Some((num_days + 1).to_string())
        }
        "quarterDay" => {
            let quarter = (date.month() - 1) / 3 + 1;
            let start_date = match NaiveDate::from_ymd_opt(date.year(), (quarter - 1) * 3 + 1, 1) {
                Some(date) => date,
                None => return None,
            };
            let duration = date - start_date;
            let num_days = duration.num_days();
            Some((num_days + 1).to_string())
        }
        "hour" => Some(time.hour().to_string()),
        "minute" => Some(time.minute().to_string()),
        "second" => Some(time.second().to_string()),
        "millisecond" => Some((time.nanosecond() / 1000000).to_string()),
        "microsecond" => Some((time.nanosecond() / 1000).to_string()),
        "nanosecond" => Some(time.nanosecond().to_string()),
        "timezone" => match timezone {
            Some(tz) => Some(tz.to_string()),
            None => Some(offset.to_string()),
        },
        "offset" => Some(offset.to_string()),
        "offsetSeconds" => {
            let seconds = offset.local_minus_utc();
            Some(seconds.to_string())
        }
        "offsetMinutes" => {
            let minutes = offset.local_minus_utc() / 60;
            Some(minutes.to_string())
        }
        "epochMillis" => {
            let epoch = *EPOCH_MIDNIGHT_NAIVE_DATETIME;
            let duration = datetime.naive_utc() - epoch;
            let millis = duration.num_milliseconds();
            Some(millis.to_string())
        }
        "epochSeconds" => {
            let epoch = *EPOCH_MIDNIGHT_NAIVE_DATETIME;
            let duration = datetime.naive_utc() - epoch;
            let seconds = duration.num_seconds();
            Some(seconds.to_string())
        }
        _ => None,
    }
}

async fn get_duration_property(duration_struct: DurationStruct, property: String) -> Option<i64> {
    let year = duration_struct.year();
    let month = duration_struct.month();
    let duration = duration_struct.duration();

    match property.as_str() {
        "years" => Some(year + month / 12 + duration.num_days() / 365),
        "months" => Some(month + year * 12 + duration.num_days() / 30),
        "quarters" => Some(month / 3 + year * 4),
        "weeks" => Some(duration.num_weeks()),
        "days" => Some(duration.num_days()),
        "hours" => Some(duration.num_hours()),
        "minutes" => Some(duration.num_minutes()),
        "seconds" => Some(duration.num_seconds()),
        "milliseconds" => Some(duration.num_milliseconds()),
        "microseconds" => Some(duration.num_microseconds().unwrap_or_default()),
        "nanoseconds" => Some(duration.num_nanoseconds().unwrap_or_default()),
        "quartersOfYear" => {
            let quarters = month / 3 + 1;
            Some(quarters)
        }
        "monthsOfYear" => {
            if month % 12 == 0 {
                return Some(12);
            }
            let months = month % 12;
            Some(months)
        }
        "monthsOfQuarter" => {
            if month % 3 == 0 {
                return Some(3);
            }
            let months = month % 3;
            Some(months)
        }
        "daysOfWeek" => {
            if duration.num_days() % 7 == 0 {
                return Some(7);
            }
            let days = duration.num_days() % 7;
            Some(days)
        }
        "minutesOfHour" => {
            let mins = duration.num_minutes() % 60;
            Some(mins)
        }
        "secondsOfMinute" => {
            let secs = duration.num_seconds() % 60;
            Some(secs)
        }
        "millisecondsOfSecond" => {
            let millis = duration.num_milliseconds() % 1000;
            Some(millis)
        }
        "microsecondsOfSecond" => {
            let micros = duration.num_microseconds().unwrap_or_default() % 1000000;
            Some(micros)
        }
        "nanosecondsOfSecond" => {
            let nanos = duration.num_nanoseconds().unwrap_or_default() % 1000000000;
            Some(nanos)
        }
        _ => None,
    }
}
