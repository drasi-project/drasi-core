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

//! List membership (`IN`) and indexing (`list[i]`, `list[a..b]`, `map[key]`).

use crate::evaluation::variable_value::{RangeBound, VariableValue};
use crate::evaluation::EvaluationError;

pub(super) fn is_in(
    value: VariableValue,
    list: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    match list {
        VariableValue::List(a) => Ok(VariableValue::Bool(a.contains(&value))),
        _ => Err(EvaluationError::InvalidType {
            expected: "List".to_string(),
        }),
    }
}

pub(super) fn index(
    parent: VariableValue,
    index_exp: VariableValue,
) -> Result<VariableValue, EvaluationError> {
    match index_exp {
        VariableValue::ListRange(list_range) => {
            let list = match parent.as_array() {
                Some(list) => list,
                None => {
                    return Err(EvaluationError::InvalidType {
                        expected: "List".to_string(),
                    })
                }
            };

            let start = resolve_slice_bound(&list_range.start, list.len(), 0);
            let end = resolve_slice_bound(&list_range.end, list.len(), list.len());
            // A reversed range gives an empty list, as in openCypher.
            let result = list
                .get(start..end)
                .map_or_else(Vec::new, <[VariableValue]>::to_vec);
            Ok(VariableValue::List(result))
        }
        VariableValue::Integer(index) => {
            let list = match parent.as_array() {
                Some(list) => list,
                None => {
                    return Err(EvaluationError::InvalidType {
                        expected: "List".to_string(),
                    })
                }
            };

            let index_i64 = match index.as_i64() {
                Some(index) => index,
                None => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Integer".to_string(),
                    })
                }
            };
            if index_i64 >= list.len() as i64 {
                return Ok(VariableValue::Null);
            }
            if index_i64 < 0 {
                let index_i64 = list.len() as i64 + index_i64;
                let element = list[index_i64 as usize].clone();
                return Ok(element);
            }
            let index = match index.as_i64() {
                Some(index) => index as usize,
                None => {
                    return Err(EvaluationError::InvalidType {
                        expected: "Integer".to_string(),
                    })
                }
            };
            let element = list[index].clone();

            Ok(element)
        }
        VariableValue::String(key) => match parent {
            VariableValue::Object(object) => {
                let val = object.get(&key).cloned().unwrap_or(VariableValue::Null);
                Ok(val)
            }
            VariableValue::Element(element) => {
                let val = element.get_property(&key).into();
                Ok(val)
            }
            _ => Err(EvaluationError::InvalidType {
                expected: "Object".to_string(),
            }),
        },
        _ => Err(EvaluationError::InvalidType {
            expected: "Integer or ListRange".to_string(),
        }),
    }
}

/// Resolves a list slice bound to an index in `0..=len`.
///
/// A negative bound counts back from the end of the list, and a bound
/// outside the list is clamped to it.
fn resolve_slice_bound(bound: &RangeBound, len: usize, unbounded: usize) -> usize {
    match *bound {
        RangeBound::Unbounded => unbounded,
        RangeBound::Index(index) if index < 0 => {
            usize::try_from(index.unsigned_abs()).map_or(0, |from_end| len.saturating_sub(from_end))
        }
        RangeBound::Index(index) => usize::try_from(index).map_or(len, |index| index.min(len)),
    }
}
