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

//! String predicates (`STARTS WITH`, `ENDS WITH`, `CONTAINS`) over evaluated operands.

use crate::evaluation::variable_value::VariableValue;

pub(super) fn starts_with(left: VariableValue, right: VariableValue) -> VariableValue {
    match (left, right) {
        (VariableValue::String(s1), VariableValue::String(s2)) => {
            VariableValue::Bool(s1.starts_with(s2.as_str()))
        }
        (VariableValue::Null, _) | (_, VariableValue::Null) => VariableValue::Null,
        _ => VariableValue::Bool(false),
    }
}

pub(super) fn ends_with(left: VariableValue, right: VariableValue) -> VariableValue {
    match (left, right) {
        (VariableValue::String(s1), VariableValue::String(s2)) => {
            VariableValue::Bool(s1.ends_with(s2.as_str()))
        }
        (VariableValue::Null, _) | (_, VariableValue::Null) => VariableValue::Null,
        _ => VariableValue::Bool(false),
    }
}

pub(super) fn contains(left: VariableValue, right: VariableValue) -> VariableValue {
    match (left, right) {
        (VariableValue::String(s1), VariableValue::String(s2)) => {
            VariableValue::Bool(s1.contains(s2.as_str()))
        }
        (VariableValue::Null, _) | (_, VariableValue::Null) => VariableValue::Null,
        _ => VariableValue::Bool(false),
    }
}
