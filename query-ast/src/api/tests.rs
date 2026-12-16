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

use std::collections::HashSet;

use super::*;
use crate::ast::{
    BinaryExpression, CaseExpression, FunctionExpression, IteratorExpression, ListExpression,
    Literal, ObjectExpression, UnaryExpression,
};

struct CountAggregates;

impl QueryConfiguration for CountAggregates {
    fn aggregating_function_names(&self) -> HashSet<String> {
        HashSet::from(["count".to_string()])
    }
}

fn aggregate() -> Expression {
    FunctionExpression::function("count".into(), vec![UnaryExpression::ident("a")], 0)
}

fn plain() -> Expression {
    UnaryExpression::expression_property(UnaryExpression::ident("a"), "x".into())
}

/// One expression per child position of every expression variant, with the
/// aggregate in that position and nowhere else.
fn aggregate_in_each_child_position() -> Vec<(&'static str, Expression)> {
    let mut expressions = vec![
        ("not", UnaryExpression::not(aggregate())),
        (
            "exists",
            Expression::UnaryExpression(UnaryExpression::Exists(Box::new(aggregate()))),
        ),
        ("is null", UnaryExpression::is_null(aggregate())),
        ("is not null", UnaryExpression::is_not_null(aggregate())),
        (
            "variable",
            UnaryExpression::variable("v".into(), aggregate()),
        ),
        ("alias", UnaryExpression::alias(aggregate(), "v".into())),
        (
            "property of an expression",
            UnaryExpression::expression_property(aggregate(), "year".into()),
        ),
        (
            "list range start",
            UnaryExpression::list_range(Some(aggregate()), Some(plain())),
        ),
        (
            "list range end",
            UnaryExpression::list_range(None, Some(aggregate())),
        ),
        (
            "function argument",
            FunctionExpression::function("abs".into(), vec![plain(), aggregate()], 0),
        ),
        (
            "case match",
            CaseExpression::case(Some(aggregate()), vec![(plain(), plain())], None),
        ),
        (
            "case when",
            CaseExpression::case(None, vec![(aggregate(), plain())], None),
        ),
        (
            "case then",
            CaseExpression::case(None, vec![(plain(), aggregate())], None),
        ),
        (
            "case else",
            CaseExpression::case(None, vec![(plain(), plain())], Some(aggregate())),
        ),
        (
            "list element",
            ListExpression::list(vec![plain(), aggregate()]),
        ),
        (
            "object value",
            ObjectExpression::object_from_vec(vec![("k".into(), aggregate())]),
        ),
        (
            "iterator list",
            IteratorExpression::iterator("i".into(), aggregate()),
        ),
        (
            "iterator filter",
            IteratorExpression::iterator_with_filter("i".into(), plain(), aggregate()),
        ),
        (
            "iterator map",
            IteratorExpression::map("i".into(), plain(), aggregate()),
        ),
        (
            "iterator map with filter",
            IteratorExpression::map_with_filter("i".into(), plain(), aggregate(), plain()),
        ),
    ];

    let binary: [(&'static str, fn(Expression, Expression) -> Expression); 20] = [
        ("and", BinaryExpression::and),
        ("or", BinaryExpression::or),
        ("eq", BinaryExpression::eq),
        ("ne", BinaryExpression::ne),
        ("lt", BinaryExpression::lt),
        ("le", BinaryExpression::le),
        ("gt", BinaryExpression::gt),
        ("ge", BinaryExpression::ge),
        ("in", BinaryExpression::in_),
        ("add", BinaryExpression::add),
        ("subtract", BinaryExpression::subtract),
        ("multiply", BinaryExpression::multiply),
        ("divide", BinaryExpression::divide),
        ("modulo", BinaryExpression::modulo),
        ("exponent", BinaryExpression::exponent),
        ("has label", BinaryExpression::has_label),
        ("index", BinaryExpression::index),
        ("starts with", BinaryExpression::starts_with),
        ("ends with", BinaryExpression::ends_with),
        ("contains", BinaryExpression::contains),
    ];
    for (name, build) in binary {
        expressions.push((name, build(aggregate(), plain())));
        expressions.push((name, build(plain(), aggregate())));
    }
    expressions
}

#[test]
fn an_aggregate_in_any_child_position_makes_the_expression_aggregating() {
    for (position, expression) in aggregate_in_each_child_position() {
        assert!(
            contains_aggregating_function(&expression, &CountAggregates),
            "{position}: {expression:?}"
        );
        // One level further down, under an alias as RETURN ... AS writes it.
        let aliased = UnaryExpression::alias(
            UnaryExpression::expression_property(expression, "p".into()),
            "v".into(),
        );
        assert!(
            contains_aggregating_function(&aliased, &CountAggregates),
            "{position}: {aliased:?}"
        );
    }
}

#[test]
fn expressions_without_an_aggregate_call_are_not_aggregating() {
    for expression in [
        plain(),
        UnaryExpression::ident("count"),
        UnaryExpression::parameter("count".into()),
        UnaryExpression::property("a".into(), "count".into()),
        UnaryExpression::literal(Literal::Text("count".into())),
        // A literal's expression is a carried value: it is never evaluated.
        UnaryExpression::literal(Literal::Expression(Box::new(aggregate()))),
        FunctionExpression::function("abs".into(), vec![plain()], 0),
        UnaryExpression::list_range(Some(plain()), None),
        IteratorExpression::map_with_filter("i".into(), plain(), plain(), plain()),
    ] {
        assert!(
            !contains_aggregating_function(&expression, &CountAggregates),
            "{expression:?}"
        );
    }
}

#[test]
fn projection_groups_by_the_expressions_without_an_aggregate() {
    let key = UnaryExpression::alias(plain(), "key".into());
    let under_property = UnaryExpression::alias(
        UnaryExpression::expression_property(aggregate(), "year".into()),
        "year".into(),
    );
    let in_range_bound = BinaryExpression::index(
        plain(),
        UnaryExpression::list_range(None, Some(aggregate())),
    );
    let in_iterator_map = IteratorExpression::map("i".into(), plain(), aggregate());

    assert_eq!(
        vec![
            key.clone(),
            under_property.clone(),
            in_range_bound.clone(),
            in_iterator_map.clone(),
        ]
        .into_projection_clause(&CountAggregates),
        ProjectionClause::GroupBy {
            grouping: vec![key.clone()],
            aggregates: vec![under_property, in_range_bound, in_iterator_map],
        }
    );
    assert_eq!(
        vec![key.clone()].into_projection_clause(&CountAggregates),
        ProjectionClause::Item(vec![key])
    );
}
