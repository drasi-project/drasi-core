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

use crate::evaluation::functions::ScalarFunction;
use crate::evaluation::variable_value::duration::Duration;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};
use async_trait::async_trait;
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate};
use drasi_query_ast::ast;

#[derive(Debug)]
pub struct InMonths {}

#[async_trait]
impl ScalarFunction for InMonths {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 2 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        match (&args[0], &args[1]) {
            (VariableValue::Date(start), VariableValue::Date(end)) => {
                let end_date = end;
                let start_date = start;

                let (years_diff, months_diff) = calculate_year_month(start_date, end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::Date(_start), VariableValue::LocalTime(_end)) => Ok(
                VariableValue::Duration(Duration::new(ChronoDuration::days(0), 0, 0)),
            ),
            (VariableValue::Date(_start), VariableValue::ZonedTime(_end)) => Ok(
                VariableValue::Duration(Duration::new(ChronoDuration::days(0), 0, 0)),
            ),
            (VariableValue::Date(start), VariableValue::LocalDateTime(end)) => {
                let end_date = end.date();
                let start_date = start;

                let (years_diff, months_diff) = calculate_year_month(start_date, &end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::Date(start), VariableValue::ZonedDateTime(end)) => {
                let end_date = end.datetime().date_naive();
                let start_date = start;

                let (years_diff, months_diff) = calculate_year_month(start_date, &end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::LocalTime(_), VariableValue::LocalTime(_))
            | (VariableValue::LocalTime(_), VariableValue::Date(_))
            | (VariableValue::LocalTime(_), VariableValue::LocalDateTime(_))
            | (VariableValue::LocalTime(_), VariableValue::ZonedTime(_))
            | (VariableValue::LocalTime(_), VariableValue::ZonedDateTime(_)) => Ok(
                VariableValue::Duration(Duration::new(ChronoDuration::days(0), 0, 0)),
            ),
            (VariableValue::ZonedTime(_), VariableValue::LocalTime(_))
            | (VariableValue::ZonedTime(_), VariableValue::Date(_))
            | (VariableValue::ZonedTime(_), VariableValue::LocalDateTime(_))
            | (VariableValue::ZonedTime(_), VariableValue::ZonedTime(_))
            | (VariableValue::ZonedTime(_), VariableValue::ZonedDateTime(_)) => Ok(
                VariableValue::Duration(Duration::new(ChronoDuration::days(0), 0, 0)),
            ),
            (VariableValue::LocalDateTime(start), VariableValue::LocalDateTime(end)) => {
                let end_date = end.date();
                let start_date = start.date();

                let (years_diff, months_diff) = calculate_year_month(&start_date, &end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::LocalDateTime(_), VariableValue::LocalTime(_))
            | (VariableValue::LocalDateTime(_), VariableValue::ZonedTime(_)) => Ok(
                VariableValue::Duration(Duration::new(ChronoDuration::days(0), 0, 0)),
            ),
            (VariableValue::LocalDateTime(start), VariableValue::Date(end)) => {
                let end_date = end;
                let start_date = start.date();

                let (years_diff, months_diff) = calculate_year_month(&start_date, end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::LocalDateTime(start), VariableValue::ZonedDateTime(end)) => {
                let end_date = end.datetime().date_naive();
                let start_date = start.date();

                let (years_diff, months_diff) = calculate_year_month(&start_date, &end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::ZonedDateTime(end)) => {
                let end_date = end.datetime().fixed_offset().date_naive();
                let start_date = start.datetime().fixed_offset().date_naive();

                let (years_diff, months_diff) = calculate_year_month(&start_date, &end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::LocalDateTime(end)) => {
                let end_date = end.date();
                let start_date = start.datetime().fixed_offset().date_naive();

                let (years_diff, months_diff) = calculate_year_month(&start_date, &end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::ZonedDateTime(start), VariableValue::Date(end)) => {
                let end_date = end;
                let start_date = start.datetime().fixed_offset().date_naive();

                let (years_diff, months_diff) = calculate_year_month(&start_date, end_date);
                Ok(VariableValue::Duration(Duration::new(
                    ChronoDuration::days(0),
                    years_diff,
                    months_diff,
                )))
            }
            (VariableValue::ZonedDateTime(_), VariableValue::LocalTime(_))
            | (VariableValue::ZonedDateTime(_), VariableValue::ZonedTime(_)) => Ok(
                VariableValue::Duration(Duration::new(ChronoDuration::days(0), 0, 0)),
            ),
            _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
        }
    }
}

fn calculate_year_month(start: &NaiveDate, end: &NaiveDate) -> (i64, i64) {
    let months_diff = end.month() as i64 - start.month() as i64;
    let years_diff = (end.year() - start.year()) as i64;

    let result_month = if months_diff >= 0 {
        (years_diff * 12) + months_diff
    } else {
        (years_diff - 1) * 12 + (months_diff + 12)
    };

    (result_month / 12, result_month % 12)
}
