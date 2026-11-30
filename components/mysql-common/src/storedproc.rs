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

//! Routing and parameter conversion for the MySQL stored procedure reaction.
//!
//! Commands render through the shared parameter-only template engine
//! ([`render`]); this module selects a command's route and converts each bound
//! JSON value to a positional `mysql_async` parameter.

use anyhow::Result;
use serde_json::Value;

pub mod config;
pub mod delivery;
pub mod render;
pub mod runtime;
pub mod session;

pub fn resolve_template<'a>(
    routes: &'a std::collections::HashMap<String, drasi_reaction_common::QueryConfig>,
    default: Option<&'a drasi_reaction_common::QueryConfig>,
    query: &str,
    operation: drasi_reaction_common::OperationType,
) -> Option<&'a drasi_reaction_common::TemplateSpec> {
    let select = |config: &'a drasi_reaction_common::QueryConfig| {
        use drasi_reaction_common::OperationType;
        (match operation {
            OperationType::Add => config.added.as_ref(),
            OperationType::Update => config.updated.as_ref(),
            OperationType::Delete => config.deleted.as_ref(),
        })
        .filter(|template| !template.template.trim().is_empty())
    };
    routes
        .get(query)
        .and_then(select)
        .or_else(|| {
            routes
                .get(query.rsplit('.').next().unwrap_or(query))
                .and_then(select)
        })
        .or_else(|| default.and_then(select))
}

pub fn validate_routes(
    routes: &std::collections::HashMap<String, drasi_reaction_common::QueryConfig>,
    queries: &[String],
) -> Result<()> {
    for key in routes.keys() {
        anyhow::ensure!(
            queries
                .iter()
                .any(|id| id == key || id.rsplit('.').next() == Some(key)),
            "route key '{key}' does not match any configured query"
        );
    }
    Ok(())
}

pub fn parameter(value: &Value) -> mysql_async::Value {
    use mysql_async::Value as Parameter;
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
