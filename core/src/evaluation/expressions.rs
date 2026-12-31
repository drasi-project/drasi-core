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

mod binary;
#[cfg(test)]
mod tests;
mod unary;

use std::collections::BTreeMap;
use std::sync::Arc;

use async_recursion::async_recursion;
use drasi_query_ast::ast;

use crate::interface::{ResultKey, ResultOwner};
use crate::{evaluation::variable_value::VariableValue, interface::ResultIndex};

use super::{
    context::{ExpressionEvaluationContext, SideEffects},
    functions::{aggregation::Accumulator, Function, FunctionRegistry},
    EvaluationError, FunctionEvaluationError,
};

/// The name of the result column of a projected expression: its alias, or else a
/// name from its form, such as the key of a property.
pub fn column_name(expression: &ast::Expression) -> &str {
    match expression {
        ast::Expression::UnaryExpression(expression) => match expression {
            ast::UnaryExpression::Property { name: _, key } => key,
            ast::UnaryExpression::ExpressionProperty { key, exp: _ } => key,
            ast::UnaryExpression::Parameter(p) => p,
            ast::UnaryExpression::Alias { source: _, alias } => alias,
            ast::UnaryExpression::Identifier(id) => id,
            _ => "expression",
        },
        ast::Expression::BinaryExpression(_) => "expression",
        ast::Expression::FunctionExpression(f) => &f.name,
        ast::Expression::CaseExpression(_) => "case",
        ast::Expression::ListExpression(_) => "list",
        ast::Expression::ObjectExpression(_) => "object",
        ast::Expression::IteratorExpression(_) => "iterator",
    }
}

pub struct ExpressionEvaluator {
    functions: Arc<FunctionRegistry>,
    result_index: Arc<dyn ResultIndex>,
}

impl ExpressionEvaluator {
    pub fn new(
        functions: Arc<FunctionRegistry>,
        result_index: Arc<dyn ResultIndex>,
    ) -> ExpressionEvaluator {
        ExpressionEvaluator {
            functions,
            result_index,
        }
    }

    #[async_recursion]
    pub async fn evaluate_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::Expression,
    ) -> Result<VariableValue, EvaluationError> {
        match expression {
            ast::Expression::UnaryExpression(expression) => {
                self.evaluate_unary_expression(context, expression).await
            }
            ast::Expression::BinaryExpression(expression) => {
                self.evaluate_binary_expression(context, expression).await
            }
            ast::Expression::FunctionExpression(expression) => {
                self.evaluate_function_expression(context, expression).await
            }
            ast::Expression::CaseExpression(expression) => {
                self.evaluate_case_expression(context, expression).await
            }
            ast::Expression::ListExpression(expression) => {
                self.evaluate_list_expression(context, expression).await
            }
            ast::Expression::ObjectExpression(expression) => {
                self.evaluate_object_expression(context, expression).await
            }
            ast::Expression::IteratorExpression(expression) => {
                self.evaluate_iterator_expression(context, expression).await
            }
        }
    }

    pub async fn evaluate_predicate(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::Expression,
    ) -> Result<bool, EvaluationError> {
        let value = self.evaluate_expression(context, expression).await?;
        match value {
            // Value::Bool(b) => Ok(VariableValue::Bool(b)),
            VariableValue::Bool(b) => Ok(b),
            _ => Ok(false),
        }
    }

    pub async fn evaluate_projection_field(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::Expression,
    ) -> Result<(String, VariableValue), EvaluationError> {
        let value = self.evaluate_expression(context, expression).await?;
        Ok((column_name(expression).to_string(), value))
    }

    async fn evaluate_function_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::FunctionExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let result = match self.functions.get_function(&expression.name) {
            Some(function) => match function.as_ref() {
                Function::Scalar(scalar) => {
                    let mut values = Vec::new();
                    for arg in &expression.args {
                        values.push(self.evaluate_expression(context, arg).await?);
                    }
                    scalar
                        .call(context, expression, values)
                        .await
                        .map_err(EvaluationError::FunctionError)?
                }
                Function::LazyScalar(scalar) => scalar
                    .call(context, expression, &expression.args)
                    .await
                    .map_err(EvaluationError::FunctionError)?,
                Function::Aggregating(aggregate) => {
                    let mut values = Vec::new();
                    for arg in &expression.args {
                        values.push(self.evaluate_expression(context, arg).await?);
                    }
                    let grouping_keys = Arc::new(match context.output_grouping_key() {
                        Some(group_expressions) => {
                            let mut grouping_keys = Vec::new();
                            for group_expression in group_expressions {
                                grouping_keys.push(
                                    self.evaluate_expression(context, group_expression).await?,
                                );
                            }
                            grouping_keys
                        }
                        None => Vec::new(),
                    });

                    let result_key = ResultKey::GroupBy(grouping_keys.clone());
                    let result_owner = ResultOwner::Function(expression.position_in_query);

                    let mut accumulator = {
                        if aggregate.accumulator_is_lazy() {
                            aggregate.initialize_accumulator(
                                context,
                                expression,
                                &grouping_keys,
                                self.result_index.clone(),
                            )
                        } else {
                            match self.result_index.get(&result_key, &result_owner).await? {
                                Some(acc) => Accumulator::Value(acc),
                                None => aggregate.initialize_accumulator(
                                    context,
                                    expression,
                                    &grouping_keys,
                                    self.result_index.clone(),
                                ),
                            }
                        }
                    };

                    let result = match context.side_effects() {
                        SideEffects::Apply => aggregate
                            .apply(context, values, &mut accumulator)
                            .await
                            .map_err(EvaluationError::FunctionError)?,
                        SideEffects::RevertForUpdate | SideEffects::RevertForDelete => aggregate
                            .revert(context, values, &mut accumulator)
                            .await
                            .map_err(EvaluationError::FunctionError)?,
                        SideEffects::Snapshot => aggregate
                            .snapshot(context, values, &accumulator)
                            .await
                            .map_err(EvaluationError::FunctionError)?,
                    };

                    //println!("{:?} {}{} : {:?}", context.side_effects(), expression.name, expression.position_in_query, result);

                    match accumulator {
                        super::functions::aggregation::Accumulator::Value(va) => {
                            self.result_index
                                .set(result_key, result_owner, Some(va))
                                .await?
                        }
                        super::functions::aggregation::Accumulator::LazySortedSet(
                            mut accumulator,
                        ) => accumulator.commit().await?,
                    };

                    result
                }
                Function::ContextMutator(context_mutator) => {
                    if expression.args.is_empty() {
                        VariableValue::Null
                    } else {
                        let new_context = match context_mutator.call(context, expression).await {
                            Ok(new_context) => new_context,
                            Err(e) => {
                                return Err(EvaluationError::FunctionError(e));
                            }
                        };

                        self.evaluate_expression(&new_context, &expression.args[0])
                            .await?
                    }
                }
            },
            None => {
                return Err(EvaluationError::UnknownFunction(
                    expression.name.to_string(),
                ))
            }
        };

        Ok(result)
    }

    async fn evaluate_case_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::CaseExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let match_ = match expression.match_ {
            Some(ref match_) => Some(self.evaluate_expression(context, match_).await?),
            None => None,
        };

        for when in &expression.when {
            match match_ {
                Some(ref match_) => {
                    let condition = self.evaluate_expression(context, &when.0).await?;
                    if condition == *match_ {
                        return self.evaluate_expression(context, &when.1).await;
                    }
                }
                None => {
                    let condition = self.evaluate_predicate(context, &when.0).await?;
                    if condition {
                        return self.evaluate_expression(context, &when.1).await;
                    }
                }
            }
        }

        match expression.else_ {
            Some(ref else_) => Ok(self.evaluate_expression(context, else_).await?),
            None => Ok(VariableValue::Null),
        }
    }

    async fn evaluate_list_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::ListExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let mut result = Vec::new();
        for e in &expression.elements {
            result.push(self.evaluate_expression(context, e).await?);
        }

        Ok(VariableValue::List(result))
    }

    async fn evaluate_object_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::ObjectExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let mut result = BTreeMap::new();
        for (key, value) in &expression.elements {
            result.insert(
                key.to_string(),
                self.evaluate_expression(context, value).await?,
            );
        }

        Ok(VariableValue::Object(result))
    }

    pub async fn evaluate_assignment(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::Expression,
    ) -> Result<(Arc<str>, VariableValue), FunctionEvaluationError> {
        match expression {
            ast::Expression::BinaryExpression(exp) => match exp {
                ast::BinaryExpression::Eq(var, val) => {
                    let variable = match *var.clone() {
                        ast::Expression::UnaryExpression(exp) => match exp {
                            ast::UnaryExpression::Identifier(ident) => ident,
                            _ => {
                                return Err(FunctionEvaluationError::InvalidType {
                                    expected: "Identifier expression".to_string(),
                                })
                            }
                        },
                        _ => {
                            return Err(FunctionEvaluationError::InvalidType {
                                expected: "Unary expression".to_string(),
                            })
                        }
                    };
                    let value = match self.evaluate_expression(context, val).await {
                        Ok(value) => value,
                        Err(e) => {
                            return Err(FunctionEvaluationError::EvaluationError(Box::new(e)))
                        }
                    };
                    Ok((variable, value))
                }
                _ => Err(FunctionEvaluationError::InvalidType {
                    expected: "Eq expression".to_string(),
                }),
            },
            _ => Err(FunctionEvaluationError::InvalidType {
                expected: "Binary expression".to_string(),
            }),
        }
    }

    async fn evaluate_iterator_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::IteratorExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let items = self
            .evaluate_expression(context, &expression.list_expression)
            .await?;
        match items {
            VariableValue::Null => Ok(VariableValue::Null),
            VariableValue::List(items) => {
                let mut result = Vec::new();
                let mut variables = context.clone_variables();
                for item in items {
                    if let Some(filter) = &expression.filter {
                        variables
                            .insert(expression.item_identifier.to_string().into(), item.clone());
                        let local_context =
                            ExpressionEvaluationContext::new(&variables, context.clock());
                        if !self.evaluate_predicate(&local_context, filter).await? {
                            continue;
                        }
                    }

                    if let Some(map_expression) = &expression.map_expression {
                        variables
                            .insert(expression.item_identifier.to_string().into(), item.clone());
                        let local_context =
                            ExpressionEvaluationContext::new(&variables, context.clock());
                        let item_result = self
                            .evaluate_expression(&local_context, map_expression)
                            .await?;
                        result.push(item_result);
                    } else {
                        result.push(item);
                    }
                }
                Ok(VariableValue::List(result))
            }
            _ => Err(EvaluationError::InvalidType {
                expected: "List".to_string(),
            }),
        }
    }

    pub async fn reduce_iterator_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::IteratorExpression,
        accumulator_variable: Arc<str>,
    ) -> Result<VariableValue, EvaluationError> {
        let items = self
            .evaluate_expression(context, &expression.list_expression)
            .await?;
        match items {
            VariableValue::Null => Ok(VariableValue::Null),
            VariableValue::List(items) => {
                let mut result = match context.get_variable(accumulator_variable.clone()) {
                    Some(value) => value.clone(),
                    None => VariableValue::Null,
                };
                let mut variables = context.clone_variables();
                for item in items {
                    if let Some(filter) = &expression.filter {
                        variables
                            .insert(expression.item_identifier.to_string().into(), item.clone());
                        let local_context =
                            ExpressionEvaluationContext::new(&variables, context.clock());

                        if !self.evaluate_predicate(&local_context, filter).await? {
                            continue;
                        }
                    }

                    if let Some(map_expression) = &expression.map_expression {
                        variables
                            .insert(expression.item_identifier.to_string().into(), item.clone());
                        let local_context =
                            ExpressionEvaluationContext::new(&variables, context.clock());
                        result = self
                            .evaluate_expression(&local_context, map_expression)
                            .await?;
                        variables.insert(accumulator_variable.to_string().into(), result.clone());
                    }
                }
                Ok(result)
            }
            _ => Err(EvaluationError::InvalidType {
                expected: "List".to_string(),
            }),
        }
    }

    /// Resolves the context result key for the given expression evaluation context.
    /// The result key is either the set of grouping keys or the input grouping hash.
    pub async fn resolve_context_result_key(
        &self,
        context: &ExpressionEvaluationContext<'_>,
    ) -> Result<ResultKey, EvaluationError> {
        let result_key = match context.output_grouping_key() {
            Some(group_expressions) => {
                let mut grouping_vals = Vec::new();
                let mut context = context.clone();
                context.set_side_effects(SideEffects::Snapshot);
                for group_expression in group_expressions {
                    grouping_vals.push(self.evaluate_expression(&context, group_expression).await?);
                }
                ResultKey::GroupBy(Arc::new(grouping_vals))
            }
            None => ResultKey::InputHash(context.input_grouping_hash()),
        };
        Ok(result_key)
    }
}
