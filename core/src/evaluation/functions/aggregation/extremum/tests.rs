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

use std::sync::Arc;

use chrono::{Duration as ChronoDuration, FixedOffset, NaiveDate, NaiveTime};
use drasi_query_ast::ast;

use super::{Max, Min};
use crate::{
    evaluation::{
        context::QueryVariables,
        functions::AggregatingFunction,
        variable_value::{
            duration::Duration, float::Float, zoned_datetime::ZonedDateTime, zoned_time::ZonedTime,
            VariableValue,
        },
        ExpressionEvaluationContext, InstantQueryClock,
    },
    in_memory_index::in_memory_result_index::InMemoryResultIndex,
};

/// Applies three values, reverts the current extreme, then snapshots and
/// reverts the rest, recording every result.
async fn trace(function: &dyn AggregatingFunction, values: [VariableValue; 3]) -> Vec<String> {
    let variables = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
    let expression = ast::FunctionExpression {
        name: "extremum".into(),
        args: vec![],
        position_in_query: 3,
    };
    let mut accumulator = function.initialize_accumulator(
        &context,
        &expression,
        &vec![],
        Arc::new(InMemoryResultIndex::new()),
    );
    let mut out = Vec::new();
    for value in &values {
        let result = function
            .apply(&context, vec![value.clone()], &mut accumulator)
            .await;
        out.push(format!("{result:?}"));
    }
    for value in &values {
        let result = function
            .snapshot(&context, vec![value.clone()], &accumulator)
            .await;
        out.push(format!("{result:?}"));
        let result = function
            .revert(&context, vec![value.clone()], &mut accumulator)
            .await;
        out.push(format!("{result:?}"));
    }
    let result = function
        .snapshot(&context, vec![values[0].clone()], &accumulator)
        .await;
    out.push(format!("{result:?}"));
    out
}

fn time(h: u32, m: u32, s: u32) -> NaiveTime {
    NaiveTime::from_hms_opt(h, m, s).expect("valid time")
}

fn inputs() -> Vec<[VariableValue; 3]> {
    let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).expect("valid date");
    let offset = FixedOffset::east_opt(2 * 3600).expect("valid offset");
    vec![
        [
            VariableValue::Float(Float::from_f64(1.5).expect("finite")),
            VariableValue::Float(Float::from_f64(-2.25).expect("finite")),
            VariableValue::Float(Float::from_f64(3.0).expect("finite")),
        ],
        [
            VariableValue::Integer(5.into()),
            VariableValue::Integer((-3).into()),
            VariableValue::Integer(10.into()),
        ],
        [
            VariableValue::ZonedDateTime(ZonedDateTime::from_epoch_millis(1_000).unwrap()),
            VariableValue::ZonedDateTime(ZonedDateTime::from_epoch_millis(-2_000).unwrap()),
            VariableValue::ZonedDateTime(ZonedDateTime::from_epoch_millis(5_000).unwrap()),
        ],
        [
            VariableValue::Duration(Duration::new(ChronoDuration::milliseconds(1_500), 0, 0)),
            VariableValue::Duration(Duration::new(ChronoDuration::milliseconds(-500), 0, 0)),
            VariableValue::Duration(Duration::new(ChronoDuration::milliseconds(9_000), 0, 0)),
        ],
        [
            VariableValue::Date(date(2020, 1, 1)),
            VariableValue::Date(date(1999, 12, 31)),
            VariableValue::Date(date(2024, 6, 30)),
        ],
        [
            VariableValue::LocalTime(time(10, 0, 0)),
            VariableValue::LocalTime(time(8, 30, 0)),
            VariableValue::LocalTime(time(23, 59, 59)),
        ],
        [
            VariableValue::LocalDateTime(date(2020, 1, 1).and_time(time(10, 0, 0))),
            VariableValue::LocalDateTime(date(1999, 12, 31).and_time(time(8, 30, 0))),
            VariableValue::LocalDateTime(date(2024, 6, 30).and_time(time(23, 59, 59))),
        ],
        [
            VariableValue::ZonedTime(ZonedTime::new(time(10, 0, 0), offset)),
            VariableValue::ZonedTime(ZonedTime::new(time(8, 30, 0), offset)),
            VariableValue::ZonedTime(ZonedTime::new(time(23, 59, 59), offset)),
        ],
        [
            VariableValue::Null,
            VariableValue::Null,
            VariableValue::Null,
        ],
        [
            VariableValue::String("a".into()),
            VariableValue::Bool(true),
            VariableValue::List(vec![]),
        ],
    ]
}

async fn trace_all(function: &dyn AggregatingFunction) -> Vec<String> {
    let mut out = Vec::new();
    for values in inputs() {
        out.extend(trace(function, values).await);
    }
    let variables = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
    let expression = ast::FunctionExpression {
        name: "extremum".into(),
        args: vec![],
        position_in_query: 3,
    };
    let mut accumulator = function.initialize_accumulator(
        &context,
        &expression,
        &vec![],
        Arc::new(InMemoryResultIndex::new()),
    );
    let result = function.apply(&context, vec![], &mut accumulator).await;
    out.push(format!("{result:?}"));
    out
}

#[tokio::test]
async fn min_results_for_every_supported_type() {
    let actual = trace_all(&Min {}).await;
    let expected: Vec<String> = MIN_TRACE.iter().map(|s| s.to_string()).collect();
    assert_eq!(actual, expected, "{actual:#?}");
}

#[tokio::test]
async fn max_results_for_every_supported_type() {
    let actual = trace_all(&Max {}).await;
    let expected: Vec<String> = MAX_TRACE.iter().map(|s| s.to_string()).collect();
    assert_eq!(actual, expected, "{actual:#?}");
}

const MIN_TRACE: &[&str] = &[
    "Ok(Float(1.5))",
    "Ok(Float(-2.25))",
    "Ok(Float(-2.25))",
    "Ok(Float(-2.25))",
    "Ok(Float(-2.25))",
    "Ok(Float(-2.25))",
    "Ok(Float(3))",
    "Ok(Float(3))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Float(5))",
    "Ok(Float(-3))",
    "Ok(Float(-3))",
    "Ok(Integer(-3))",
    "Ok(Float(-3))",
    "Ok(Integer(-3))",
    "Ok(Float(10))",
    "Ok(Integer(10))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(ZonedDateTime(1970-01-01 00:00:01 +00:00))",
    "Ok(ZonedDateTime(1969-12-31 23:59:58 +00:00))",
    "Ok(ZonedDateTime(1969-12-31 23:59:58 +00:00))",
    "Ok(ZonedDateTime(1969-12-31 23:59:58 +00:00))",
    "Ok(ZonedDateTime(1969-12-31 23:59:58 +00:00))",
    "Ok(ZonedDateTime(1969-12-31 23:59:58 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Duration(PT1.5S))",
    "Ok(Duration(-PT0.5S))",
    "Ok(Duration(-PT0.5S))",
    "Ok(Duration(-PT0.5S))",
    "Ok(Duration(-PT0.5S))",
    "Ok(Duration(-PT0.5S))",
    "Ok(Duration(PT9S))",
    "Ok(Duration(PT9S))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Date(2020-01-01))",
    "Ok(Date(1999-12-31))",
    "Ok(Date(1999-12-31))",
    "Ok(Date(1999-12-31))",
    "Ok(Date(1999-12-31))",
    "Ok(Date(1999-12-31))",
    "Ok(Date(2024-06-30))",
    "Ok(Date(2024-06-30))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(LocalTime(10:00:00))",
    "Ok(LocalTime(08:30:00))",
    "Ok(LocalTime(08:30:00))",
    "Ok(LocalTime(08:30:00))",
    "Ok(LocalTime(08:30:00))",
    "Ok(LocalTime(08:30:00))",
    "Ok(LocalTime(23:59:59))",
    "Ok(LocalTime(23:59:59))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(LocalDateTime(2020-01-01 10:00:00))",
    "Ok(LocalDateTime(1999-12-31 08:30:00))",
    "Ok(LocalDateTime(1999-12-31 08:30:00))",
    "Ok(LocalDateTime(1999-12-31 08:30:00))",
    "Ok(LocalDateTime(1999-12-31 08:30:00))",
    "Ok(LocalDateTime(1999-12-31 08:30:00))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Time(18:00:00))",
    "Ok(Time(15:00:00))",
    "Ok(Time(06:29:59))",
    "Ok(Time(06:30:00))",
    "Ok(Time(16:30:00))",
    "Ok(Time(06:30:00))",
    "Ok(Time(06:29:59))",
    "Ok(Time(21:59:59))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgument(0) })",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgument(0) })",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Min\", error: InvalidArgumentCount })",
];

const MAX_TRACE: &[&str] = &[
    "Ok(Float(1.5))",
    "Ok(Float(1.5))",
    "Ok(Float(3))",
    "Ok(Float(3))",
    "Ok(Float(3))",
    "Ok(Float(3))",
    "Ok(Float(3))",
    "Ok(Float(3))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Float(5))",
    "Ok(Float(5))",
    "Ok(Float(10))",
    "Ok(Integer(10))",
    "Ok(Float(10))",
    "Ok(Integer(10))",
    "Ok(Float(10))",
    "Ok(Integer(10))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(ZonedDateTime(1970-01-01 00:00:01 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:01 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(ZonedDateTime(1970-01-01 00:00:05 +00:00))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Duration(PT1.5S))",
    "Ok(Duration(PT1.5S))",
    "Ok(Duration(PT9S))",
    "Ok(Duration(PT9S))",
    "Ok(Duration(PT9S))",
    "Ok(Duration(PT9S))",
    "Ok(Duration(PT9S))",
    "Ok(Duration(PT9S))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Date(2020-01-01))",
    "Ok(Date(2020-01-01))",
    "Ok(Date(2024-06-30))",
    "Ok(Date(2024-06-30))",
    "Ok(Date(2024-06-30))",
    "Ok(Date(2024-06-30))",
    "Ok(Date(2024-06-30))",
    "Ok(Date(2024-06-30))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(LocalTime(10:00:00))",
    "Ok(LocalTime(10:00:00))",
    "Ok(LocalTime(23:59:59))",
    "Ok(LocalTime(23:59:59))",
    "Ok(LocalTime(23:59:59))",
    "Ok(LocalTime(23:59:59))",
    "Ok(LocalTime(23:59:59))",
    "Ok(LocalTime(23:59:59))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(LocalDateTime(2020-01-01 10:00:00))",
    "Ok(LocalDateTime(2020-01-01 10:00:00))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(LocalDateTime(2024-06-30 23:59:59))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Time(18:00:00))",
    "Ok(Time(16:30:00))",
    "Ok(Time(21:59:58))",
    "Ok(Time(21:59:59))",
    "Ok(Time(07:59:59))",
    "Ok(Time(21:59:59))",
    "Ok(Time(06:29:59))",
    "Ok(Time(21:59:59))",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgument(0) })",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgument(0) })",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgument(0) })",
    "Ok(Null)",
    "Err(FunctionError { function_name: \"Max\", error: InvalidArgumentCount })",
];
