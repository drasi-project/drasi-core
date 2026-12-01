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

//! Parameter conversion for the MySQL stored procedure reaction.
//!
//! Commands render through the shared parameter-only template engine
//! ([`render`]) and are chosen by the shared routing rule
//! (`drasi_template_common::routing`); this module converts each bound JSON
//! value to a positional MySQL parameter.

use serde_json::Value;

pub mod config;
pub mod delivery;
pub mod render;
pub mod runtime;
pub mod session;

pub fn parameter(value: &Value) -> mysql_common::Value {
    use mysql_common::Value as Parameter;
    match value {
        Value::Null => Parameter::NULL,
        Value::Bool(value) => Parameter::Int(i64::from(*value)),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Parameter::Int(value)
            } else if let Some(value) = value.as_u64() {
                Parameter::UInt(value)
            } else if let Some(value) = value.as_f64() {
                Parameter::Double(value)
            } else {
                Parameter::Bytes(value.to_string().into_bytes())
            }
        }
        Value::String(value) => Parameter::Bytes(value.as_bytes().to_vec()),
        value => Parameter::Bytes(value.to_string().into_bytes()),
    }
}
