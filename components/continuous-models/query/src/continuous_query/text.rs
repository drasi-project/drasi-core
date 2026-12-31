// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The text of a query: its parser, and the labels and columns that it names.

use std::{collections::BTreeSet, fmt, sync::Arc};

use drasi_contracts::contract::prelude::*;
use drasi_core::{
    evaluation::{
        column_name,
        functions::{past::RegisterPastFunctions, FunctionRegistry},
    },
    in_memory_index::in_memory_session::in_memory_index_set,
    query::QueryBuilder,
};
use drasi_functions_cypher::CypherFunctionSet;
use drasi_functions_gql::GqlFunctionSet;
use drasi_query_ast::{
    api::{QueryParseError, QueryParser},
    ast::{
        BinaryExpression, Expression, FunctionExpression, Literal, ParentExpression,
        ProjectionClause, Query, QueryPart, UnaryExpression,
    },
};
use drasi_query_cypher::CypherParser;
use drasi_query_gql::GqlParser;

use super::{rows::MEMBERS, QueryJoin, QueryLanguage, QuerySettings};

fn language(language: QueryLanguage) -> (Arc<dyn QueryParser>, Arc<FunctionRegistry>) {
    let functions = Arc::new(FunctionRegistry::new());
    match language {
        QueryLanguage::Cypher => {
            let functions = functions.with_cypher_function_set();
            (Arc::new(CypherParser::new(functions.clone())), functions)
        }
        QueryLanguage::Gql => {
            let functions = functions.with_gql_function_set();
            (Arc::new(GqlParser::new(functions.clone())), functions)
        }
    }
}

/// An error that says what is wrong with the text.
pub(super) fn refused(why: impl fmt::Display) -> Error {
    Error::at("config.query", why)
}

/// Reads the text, and refuses one that the engine cannot run.
pub(super) fn parse(settings: &QuerySettings) -> Result<Query> {
    // A name in backticks can have one, and so could be the name of the count of members.
    if settings.query.contains('\0') {
        return Err(refused("the text has a NUL character"));
    }
    let (parser, functions) = language(settings.language);
    let builder = with_settings(settings, parser, functions);
    builder.parse().map_err(refused)
}

fn with_settings(
    settings: &QuerySettings,
    parser: Arc<dyn QueryParser>,
    functions: Arc<FunctionRegistry>,
) -> QueryBuilder {
    QueryBuilder::new(&settings.query, parser)
        .with_function_registry(functions)
        .with_joins(settings.joins.iter().map(Into::into).collect())
}

/// The engine that runs the text. It also counts what is in each group
/// ([`rows::MEMBERS`]).
pub(super) fn engine(settings: &QuerySettings) -> QueryBuilder {
    let (parser, functions) = language(settings.language);
    with_settings(settings, Arc::new(CountsMembers(parser)), functions)
}

/// Adds the count of the members to each part of the text that makes groups. The part
/// after it reads only the groups that have members, and the rows of the last part take
/// the count with them. The engine itself takes a group for an empty one when its values
/// are what they were before its first member: a sum of 0 looks so, and what is left of
/// a sum of fractions does not.
struct CountsMembers(Arc<dyn QueryParser>);

impl QueryParser for CountsMembers {
    fn parse(&self, text: &str) -> Result<Query, QueryParseError> {
        let mut query = self.0.parse(text)?;
        let mut before_has_groups = false;
        for (number, part) in query.parts.iter_mut().enumerate() {
            if before_has_groups {
                let members = UnaryExpression::ident(MEMBERS);
                let none = UnaryExpression::literal(Literal::Integer(0));
                part.where_clauses
                    .insert(0, BinaryExpression::gt(members, none));
            }
            before_has_groups = false;
            if let ProjectionClause::GroupBy {
                grouping,
                aggregates,
            } = &mut part.return_clause
            {
                // One aggregate of everything is no group: it has its one row always.
                before_has_groups = !grouping.iter().all(is_constant);
                if before_has_groups {
                    // The engine keeps the state of a function by its place in the text,
                    // and no other one is behind the end.
                    let place = text.len() + 1 + number;
                    let one = vec![UnaryExpression::literal(Literal::Integer(1))];
                    let count = FunctionExpression::function("count".into(), one, place);
                    aggregates.push(UnaryExpression::alias(count, MEMBERS.into()));
                }
            }
        }
        Ok(query)
    }
}

/// Returns whether the expression has one value for every item.
fn is_constant(expression: &Expression) -> bool {
    match expression {
        Expression::UnaryExpression(UnaryExpression::Literal(Literal::Expression(inner))) => {
            is_constant(inner)
        }
        Expression::UnaryExpression(
            UnaryExpression::Literal(_) | UnaryExpression::Parameter(_),
        ) => true,
        // A property and a variable have no children. A function without arguments, such
        // as one of the time, has another value each time.
        other => {
            let children = other.children();
            !children.is_empty() && children.into_iter().all(is_constant)
        }
    }
}

/// The labels that the query reads. None means every label: the text has a node or
/// a relation without one.
pub(super) fn labels(query: &Query, joins: &[QueryJoin]) -> BTreeSet<String> {
    let clauses = query.parts.iter().flat_map(|part| &part.match_clauses);
    let mut labels = BTreeSet::new();
    for clause in clauses {
        let path = clause.path.iter();
        let path = path.flat_map(|(relation, node)| [&relation.labels, &node.labels]);
        for named in std::iter::once(&clause.start.labels).chain(path) {
            if named.is_empty() {
                return BTreeSet::new();
            }
            labels.extend(named.iter().map(|label| label.to_string()));
        }
    }
    // The query makes the relations of a join itself, from the nodes of its keys.
    for join in joins {
        labels.remove(&join.id);
    }
    let keys = joins.iter().flat_map(|join| &join.keys);
    labels.extend(keys.map(|key| key.label.clone()));
    labels
}

/// The rows of the result, with this label. The text does not say the types of the
/// columns.
pub(super) fn rows(query: &Query, label: &str) -> RowSchema {
    let names = columns(query).into_iter().map(column_name);
    RowSchema {
        label: label.to_owned(),
        properties: names.map(PropertySchema::new).collect(),
    }
}

/// Returns whether the text calls a function over the past. The engine says which
/// functions those are: the ones that it has only with an archive.
pub(super) fn reads_the_past(query: &Query) -> bool {
    let past = FunctionRegistry::new();
    past.register_past_functions(in_memory_index_set(false).archive_index);
    let mut left: Vec<&Expression> = query.parts.iter().flat_map(expressions).collect();
    while let Some(expression) = left.pop() {
        if let Expression::FunctionExpression(function) = expression {
            if past.get_function(&function.name).is_some() {
                return true;
            }
        }
        left.extend(expression.children());
    }
    false
}

/// Every expression of the part that is not inside another one.
fn expressions(part: &QueryPart) -> impl Iterator<Item = &Expression> {
    let matched = part.match_clauses.iter().flat_map(|clause| {
        let path = clause.path.iter();
        let path = path.flat_map(|(relation, node)| {
            [&relation.property_predicates, &node.property_predicates]
        });
        std::iter::once(&clause.start.property_predicates)
            .chain(path)
            .flatten()
    });
    let returned = match &part.return_clause {
        ProjectionClause::Item(items) => [items.as_slice(), &[]],
        ProjectionClause::GroupBy {
            grouping,
            aggregates,
        } => [grouping.as_slice(), aggregates],
    };
    let returned = returned.into_iter().flatten();
    matched.chain(&part.where_clauses).chain(returned)
}

fn columns(query: &Query) -> Vec<&Expression> {
    let Some(last) = query.parts.last() else {
        return Vec::new();
    };
    match &last.return_clause {
        ProjectionClause::Item(items) => items.iter().collect(),
        ProjectionClause::GroupBy {
            grouping,
            aggregates,
        } => grouping.iter().chain(aggregates).collect(),
    }
}
