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

//! Binary operators: logical `AND`/`OR`, and dispatch of the comparison,
//! arithmetic, string and list operators to their helper functions.

mod arithmetic;
mod comparison;
mod list;
mod string;

use std::sync::Arc;

use async_recursion::async_recursion;
use drasi_query_ast::ast;

use super::ExpressionEvaluator;
use crate::evaluation::context::ExpressionEvaluationContext;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::EvaluationError;

#[derive(Clone, Copy)]
enum LogicalOperator {
    And,
    Or,
}

impl ExpressionEvaluator {
    /// Avoids per-node recursion for same-operator AND/OR chains with an explicit
    /// operand stack, preserving eager left-to-right evaluation and the first error.
    /// Alternating AND/OR boundaries and other expression operators still recurse;
    /// this is not a general fix for deeply nested expression trees.
    async fn evaluate_logical_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        left: &ast::Expression,
        right: &ast::Expression,
        operator: LogicalOperator,
    ) -> Result<VariableValue, EvaluationError> {
        let mut result = matches!(operator, LogicalOperator::And);
        let mut operands = vec![right, left];

        while let Some(operand) = operands.pop() {
            match (operator, operand) {
                (
                    LogicalOperator::And,
                    ast::Expression::BinaryExpression(ast::BinaryExpression::And(
                        inner_left,
                        inner_right,
                    )),
                )
                | (
                    LogicalOperator::Or,
                    ast::Expression::BinaryExpression(ast::BinaryExpression::Or(
                        inner_left,
                        inner_right,
                    )),
                ) => {
                    operands.push(inner_right);
                    operands.push(inner_left);
                }
                _ => {
                    let value = self.evaluate_predicate(context, operand).await?;
                    match operator {
                        LogicalOperator::And => result &= value,
                        LogicalOperator::Or => result |= value,
                    }
                }
            }
        }

        Ok(VariableValue::Bool(result))
    }

    #[async_recursion]
    pub(super) async fn evaluate_binary_expression(
        &self,
        context: &ExpressionEvaluationContext<'_>,
        expression: &ast::BinaryExpression,
    ) -> Result<VariableValue, EvaluationError> {
        let result = match expression {
            ast::BinaryExpression::And(c1, c2) => {
                self.evaluate_logical_expression(context, c1, c2, LogicalOperator::And)
                    .await?
            }
            ast::BinaryExpression::Or(c1, c2) => {
                self.evaluate_logical_expression(context, c1, c2, LogicalOperator::Or)
                    .await?
            }
            ast::BinaryExpression::Eq(e1, e2) => comparison::equal(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            ),
            ast::BinaryExpression::Ne(e1, e2) => comparison::not_equal(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            ),
            ast::BinaryExpression::Lt(e1, e2) => comparison::less_than(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Le(e1, e2) => comparison::less_than_or_equal(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Gt(e1, e2) => comparison::greater_than(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Ge(e1, e2) => comparison::greater_than_or_equal(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Add(e1, e2) => arithmetic::add(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Subtract(e1, e2) => arithmetic::subtract(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Multiply(e1, e2) => arithmetic::multiply(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Divide(e1, e2) => arithmetic::divide(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::In(e1, e2) => list::is_in(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Modulo(e1, e2) => arithmetic::modulo(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Exponent(e1, e2) => arithmetic::exponent(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::HasLabel(e1, e2) => has_label(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            )?,
            ast::BinaryExpression::Index(e1, e2) => {
                let index_exp = self.evaluate_expression(context, e2).await?;
                let parent = self.evaluate_expression(context, e1).await?;
                list::index(parent, index_exp)?
            }
            ast::BinaryExpression::StartsWith(e1, e2) => string::starts_with(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            ),
            ast::BinaryExpression::EndsWith(e1, e2) => string::ends_with(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            ),
            ast::BinaryExpression::Contains(e1, e2) => string::contains(
                self.evaluate_expression(context, e1).await?,
                self.evaluate_expression(context, e2).await?,
            ),
        };
        Ok(result)
    }
}

fn has_label(
    subject: VariableValue,
    label: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    let label = match label {
        VariableValue::String(s) => Arc::from(s),
        _ => {
            return Err(EvaluationError::InvalidType {
                expected: "String".to_string(),
            })
        }
    };

    Ok(match subject {
        VariableValue::Element(n) => VariableValue::Bool(n.metadata().labels.contains(&label)),
        _ => VariableValue::Bool(false),
    })
}
