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

use std::collections::HashSet;
use thiserror::Error;

use crate::ast::{self, Expression, ParentExpression, ProjectionClause};

#[cfg(test)]
mod tests;

const ERR_PARSE: &str = "parser error";
const ERR_MISSING_GROUP_BY: &str = "Non-grouped RETURN expressions must appear in GROUP BY clause";
const ERR_UNALIASED_COMPLEX: &str = "Complex expression must have an alias";
const ERR_ID_NOT_IN_SCOPE: &str = "Identifier not found in current scope";

/// A parser of one query language into the shared AST.
pub trait QueryParser: Send + Sync {
    /// Parses a query.
    ///
    /// # Errors
    ///
    /// Returns a [`QueryParseError`] for invalid syntax or an invalid
    /// projection.
    fn parse(&self, input: &str) -> Result<ast::Query, QueryParseError>;
}

/// What a parser needs to know about the function registry.
pub trait QueryConfiguration: Send + Sync {
    /// Returns the names of the aggregating functions, which decide grouping
    /// at parse time.
    fn aggregating_function_names(&self) -> HashSet<String>;
}

/// Splits RETURN expressions into a projection: an item list, or grouping
/// keys and aggregates when any expression aggregates.
pub trait IntoProjectionClause {
    /// Returns the projection of these RETURN expressions.
    fn into_projection_clause(self, config: &dyn QueryConfiguration) -> ProjectionClause;
}

impl IntoProjectionClause for Vec<Expression> {
    fn into_projection_clause(self, config: &dyn QueryConfiguration) -> ProjectionClause {
        let mut keys = Vec::new();
        let mut aggs = Vec::new();

        for expr in self {
            if contains_aggregating_function(&expr, config) {
                aggs.push(expr);
            } else {
                keys.push(expr);
            }
        }

        if aggs.is_empty() {
            ProjectionClause::Item(keys)
        } else {
            ProjectionClause::GroupBy {
                grouping: keys,
                aggregates: aggs,
            }
        }
    }
}

/// Whether `expression` calls one of the configuration's aggregating
/// functions anywhere in its tree.
pub fn contains_aggregating_function(
    expression: &Expression,
    config: &dyn QueryConfiguration,
) -> bool {
    let stack = &mut vec![expression];
    let aggr_funcs = config.aggregating_function_names();

    while let Some(expr) = stack.pop() {
        if let Expression::FunctionExpression(ref function) = expr {
            if aggr_funcs.contains(&function.name.to_string()) {
                return true;
            }
        }

        for c in expr.children() {
            stack.push(c);
        }
    }

    false
}

#[derive(Error, Debug)]
pub enum QueryParseError {
    #[error("{ERR_PARSE}: {0}")]
    ParserError(Box<dyn std::error::Error + Send + Sync>),

    #[error("{ERR_MISSING_GROUP_BY}")]
    MissingGroupByKey,

    #[error("{ERR_UNALIASED_COMPLEX}: {0}")]
    UnaliasedComplexExpression(String),

    #[error("{ERR_ID_NOT_IN_SCOPE}: {0}")]
    IdentifierNotInScope(String),
}

// This is used to map the error to a static string for the PEG parser.
// The PEG parser requires &'static str, so we must define const strings. This is a PEG limitation.
// TODO: Should improve this later to provide a more detailed error message.
impl QueryParseError {
    pub fn as_peg_error(&self) -> &'static str {
        match self {
            QueryParseError::ParserError(_) => ERR_PARSE,
            QueryParseError::MissingGroupByKey => ERR_MISSING_GROUP_BY,
            QueryParseError::UnaliasedComplexExpression(_) => ERR_UNALIASED_COMPLEX,
            QueryParseError::IdentifierNotInScope(_) => ERR_ID_NOT_IN_SCOPE,
        }
    }
}
