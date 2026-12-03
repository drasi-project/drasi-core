// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one template engine for HTTP source mappings, shared by webhook
//! routes and the REST bootstrap reader.
//!
//! It delegates to the shared [`SourceMappingEngine`] (`drasi-mapping-common`):
//! the same Handlebars configuration, helpers (`lowercase`, `uppercase`,
//! `concat`, `default`, `json`, ...) and value rules apply on both paths:
//!
//! - a template that is a single path (`{{payload.id}}`, `{{item.count}}`)
//!   yields the referenced JSON value with its type;
//! - any other template renders to text, which becomes JSON when it parses as
//!   JSON (`"42"` is a number) and a string otherwise;
//! - an empty rendering (for example a missing field) is `null`.
//!
//! Only the variables differ: a webhook renders against a [`WebhookContext`]
//! and a bootstrap item against a [`BootstrapItemContext`].

use anyhow::{anyhow, Context, Result};
use drasi_core_types::models::ElementValue;
use drasi_core_types::models::SourceChange;
use drasi_core_types::ComponentId;
pub use drasi_mapping_common::json_to_element_value;
use drasi_mapping_common::{SourceMapping, SourceMappingEngine};
use serde::Serialize;
use serde_json::Value as JsonValue;
use std::collections::HashMap;

/// The variables of a webhook request.
#[derive(Debug, Clone, Serialize)]
pub struct WebhookContext {
    /// Parsed payload body.
    pub payload: JsonValue,
    /// Path parameters extracted from the route.
    pub route: HashMap<String, String>,
    /// Query parameters.
    pub query: HashMap<String, String>,
    /// HTTP headers.
    pub headers: HashMap<String, String>,
    /// HTTP method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// Actual component owner, independent of the output data namespace.
    pub source_id: ComponentId,
}

/// The variables of one item of a bootstrap response page.
#[derive(Debug, Clone, Serialize)]
pub struct BootstrapItemContext {
    /// The current item being mapped.
    pub item: JsonValue,
    /// The index of the current item in the page.
    pub index: usize,
    /// Source ID.
    pub source_id: ComponentId,
}

/// The shared HTTP template engine.
pub struct TemplateEngine {
    inner: SourceMappingEngine,
}

impl Default for TemplateEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TemplateEngine {
    /// Creates the engine with the shared mapping rule set.
    pub fn new() -> Self {
        Self {
            inner: SourceMappingEngine::new(),
        }
    }

    /// Renders a template to text.
    pub fn render_string(&self, template: &str, context: &impl Serialize) -> Result<String> {
        self.inner
            .render_string(template, &context_to_json(context)?)
    }

    /// Renders a template to a JSON value under the module's value rules.
    pub fn render_value(&self, template: &str, context: &impl Serialize) -> Result<JsonValue> {
        self.inner
            .render_value(template, &context_to_json(context)?)
    }

    /// Renders every string of a JSON property specification as a template,
    /// recursively; other literals pass through.
    pub fn render_properties(
        &self,
        properties: &JsonValue,
        context: &impl Serialize,
    ) -> Result<HashMap<String, JsonValue>> {
        let JsonValue::Object(map) = properties else {
            return Err(anyhow!("Properties must be a JSON object"));
        };
        let context = context_to_json(context)?;
        map.iter()
            .map(|(key, value)| Ok((key.clone(), self.render_json(value, &context)?)))
            .collect()
    }

    fn render_json(&self, value: &JsonValue, context: &JsonValue) -> Result<JsonValue> {
        match value {
            JsonValue::String(template) => self.inner.render_value(template, context),
            JsonValue::Object(map) => Ok(JsonValue::Object(
                map.iter()
                    .map(|(key, value)| Ok((key.clone(), self.render_json(value, context)?)))
                    .collect::<Result<_>>()?,
            )),
            JsonValue::Array(items) => Ok(JsonValue::Array(
                items
                    .iter()
                    .map(|value| self.render_json(value, context))
                    .collect::<Result<_>>()?,
            )),
            other => Ok(other.clone()),
        }
    }

    /// Processes a webhook mapping into a source change.
    pub fn process_mapping(
        &self,
        mapping: &SourceMapping,
        context: &WebhookContext,
        namespace: &str,
    ) -> Result<SourceChange> {
        self.inner
            .process_mapping(mapping, &context_to_json(context)?, namespace)
    }

    /// Renders one property value to an element value.
    pub fn render_property_value(
        &self,
        value: &JsonValue,
        context: &impl Serialize,
    ) -> Result<ElementValue> {
        match value {
            JsonValue::String(template) => {
                json_to_element_value(&self.render_value(template, context)?)
            }
            other => json_to_element_value(other),
        }
    }
}

fn context_to_json(context: &impl Serialize) -> Result<JsonValue> {
    serde_json::to_value(context).context("template context")
}

#[cfg(test)]
mod tests;
