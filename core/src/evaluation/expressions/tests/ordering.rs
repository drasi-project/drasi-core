// Copyright 2025 The Drasi Authors.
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

//! The ordering operators (`<`, `<=`, `>`, `>=`) read one order of a pair of
//! values, so they agree with each other for every pair of operand kinds.

use std::cmp::Ordering;
use std::mem::discriminant;
use std::sync::Arc;

use chrono::{FixedOffset, NaiveDate, NaiveTime, TimeZone};
use drasi_query_ast::ast;

use crate::evaluation::context::QueryVariables;
use crate::evaluation::functions::FunctionRegistry;
use crate::evaluation::variable_value::{
    duration::Duration, float::Float, integer::Integer, zoned_datetime::ZonedDateTime,
    zoned_time::ZonedTime, VariableValue,
};
use crate::evaluation::{
    EvaluationError, ExpressionEvaluationContext, ExpressionEvaluator, InstantQueryClock,
};
use crate::in_memory_index::in_memory_result_index::InMemoryResultIndex;

/// Evaluates `$left <operator> $right` through the expression evaluator.
struct Operators {
    evaluator: ExpressionEvaluator,
    lt: ast::Expression,
    le: ast::Expression,
    gt: ast::Expression,
    ge: ast::Expression,
    eq: ast::Expression,
}

/// The results of the four ordering operators and `=` for one pair.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Results {
    lt: bool,
    le: bool,
    gt: bool,
    ge: bool,
    eq: bool,
}

impl Operators {
    fn new() -> Self {
        let parse = |operator: &str| {
            drasi_query_cypher::parse_expression(&format!("$left {operator} $right")).unwrap()
        };
        Self {
            evaluator: ExpressionEvaluator::new(
                Arc::new(FunctionRegistry::new()),
                Arc::new(InMemoryResultIndex::new()),
            ),
            lt: parse("<"),
            le: parse("<="),
            gt: parse(">"),
            ge: parse(">="),
            eq: parse("="),
        }
    }

    async fn evaluate(
        &self,
        expression: &ast::Expression,
        left: &VariableValue,
        right: &VariableValue,
    ) -> Result<VariableValue, EvaluationError> {
        let mut variables = QueryVariables::new();
        variables.insert("left".into(), left.clone());
        variables.insert("right".into(), right.clone());
        let context =
            ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
        self.evaluator
            .evaluate_expression(&context, expression)
            .await
    }

    async fn holds(
        &self,
        expression: &ast::Expression,
        left: &VariableValue,
        right: &VariableValue,
    ) -> bool {
        match self.evaluate(expression, left, right).await {
            Ok(VariableValue::Bool(result)) => result,
            other => panic!("{left:?} and {right:?}: not a boolean: {other:?}"),
        }
    }

    async fn results(&self, left: &VariableValue, right: &VariableValue) -> Results {
        Results {
            lt: self.holds(&self.lt, left, right).await,
            le: self.holds(&self.le, left, right).await,
            gt: self.holds(&self.gt, left, right).await,
            ge: self.holds(&self.ge, left, right).await,
            eq: self.holds(&self.eq, left, right).await,
        }
    }

    /// Asserts that all four operators, in both operand orders, read `left`
    /// as `expected` relative to `right`.
    async fn assert_order(&self, left: &VariableValue, right: &VariableValue, expected: Ordering) {
        let forward = self.results(left, right).await;
        let backward = self.results(right, left).await;
        let context = format!("{left:?} and {right:?}");
        assert_eq!(forward.lt, expected == Ordering::Less, "{context}: <");
        assert_eq!(forward.le, expected != Ordering::Greater, "{context}: <=");
        assert_eq!(forward.gt, expected == Ordering::Greater, "{context}: >");
        assert_eq!(forward.ge, expected != Ordering::Less, "{context}: >=");
        assert_eq!(backward.lt, forward.gt, "{context}: reversed <");
        assert_eq!(backward.le, forward.ge, "{context}: reversed <=");
        assert_eq!(backward.gt, forward.lt, "{context}: reversed >");
        assert_eq!(backward.ge, forward.le, "{context}: reversed >=");
    }

    /// Asserts that no ordering operator holds for the pair in either order.
    async fn assert_unordered(&self, left: &VariableValue, right: &VariableValue) {
        for (left, right) in [(left, right), (right, left)] {
            let results = self.results(left, right).await;
            assert!(
                !(results.lt || results.le || results.gt || results.ge),
                "{left:?} and {right:?}: {results:?}"
            );
        }
    }
}

fn date(year: i32, month: u32, day: u32) -> VariableValue {
    VariableValue::Date(NaiveDate::from_ymd_opt(year, month, day).unwrap())
}

fn local_time(hour: u32, minute: u32) -> VariableValue {
    VariableValue::LocalTime(NaiveTime::from_hms_opt(hour, minute, 0).unwrap())
}

fn local_date_time(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> VariableValue {
    VariableValue::LocalDateTime(
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap(),
    )
}

fn offset(hours: i32) -> FixedOffset {
    FixedOffset::east_opt(hours * 3600).unwrap()
}

fn zoned_time(hour: u32, minute: u32, offset_hours: i32) -> VariableValue {
    VariableValue::ZonedTime(ZonedTime::new(
        NaiveTime::from_hms_opt(hour, minute, 0).unwrap(),
        offset(offset_hours),
    ))
}

fn zoned_date_time(
    (year, month, day): (i32, u32, u32),
    (hour, minute): (u32, u32),
    offset_hours: i32,
) -> VariableValue {
    VariableValue::ZonedDateTime(ZonedDateTime::new(
        offset(offset_hours)
            .with_ymd_and_hms(year, month, day, hour, minute, 0)
            .single()
            .unwrap(),
        None,
    ))
}

fn duration(years: i64, months: i64, hours: i64) -> VariableValue {
    VariableValue::Duration(Duration::new(chrono::Duration::hours(hours), years, months))
}

/// Values of every temporal kind. Among the values of one kind, two that are
/// equal in order are also equal by `=`.
fn temporal_samples() -> Vec<VariableValue> {
    vec![
        date(1969, 12, 31),
        date(1970, 1, 1),
        date(2024, 3, 15),
        local_time(0, 0),
        local_time(9, 30),
        local_time(23, 59),
        local_date_time(1969, 12, 31, 23, 0),
        local_date_time(1970, 1, 1, 0, 0),
        local_date_time(1970, 1, 1, 9, 30),
        local_date_time(2024, 3, 15, 0, 0),
        zoned_time(0, 0, 0),
        zoned_time(9, 30, 0),
        zoned_time(9, 30, 2),
        zoned_time(23, 0, -5),
        zoned_date_time((1970, 1, 1), (0, 0), 0),
        zoned_date_time((1970, 1, 1), (9, 30), 2),
        zoned_date_time((1969, 12, 31), (23, 0), -5),
        zoned_date_time((2024, 3, 15), (0, 0), 0),
        duration(0, 0, 24),
        duration(0, 0, 36),
        duration(0, 1, 0),
        duration(1, 0, 0),
    ]
}

fn is_duration(value: &VariableValue) -> bool {
    matches!(value, VariableValue::Duration(_))
}

#[tokio::test]
async fn ordering_operators_agree_for_every_pair_of_temporal_kinds() {
    let operators = Operators::new();
    let values = temporal_samples();

    for left in &values {
        for right in &values {
            let forward = operators.results(left, right).await;
            let backward = operators.results(right, left).await;
            let context = format!("{left:?} and {right:?}: {forward:?}, reversed {backward:?}");

            // `a < b` is `b > a`, and `a <= b` is `b >= a`.
            assert_eq!(forward.lt, backward.gt, "{context}");
            assert_eq!(forward.le, backward.ge, "{context}");

            // `a <= b` is `a < b OR a = b` where `=` is defined: within a kind.
            if discriminant(left) == discriminant(right) {
                assert_eq!(forward.le, forward.lt || forward.eq, "{context}");
                assert_eq!(forward.ge, forward.gt || forward.eq, "{context}");
            }

            // Dates and times of every kind are ordered with each other, and
            // durations with durations; a duration has no order with the rest.
            if is_duration(left) == is_duration(right) {
                assert!(
                    [forward.lt, forward.gt, forward.le && forward.ge]
                        .into_iter()
                        .filter(|holds| *holds)
                        .count()
                        == 1,
                    "{context}"
                );
                assert_eq!(forward.le, !forward.gt, "{context}");
                assert_eq!(forward.ge, !forward.lt, "{context}");
            } else {
                assert!(
                    !(forward.lt || forward.le || forward.gt || forward.ge),
                    "{context}"
                );
            }
        }
    }
}

/// The pairs that some of the four operators did not handle. A date is its
/// midnight and a time is on 1970-01-01; a value without a zone is read as
/// UTC beside a zoned date and time, and beside a zoned time by wall clock.
#[tokio::test]
async fn date_and_time_kinds_are_ordered_in_both_operand_orders() {
    let operators = Operators::new();
    for (left, right, expected) in [
        // Date and LocalTime.
        (date(2024, 3, 15), local_time(9, 30), Ordering::Greater),
        (date(1970, 1, 1), local_time(9, 30), Ordering::Less),
        (date(1970, 1, 1), local_time(0, 0), Ordering::Equal),
        // Date and ZonedTime: the wall-clock time, whatever its offset.
        (date(1970, 1, 1), zoned_time(9, 30, 2), Ordering::Less),
        (date(1970, 1, 1), zoned_time(1, 0, 5), Ordering::Less),
        (date(1970, 1, 1), zoned_time(0, 0, -5), Ordering::Equal),
        (date(1970, 1, 2), zoned_time(23, 0, -5), Ordering::Greater),
        // Date and ZonedDateTime: the date's midnight in UTC.
        (
            date(2024, 3, 15),
            zoned_date_time((2024, 3, 15), (1, 0), 2),
            Ordering::Greater,
        ),
        (
            date(2024, 3, 15),
            zoned_date_time((2024, 3, 14), (23, 0), -5),
            Ordering::Less,
        ),
        (
            date(2024, 3, 15),
            zoned_date_time((2024, 3, 15), (2, 0), 2),
            Ordering::Equal,
        ),
        // LocalTime and ZonedTime: by wall clock.
        (local_time(9, 30), zoned_time(9, 30, 2), Ordering::Equal),
        (local_time(8, 0), zoned_time(9, 30, 2), Ordering::Less),
        (local_time(10, 0), zoned_time(9, 30, -5), Ordering::Greater),
        // LocalTime and ZonedDateTime: the time on 1970-01-01 in UTC.
        (
            local_time(9, 30),
            zoned_date_time((1970, 1, 1), (9, 30), 2),
            Ordering::Greater,
        ),
        (
            local_time(7, 30),
            zoned_date_time((1970, 1, 1), (9, 30), 2),
            Ordering::Equal,
        ),
        (
            local_time(23, 59),
            zoned_date_time((2024, 3, 15), (0, 0), 0),
            Ordering::Less,
        ),
        // LocalDateTime and ZonedTime: by wall clock on 1970-01-01.
        (
            local_date_time(1970, 1, 1, 9, 30),
            zoned_time(9, 30, 2),
            Ordering::Equal,
        ),
        (
            local_date_time(2024, 3, 15, 0, 0),
            zoned_time(23, 0, -5),
            Ordering::Greater,
        ),
        (
            local_date_time(1969, 12, 31, 23, 0),
            zoned_time(0, 0, 0),
            Ordering::Less,
        ),
        // LocalDateTime and ZonedDateTime: the local value in UTC.
        (
            local_date_time(1970, 1, 1, 9, 30),
            zoned_date_time((1970, 1, 1), (9, 30), 2),
            Ordering::Greater,
        ),
        (
            local_date_time(1970, 1, 1, 7, 30),
            zoned_date_time((1970, 1, 1), (9, 30), 2),
            Ordering::Equal,
        ),
        (
            local_date_time(2024, 3, 14, 23, 0),
            zoned_date_time((2024, 3, 15), (0, 0), 0),
            Ordering::Less,
        ),
    ] {
        operators.assert_order(&left, &right, expected).await;
    }
}

/// Two zoned values are ordered as instants, a zoned time on 1970-01-01 at
/// its own offset.
#[tokio::test]
async fn zoned_values_are_ordered_as_instants() {
    let operators = Operators::new();
    for (left, right, expected) in [
        (zoned_time(10, 0, 1), zoned_time(9, 30, 0), Ordering::Less),
        (zoned_time(9, 30, 2), zoned_time(9, 30, 0), Ordering::Less),
        (
            zoned_time(9, 30, -5),
            zoned_time(9, 30, 0),
            Ordering::Greater,
        ),
        (
            zoned_date_time((2024, 3, 15), (1, 0), 2),
            zoned_date_time((2024, 3, 15), (0, 0), 0),
            Ordering::Less,
        ),
        // 09:30+02:00 is 07:30 UTC, whatever the offset of the other operand.
        (
            zoned_time(9, 30, 2),
            zoned_date_time((1970, 1, 1), (8, 0), 0),
            Ordering::Less,
        ),
        (
            zoned_time(9, 30, 2),
            zoned_date_time((1970, 1, 1), (7, 0), 0),
            Ordering::Greater,
        ),
        (
            zoned_time(9, 30, 2),
            zoned_date_time((1970, 1, 1), (2, 30), -5),
            Ordering::Equal,
        ),
    ] {
        operators.assert_order(&left, &right, expected).await;
    }
}

#[tokio::test]
async fn durations_are_ordered_with_thirty_day_months() {
    let operators = Operators::new();
    for (left, right, expected) in [
        (duration(0, 0, 24), duration(0, 0, 36), Ordering::Less),
        (
            duration(0, 1, 0),
            duration(0, 0, 29 * 24),
            Ordering::Greater,
        ),
        (duration(1, 0, 0), duration(0, 11, 0), Ordering::Greater),
        (duration(1, 0, 0), duration(0, 13, 0), Ordering::Less),
        (duration(0, 0, 36), duration(0, 0, 36), Ordering::Equal),
    ] {
        operators.assert_order(&left, &right, expected).await;
    }
}

#[tokio::test]
async fn a_duration_too_long_to_compare_is_an_overflow_error() {
    let operators = Operators::new();
    let longest = VariableValue::Duration(Duration::new(chrono::Duration::zero(), i64::MAX, 0));
    for expression in [&operators.lt, &operators.le, &operators.gt, &operators.ge] {
        for (left, right) in [
            (&longest, &duration(0, 0, 24)),
            (&duration(0, 0, 24), &longest),
        ] {
            assert!(matches!(
                operators.evaluate(expression, left, right).await,
                Err(EvaluationError::OverflowError)
            ));
        }
    }
}

#[tokio::test]
async fn strings_are_ordered_by_code_point() {
    let operators = Operators::new();
    let text = |text: &str| VariableValue::String(text.to_string());
    for (left, right, expected) in [
        ("a", "b", Ordering::Less),
        ("b", "a", Ordering::Greater),
        ("a", "a", Ordering::Equal),
        ("", "a", Ordering::Less),
        ("ab", "abc", Ordering::Less),
        ("abd", "abc", Ordering::Greater),
        ("Alice", "M", Ordering::Less),
        ("Zoe", "M", Ordering::Greater),
        // Upper case is before lower case, and digits are compared as text.
        ("B", "a", Ordering::Less),
        ("10", "9", Ordering::Less),
        // Beyond ASCII, and beyond the Basic Multilingual Plane, where code
        // point order differs from UTF-16 code unit order.
        ("z", "\u{e9}", Ordering::Less),
        ("\u{ff5e}", "\u{1f600}", Ordering::Less),
    ] {
        operators
            .assert_order(&text(left), &text(right), expected)
            .await;
        let results = operators.results(&text(left), &text(right)).await;
        assert_eq!(results.le, results.lt || results.eq, "{left:?} {right:?}");
        assert_eq!(results.ge, results.gt || results.eq, "{left:?} {right:?}");
    }
}

#[tokio::test]
async fn string_literals_are_ordered() {
    let evaluator = ExpressionEvaluator::new(
        Arc::new(FunctionRegistry::new()),
        Arc::new(InMemoryResultIndex::new()),
    );
    let variables = QueryVariables::new();
    let context =
        ExpressionEvaluationContext::new(&variables, Arc::new(InstantQueryClock::new(0, 0)));
    for (text, expected) in [
        ("'a' < 'b'", true),
        ("'b' < 'a'", false),
        ("'a' <= 'a'", true),
        ("'b' > 'a'", true),
        ("'a' >= 'b'", false),
        ("'Alice' < 'M'", true),
        ("'Zoe' < 'M'", false),
    ] {
        let expression = drasi_query_cypher::parse_expression(text).unwrap();
        assert_eq!(
            evaluator
                .evaluate_expression(&context, &expression)
                .await
                .unwrap(),
            VariableValue::Bool(expected),
            "{text}"
        );
    }
}

/// Numbers keep their order, and a pair with no order compares false with
/// every ordering operator.
#[tokio::test]
async fn numbers_are_ordered_and_other_pairs_are_not() {
    let operators = Operators::new();
    let integer = |value: i64| VariableValue::Integer(Integer::from(value));
    let float = |value: f64| VariableValue::Float(Float::from(value));
    for (left, right, expected) in [
        (integer(1), integer(2), Ordering::Less),
        (integer(2), float(1.5), Ordering::Greater),
        (float(2.0), integer(2), Ordering::Equal),
        (float(-0.5), float(0.5), Ordering::Less),
    ] {
        operators.assert_order(&left, &right, expected).await;
    }

    let text = VariableValue::String("a".to_string());
    for (left, right) in [
        (float(f64::NAN), integer(1)),
        (float(f64::NAN), float(f64::NAN)),
        (VariableValue::Null, integer(1)),
        (VariableValue::Null, VariableValue::Null),
        (text.clone(), integer(1)),
        (text.clone(), date(1970, 1, 1)),
        (text, VariableValue::Null),
        (VariableValue::Bool(false), VariableValue::Bool(true)),
        (integer(1), date(1970, 1, 1)),
        (integer(1), duration(0, 0, 24)),
        (
            VariableValue::List(vec![integer(1)]),
            VariableValue::List(vec![integer(2)]),
        ),
    ] {
        operators.assert_unordered(&left, &right).await;
    }
}
