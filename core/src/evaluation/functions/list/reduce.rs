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

use crate::evaluation::functions::FunctionRegistry;
use crate::in_memory_index::in_memory_result_index::InMemoryResultIndex;
use async_trait::async_trait;
use std::fmt::Formatter;
use std::sync::{Arc, Weak};

use crate::evaluation::functions::LazyScalarFunction;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{
    ExpressionEvaluationContext, ExpressionEvaluator, FunctionError, FunctionEvaluationError,
};
use drasi_query_ast::api::contains_aggregating_function;
use drasi_query_ast::ast::{self, Expression};

/// The `reduce` function. It evaluates its initializer and its iterator's
/// filter and map expressions with the functions of the registry it is
/// registered in. An argument that calls an aggregating function is an
/// invalid argument.
pub struct Reduce {
    functions: Weak<FunctionRegistry>,
}

impl Reduce {
    /// Returns a `reduce` that calls the functions of `functions`, the
    /// registry it is registered in. The reference is weak, so the registry
    /// and this function do not keep each other alive; once the registry is
    /// dropped, a function call inside `reduce` is an unknown function.
    pub fn new(functions: Weak<FunctionRegistry>) -> Self {
        Reduce { functions }
    }
}

#[async_trait]
impl LazyScalarFunction for Reduce {
    async fn call(
        &self,
        context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: &Vec<ast::Expression>,
    ) -> Result<VariableValue, FunctionError> {
        if args.len() != 2 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }

        let initializer = &args[0];
        let iterator = match &args[1] {
            Expression::IteratorExpression(i) => i,
            _ => return Err(FunctionError::invalid_argument(&expression.name, 1)),
        };

        let functions = self
            .functions
            .upgrade()
            .unwrap_or_else(|| Arc::new(FunctionRegistry::new()));
        // The arguments are evaluated against a result index of their own
        // that is never committed, so an aggregating function in them
        // cannot accumulate across rows.
        for (index, argument) in args.iter().enumerate() {
            if contains_aggregating_function(argument, functions.as_ref()) {
                return Err(FunctionError::invalid_argument(&expression.name, index));
            }
        }
        let evaluator = ExpressionEvaluator::new(functions, Arc::new(InMemoryResultIndex::new()));
        let (accumulator_name, accumulator) =
            match evaluator.evaluate_assignment(context, initializer).await {
                Ok((name, value)) => (name, value),
                Err(e) => return Err(FunctionError::new(&expression.name, e)),
            };

        let mut query_variables = context.clone_variables(); //Retrieve the query variables from the global context
        query_variables.insert(accumulator_name.to_string().into(), accumulator);

        let context = ExpressionEvaluationContext::new(&query_variables, context.clock());
        let result = match evaluator
            .reduce_iterator_expression(&context, iterator, accumulator_name)
            .await
        {
            Ok(value) => value,
            Err(e) => {
                return Err(FunctionError::new(
                    &expression.name,
                    FunctionEvaluationError::EvaluationError(Box::new(e)),
                ))
            }
        };

        Ok(result)
    }
}

impl std::fmt::Debug for Reduce {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "Reduce")
    }
}
