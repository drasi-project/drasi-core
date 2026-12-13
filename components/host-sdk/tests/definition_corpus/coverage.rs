// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The field coverage check of 10.2: every field of the generated
//! definition schema is used by a document that compiles (tier 2).
//!
//! A field is a property of one of the schema's definitions, named
//! `Definition.property` (`GraphDefinition` for the document's own
//! sections). A document is walked with the schema; the contents of a
//! `config` block belong to the plugin and are not walked.

use std::collections::BTreeSet;

use drasi_contracts::definition::graph_definition_schema;
use serde_json::{Map, Value};

use crate::corpus::documents;

/// The fields no document can use in this step, with the reason.
const EXCLUDED: &[(&str, &str)] = &[
    ("ComponentEntry.isolation", ISOLATION),
    ("GraphDefinition.isolation", ISOLATION),
    ("IsolationGroup.description", ISOLATION),
    ("ComponentEntry.results", DEFERRED),
    ("ResultsSettings.capacity", DEFERRED),
    ("ResultsSettings.mode", DEFERRED),
    ("ResultsSettings.ports", DEFERRED),
    ("ResultsSettings.timeoutMs", DEFERRED),
];

const DEFERRED: &str = "`results` is deferred: a definition that sets it is refused (3.3)";

const ISOLATION: &str =
    "the test host cannot run child instances, so it refuses `isolation` (4.6); \
     drasi-lib's compile tests and the instance host's process tests cover it";

const ROOT: &str = "GraphDefinition";

#[test]
fn the_documents_that_compile_use_every_field_of_the_schema() {
    let schema = graph_definition_schema();
    let mut fields = BTreeSet::new();
    declared(&schema, ROOT, &mut fields);
    if let Some(Value::Object(definitions)) = schema.get("definitions") {
        for (name, definition) in definitions {
            declared(definition, name, &mut fields);
        }
    }
    for (field, reason) in EXCLUDED {
        assert!(
            fields.contains(*field),
            "the excluded field {field} ({reason}) is not in the schema"
        );
    }
    let mut used = BTreeSet::new();
    for document in documents().iter().filter(|document| !document.tier_one()) {
        Walker {
            schema: &schema,
            used: &mut used,
        }
        .walk(&schema, &document.value(), ROOT);
    }
    let unused: Vec<&str> = fields
        .iter()
        .map(String::as_str)
        .filter(|field| !used.contains(*field))
        .filter(|field| !EXCLUDED.iter().any(|(excluded, _)| excluded == field))
        .collect();
    assert!(
        unused.is_empty(),
        "{} fields of the schema are used by no document that compiles:\n{}",
        unused.len(),
        unused.join("\n")
    );
}

/// The fields `schema` declares as `name`, and those of its inline
/// object schemas as `name.property`.
fn declared(schema: &Value, name: &str, fields: &mut BTreeSet<String>) {
    if let Some(Value::Object(properties)) = schema.get("properties") {
        for (property, child) in properties {
            let field = format!("{name}.{property}");
            fields.insert(field.clone());
            if child.get("$ref").is_none() && child.get("properties").is_some() {
                declared(child, &field, fields);
            }
        }
    }
}

struct Walker<'s, 'u> {
    schema: &'s Value,
    used: &'u mut BTreeSet<String>,
}

impl Walker<'_, '_> {
    /// Records the fields `value` uses, where `node` is its schema and
    /// `name` the name of that schema's fields.
    fn walk(&mut self, node: &Value, value: &Value, name: &str) {
        if let Some(Value::String(reference)) = node.get("$ref") {
            let definition = reference
                .strip_prefix("#/definitions/")
                .expect("a local definition");
            let resolved = &self.schema["definitions"][definition];
            self.walk(resolved, value, definition);
            return;
        }
        if let Some(condition) = node.get("if") {
            let branch = if self.matches(condition, value) {
                node.get("then")
            } else {
                node.get("else")
            };
            if let Some(branch) = branch {
                self.walk(branch, value, name);
            }
        }
        for key in ["allOf", "anyOf", "oneOf"] {
            if let Some(Value::Array(alternatives)) = node.get(key) {
                for alternative in alternatives {
                    if key == "allOf" || self.matches(alternative, value) {
                        self.walk(alternative, value, name);
                    }
                }
            }
        }
        match value {
            Value::Object(members) => self.members(node, members, name),
            Value::Array(items) => {
                if let Some(item) = node.get("items") {
                    for each in items {
                        self.walk(item, each, name);
                    }
                }
            }
            _ => {}
        }
    }

    fn members(&mut self, node: &Value, members: &Map<String, Value>, name: &str) {
        let properties = node.get("properties").and_then(Value::as_object);
        for (key, member) in members {
            match properties.and_then(|properties| properties.get(key)) {
                Some(child) => {
                    let field = format!("{name}.{key}");
                    self.used.insert(field.clone());
                    // A `config` block holds a plugin's own settings.
                    if key != "config" {
                        let inline = if child.get("$ref").is_none() {
                            field
                        } else {
                            name.to_owned()
                        };
                        self.walk(child, member, &inline);
                    }
                }
                None => {
                    if let Some(additional @ Value::Object(_)) = node.get("additionalProperties") {
                        self.walk(additional, member, name);
                    }
                }
            }
        }
    }

    /// Whether `value` has the shape `node` describes: its type, constant
    /// or values, and the properties it requires and allows. A pattern is
    /// not checked.
    fn matches(&self, node: &Value, value: &Value) -> bool {
        if let Some(Value::String(reference)) = node.get("$ref") {
            let definition = reference.strip_prefix("#/definitions/").unwrap_or_default();
            return self.matches(&self.schema["definitions"][definition], value);
        }
        if let Some(expected) = node.get("type") {
            let types: Vec<&str> = match expected {
                Value::String(single) => vec![single.as_str()],
                Value::Array(several) => several.iter().filter_map(Value::as_str).collect(),
                _ => Vec::new(),
            };
            if !types.iter().any(|each| is_type(value, each)) {
                return false;
            }
        }
        if node.get("const").is_some_and(|constant| constant != value) {
            return false;
        }
        if let Some(Value::Array(values)) = node.get("enum") {
            if !values.contains(value) {
                return false;
            }
        }
        if let Some(Value::Array(alternatives)) = node.get("oneOf") {
            if !alternatives
                .iter()
                .any(|alternative| self.matches(alternative, value))
            {
                return false;
            }
        }
        if let Value::Object(members) = value {
            if let Some(Value::Array(required)) = node.get("required") {
                if required
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|key| !members.contains_key(key))
                {
                    return false;
                }
            }
            if node.get("additionalProperties") == Some(&Value::Bool(false)) {
                let properties = node.get("properties").and_then(Value::as_object);
                if members
                    .keys()
                    .any(|key| !properties.is_some_and(|properties| properties.contains_key(key)))
                {
                    return false;
                }
            }
        }
        true
    }
}

fn is_type(value: &Value, expected: &str) -> bool {
    match expected {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}
