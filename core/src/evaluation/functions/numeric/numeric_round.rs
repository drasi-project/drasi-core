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

use async_trait::async_trait;
use drasi_query_ast::ast;

use crate::evaluation::functions::{checked_float, ScalarFunction};
use crate::evaluation::variable_value::integer::Integer;
use crate::evaluation::variable_value::VariableValue;
use crate::evaluation::{ExpressionEvaluationContext, FunctionError};
use std::collections::HashSet;

use round::{round_down, round_up};

#[derive(Debug)]
pub struct Round {}

#[async_trait]
impl ScalarFunction for Round {
    async fn call(
        &self,
        _context: &ExpressionEvaluationContext,
        expression: &ast::FunctionExpression,
        args: Vec<VariableValue>,
    ) -> Result<VariableValue, FunctionError> {
        if args.is_empty() || args.len() > 3 {
            return Err(FunctionError::invalid_argument_count(&expression.name));
        }
        if args.contains(&VariableValue::Null) {
            return Ok(VariableValue::Null);
        }
        match args.len() {
            1 => {
                match &args[0] {
                    VariableValue::Null => Ok(VariableValue::Null),
                    VariableValue::Integer(n) => Ok(VariableValue::Float(checked_float(
                        &expression.name,
                        n.as_i64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?
                            as f64,
                    )?)),
                    VariableValue::Float(n) => {
                        let input_as_f64 = n
                            .as_f64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?;
                        if input_as_f64.fract() == -0.5 {
                            //Cypher edge case
                            return Ok(VariableValue::Float(checked_float(
                                &expression.name,
                                input_as_f64.trunc(),
                            )?));
                        }
                        Ok(VariableValue::Float(checked_float(
                            &expression.name,
                            n.as_f64()
                                .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                .round(),
                        )?))
                    }
                    _ => Err(FunctionError::invalid_argument(&expression.name, 0)),
                }
            }
            2 => {
                match (&args[0], &args[1]) {
                    (VariableValue::Float(n), VariableValue::Integer(p)) => {
                        let multiplier = 10.0_f64.powi(
                            p.as_i64()
                                .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                as i32,
                        );
                        //edge case

                        if n.as_f64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?
                            > f64::MAX / multiplier
                        {
                            return Ok(VariableValue::Float(n.clone()));
                        }
                        let intermediate_value = n
                            .as_f64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?
                            * multiplier;
                        if intermediate_value.is_sign_negative()
                            && intermediate_value.fract() == -0.5
                        {
                            //Cypher edge case
                            let rounded_value = intermediate_value.trunc() / multiplier;
                            return Ok(VariableValue::Float(checked_float(
                                &expression.name,
                                rounded_value,
                            )?));
                        }
                        let rounded_value = (n
                            .as_f64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?
                            * multiplier)
                            .round()
                            / multiplier;
                        Ok(VariableValue::Float(checked_float(
                            &expression.name,
                            rounded_value,
                        )?))
                    }
                    (VariableValue::Integer(n), VariableValue::Integer(_p)) => {
                        Ok(VariableValue::Integer(Integer::from(
                            n.as_i64()
                                .ok_or_else(|| FunctionError::overflow(&expression.name))?,
                        )))
                    }
                    (VariableValue::Float(_n), _) => {
                        return Err(FunctionError::invalid_argument(&expression.name, 1));
                    }
                    (VariableValue::Integer(_n), _) => {
                        return Err(FunctionError::invalid_argument(&expression.name, 1));
                    }
                    _ => {
                        return Err(FunctionError::invalid_argument(&expression.name, 0));
                    }
                }
            }
            3 => {
                match (&args[0], &args[1], &args[2]) {
                    (
                        VariableValue::Float(n),
                        VariableValue::Integer(p),
                        VariableValue::String(m),
                    ) => {
                        let valid_modes: HashSet<String> = [
                            "UP",
                            "DOWN",
                            "CEILING",
                            "FLOOR",
                            "HALF_UP",
                            "HALF_DOWN",
                            "HALF_EVEN",
                        ]
                        .iter()
                        .map(|s| s.to_string())
                        .collect();
                        // let valid_keys: HashSet<String> = vec!["year", "month", "week", "day", "ordinalDay", "quarter", "dayOfWeek", "dayOfQuarter"].iter().map(|s| s.to_string()).collect();
                        let mode = m.to_uppercase();
                        if !valid_modes.contains(&mode) {
                            return Err(FunctionError::invalid_argument(&expression.name, 2));
                        }
                        let is_positive = n
                            .as_f64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?
                            .is_sign_positive();
                        match mode.as_str() {
                            "UP" => {
                                if is_positive {
                                    let result = round_up(
                                        n.as_f64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })?,
                                        p.as_i64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })? as i32,
                                    );
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        result,
                                    )?));
                                } else {
                                    //Cypher being weird :)
                                    let result = round_down(
                                        n.as_f64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })?,
                                        p.as_i64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })? as i32,
                                    );
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        result,
                                    )?));
                                }
                            }
                            "DOWN" => {
                                if is_positive {
                                    let result = round_down(
                                        n.as_f64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })?,
                                        p.as_i64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })? as i32,
                                    );
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        result,
                                    )?));
                                } else {
                                    let result = round_up(
                                        n.as_f64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })?,
                                        p.as_i64().ok_or_else(|| {
                                            FunctionError::overflow(&expression.name)
                                        })? as i32,
                                    );
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        result,
                                    )?));
                                }
                            }
                            "CEILING" => {
                                let result = round_up(
                                    n.as_f64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?,
                                    p.as_i64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                        as i32,
                                );
                                return Ok(VariableValue::Float(checked_float(
                                    &expression.name,
                                    result,
                                )?));
                            }
                            "FLOOR" => {
                                let result = round_down(
                                    n.as_f64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?,
                                    p.as_i64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                        as i32,
                                );
                                return Ok(VariableValue::Float(checked_float(
                                    &expression.name,
                                    result,
                                )?));
                            }
                            "HALF_UP" => {
                                let multiplier = 10.0_f64.powi(
                                    p.as_i64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                        as i32,
                                );
                                if n.as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    > f64::MAX / multiplier
                                {
                                    return Ok(VariableValue::Float(n.clone()));
                                }
                                let intermediate_value = n
                                    .as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    * multiplier;
                                if intermediate_value.fract() == 0.5 {
                                    let rounded_value =
                                        (intermediate_value.trunc() + 1.0) / multiplier;
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        rounded_value,
                                    )?));
                                } else if intermediate_value.fract() == -0.5 {
                                    let rounded_value =
                                        (intermediate_value.trunc() - 1.0) / multiplier;
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        rounded_value,
                                    )?));
                                }
                                let rounded_value = (n
                                    .as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    * multiplier)
                                    .round()
                                    / multiplier;
                                return Ok(VariableValue::Float(checked_float(
                                    &expression.name,
                                    rounded_value,
                                )?));
                            }
                            "HALF_DOWN" => {
                                let multiplier = 10.0_f64.powi(
                                    p.as_i64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                        as i32,
                                );
                                if n.as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    > f64::MAX / multiplier
                                {
                                    return Ok(VariableValue::Float(n.clone()));
                                }
                                let intermediate_value = n
                                    .as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    * multiplier;
                                if intermediate_value.fract() == 0.5
                                    || intermediate_value.fract() == -0.5
                                {
                                    let rounded_value = (intermediate_value.trunc()) / multiplier;
                                    return Ok(VariableValue::Float(checked_float(
                                        &expression.name,
                                        rounded_value,
                                    )?));
                                }
                                let rounded_value = (n
                                    .as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    * multiplier)
                                    .round()
                                    / multiplier;
                                return Ok(VariableValue::Float(checked_float(
                                    &expression.name,
                                    rounded_value,
                                )?));
                            }
                            "HALF_EVEN" => {
                                let multiplier = 10.0_f64.powi(
                                    p.as_i64()
                                        .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                        as i32,
                                );
                                if n.as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    > f64::MAX / multiplier
                                {
                                    return Ok(VariableValue::Float(n.clone()));
                                }
                                let intermediate_value = n
                                    .as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    * multiplier;
                                if intermediate_value.fract() == 0.5 {
                                    if intermediate_value.trunc() % 2.0 == 0.0 {
                                        let rounded_value =
                                            (intermediate_value.trunc()) / multiplier;
                                        return Ok(VariableValue::Float(checked_float(
                                            &expression.name,
                                            rounded_value,
                                        )?));
                                    } else {
                                        let rounded_value =
                                            (intermediate_value.trunc() + 1.0) / multiplier;
                                        return Ok(VariableValue::Float(checked_float(
                                            &expression.name,
                                            rounded_value,
                                        )?));
                                    }
                                } else if intermediate_value.fract() == -0.5 {
                                    if intermediate_value.trunc() % 2.0 == 0.0 {
                                        let rounded_value =
                                            (intermediate_value.trunc()) / multiplier;
                                        return Ok(VariableValue::Float(checked_float(
                                            &expression.name,
                                            rounded_value,
                                        )?));
                                    } else {
                                        let rounded_value =
                                            (intermediate_value.trunc() - 1.0) / multiplier;
                                        return Ok(VariableValue::Float(checked_float(
                                            &expression.name,
                                            rounded_value,
                                        )?));
                                    }
                                }
                                let rounded_value = (n
                                    .as_f64()
                                    .ok_or_else(|| FunctionError::overflow(&expression.name))?
                                    * multiplier)
                                    .round()
                                    / multiplier;
                                return Ok(VariableValue::Float(checked_float(
                                    &expression.name,
                                    rounded_value,
                                )?));
                            }
                            _ => return Err(FunctionError::invalid_argument(&expression.name, 2)),
                        }
                    }
                    (
                        VariableValue::Integer(n),
                        VariableValue::Integer(_p),
                        VariableValue::Integer(_m),
                    ) => Ok(VariableValue::Integer(Integer::from(
                        n.as_i64()
                            .ok_or_else(|| FunctionError::overflow(&expression.name))?,
                    ))),
                    _ => Err(FunctionError::invalid_argument(&expression.name, 2)),
                }
            }
            // INVARIANT: the argument count is checked to be 1 to 3 above.
            #[allow(clippy::unreachable)]
            _ => unreachable!(),
        }
    }
}
