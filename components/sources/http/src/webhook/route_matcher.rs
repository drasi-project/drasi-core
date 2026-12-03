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

//! Route matching and condition evaluation for webhooks.
//!
//! Handles:
//! - Route pattern matching with path parameters
//! - Mapping condition evaluation (header/field matching)

use crate::config::webhook::{HttpMethod, MappingCondition, WebhookMapping, WebhookRoute};
use drasi_plugin_sdk::contracts::sync::RwLockExt;
use regex::Regex;
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// Process-wide cache of the compiled regex patterns used in conditions.
static REGEX_CACHE: OnceLock<RwLock<HashMap<String, Regex>>> = OnceLock::new();

/// Returns the compiled `pattern` from the cache, compiling and caching it
/// on first use; `None` (logged) for an invalid pattern.
fn get_cached_regex(pattern: &str) -> Option<Regex> {
    let cache = REGEX_CACHE.get_or_init(|| RwLock::new(HashMap::new()));

    // The cache holds only compiled patterns, so it stays valid after a
    // panic and a poisoned lock is recovered.
    if let Some(re) = cache.read_recover().get(pattern) {
        return Some(re.clone());
    }

    match Regex::new(pattern) {
        Ok(re) => {
            cache
                .write_recover()
                .insert(pattern.to_string(), re.clone());
            Some(re)
        }
        Err(e) => {
            log::warn!("Invalid regex pattern '{pattern}': {e}");
            None
        }
    }
}

/// A matched route and its path parameters.
#[derive(Debug, Clone)]
pub(crate) struct RouteMatch<'a> {
    /// The matched route configuration.
    pub(crate) route: &'a WebhookRoute,
    /// The path parameters extracted from the request path.
    pub(crate) path_params: HashMap<String, String>,
}

/// Matches request paths and methods against the webhook routes.
pub(crate) struct RouteMatcher {
    /// Compiled route patterns, in configuration order.
    routes: Vec<CompiledRoute>,
}

/// A compiled route pattern.
struct CompiledRoute {
    /// Index of the route in the configuration.
    index: usize,
    /// Compiled regex for matching.
    pattern: Regex,
    /// Names of the path parameters, in order.
    param_names: Vec<String>,
    /// Allowed HTTP methods.
    methods: Vec<HttpMethod>,
}

impl RouteMatcher {
    /// Creates a route matcher from the webhook routes.
    pub(crate) fn new(routes: &[WebhookRoute]) -> Self {
        let compiled: Vec<CompiledRoute> = routes
            .iter()
            .enumerate()
            .filter_map(|(idx, route)| compile_route(idx, route))
            .collect();

        Self { routes: compiled }
    }

    /// Returns the first configured route matching the request's path and
    /// method, with its path parameters.
    pub(crate) fn match_route<'a>(
        &self,
        path: &str,
        method: &HttpMethod,
        routes: &'a [WebhookRoute],
    ) -> Option<RouteMatch<'a>> {
        for compiled in &self.routes {
            // Check method first (faster)
            if !compiled.methods.contains(method) {
                continue;
            }

            // Try to match the path
            if let Some(captures) = compiled.pattern.captures(path) {
                let mut path_params = HashMap::new();

                // Extract named parameters
                for (i, name) in compiled.param_names.iter().enumerate() {
                    if let Some(value) = captures.get(i + 1) {
                        path_params.insert(name.clone(), value.as_str().to_string());
                    }
                }

                return Some(RouteMatch {
                    route: &routes[compiled.index],
                    path_params,
                });
            }
        }

        None
    }
}

/// Compiles a route pattern into a regex: a `:name` segment captures one
/// path segment, a `*name` segment the rest of the path. `None` (logged) for
/// a pattern that does not compile.
fn compile_route(index: usize, route: &WebhookRoute) -> Option<CompiledRoute> {
    let mut pattern = String::from("^");
    let mut param_names = Vec::new();

    for segment in route.path.split('/') {
        if segment.is_empty() {
            continue;
        }

        pattern.push('/');

        if let Some(param) = segment.strip_prefix(':') {
            // Path parameter
            param_names.push(param.to_string());
            pattern.push_str("([^/]+)");
        } else if let Some(param) = segment.strip_prefix('*') {
            // Wildcard parameter (matches multiple segments)
            param_names.push(param.to_string());
            pattern.push_str("(.+)");
        } else {
            // Literal segment - escape regex special chars
            pattern.push_str(&regex::escape(segment));
        }
    }

    pattern.push('$');

    match Regex::new(&pattern) {
        Ok(regex) => Some(CompiledRoute {
            index,
            pattern: regex,
            param_names,
            methods: route.methods.clone(),
        }),
        Err(e) => {
            log::error!("Failed to compile route pattern '{}': {}", route.path, e);
            None
        }
    }
}

/// Returns the mappings whose condition matches the request; a mapping
/// without a condition always matches.
pub(crate) fn find_matching_mappings<'a>(
    mappings: &'a [WebhookMapping],
    headers: &HashMap<String, String>,
    payload: &JsonValue,
) -> Vec<&'a WebhookMapping> {
    mappings
        .iter()
        .filter(|m| evaluate_condition(m.when.as_ref(), headers, payload))
        .collect()
}

/// Evaluates one mapping condition against a header (case-insensitive name)
/// or a payload field. Every given test (`equals`, `contains`, `regex`)
/// must pass.
fn evaluate_condition(
    condition: Option<&MappingCondition>,
    headers: &HashMap<String, String>,
    payload: &JsonValue,
) -> bool {
    let Some(cond) = condition else {
        // No condition means always match
        return true;
    };

    // Get the value to check
    let value = if let Some(ref header_name) = cond.header {
        // Case-insensitive header lookup
        let lower_name = header_name.to_lowercase();
        headers
            .iter()
            .find(|(k, _)| k.to_lowercase() == lower_name)
            .map(|(_, v)| v.as_str())
    } else if let Some(ref field_path) = cond.field {
        // Get value from payload
        resolve_json_path(payload, field_path).and_then(|v| v.as_str())
    } else {
        // No source specified
        return false;
    };

    let Some(value_str) = value else {
        // Value not found
        return false;
    };

    // Check conditions
    if let Some(ref expected) = cond.equals {
        if value_str != expected {
            return false;
        }
    }

    if let Some(ref substring) = cond.contains {
        if !value_str.contains(substring) {
            return false;
        }
    }

    if let Some(ref regex_pattern) = cond.regex {
        match get_cached_regex(regex_pattern) {
            Some(re) => {
                if !re.is_match(value_str) {
                    return false;
                }
            }
            None => {
                // Regex compilation failed (already logged in get_cached_regex)
                return false;
            }
        }
    }

    true
}

/// Resolves a dot-separated path (optionally prefixed `payload.`) in a JSON
/// value; numeric parts index arrays.
fn resolve_json_path<'a>(value: &'a JsonValue, path: &str) -> Option<&'a JsonValue> {
    // Handle "payload." prefix
    let path = path.strip_prefix("payload.").unwrap_or(path);

    let mut current = value;
    for part in path.split('.') {
        current = match current {
            JsonValue::Object(obj) => obj.get(part)?,
            JsonValue::Array(arr) => {
                let index: usize = part.parse().ok()?;
                arr.get(index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

/// Converts an Axum method to the configured [`HttpMethod`]; `None` for an
/// unsupported method.
pub(crate) fn convert_method(method: &axum::http::Method) -> Option<HttpMethod> {
    match *method {
        axum::http::Method::GET => Some(HttpMethod::Get),
        axum::http::Method::POST => Some(HttpMethod::Post),
        axum::http::Method::PUT => Some(HttpMethod::Put),
        axum::http::Method::PATCH => Some(HttpMethod::Patch),
        axum::http::Method::DELETE => Some(HttpMethod::Delete),
        _ => None,
    }
}

/// Returns the request headers whose values are valid strings, by name.
pub(crate) fn headers_to_map(headers: &axum::http::HeaderMap) -> HashMap<String, String> {
    headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|v| (name.to_string(), v.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests;
