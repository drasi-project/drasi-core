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

use std::{ops::Deref, str::FromStr};

use jsonpath_rust::{path::config::JsonPathConfig, JsonPathInst};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ErrorHandling {
    #[default]
    Fail,
    Skip,
}

/// Settles a derived property against an update's removal set before deriving it.
///
/// Returns true when the update removes `target`: nothing can be derived, and the
/// derived `output` is removed as well unless the update sets it.
#[cfg(any(feature = "decoder", feature = "parse_json"))]
pub(crate) fn derive_removes_output(
    element: &drasi_core_types::models::Element,
    removed: &mut std::collections::BTreeSet<String>,
    target: &str,
    output: &str,
) -> bool {
    if !removed.contains(target) {
        return false;
    }
    if output != target && !element.properties().contains_key(output) {
        removed.insert(output.to_string());
    }
    true
}

/// A derived property that the update now sets can no longer also be removed.
#[cfg(any(feature = "decoder", feature = "parse_json"))]
pub(crate) fn derived_property_is_set(
    element: &drasi_core_types::models::Element,
    removed: &mut std::collections::BTreeSet<String>,
    output: &str,
) {
    if element.properties().contains_key(output) {
        removed.remove(output);
    }
}

/// A JSONPath expression, parsed when the configuration is read; used by the
/// map and unwind middleware.
#[derive(Clone)]
pub struct JsonPathExpression {
    pub(crate) expression: String,
    path: JsonPathInst,
}

impl JsonPathExpression {
    pub fn execute(&self, value: &Value) -> Vec<Value> {
        let result = self.path.find_slice(value, JsonPathConfig::default());
        result
            .into_iter()
            .map(|v| v.deref().clone())
            .collect::<Vec<Value>>()
    }

    pub fn execute_one(&self, value: &Value) -> Option<Value> {
        let result = self.path.find_slice(value, JsonPathConfig::default());
        result.first().map(|v| v.deref().clone())
    }
}

impl<'de> Deserialize<'de> for JsonPathExpression {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let expression = String::deserialize(deserializer)?;
        let path = match JsonPathInst::from_str(&expression) {
            Ok(p) => p,
            Err(e) => return Err(serde::de::Error::custom(e.to_string())),
        };
        Ok(JsonPathExpression { expression, path })
    }
}

impl std::fmt::Debug for JsonPathExpression {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#?}", self.expression)
    }
}
