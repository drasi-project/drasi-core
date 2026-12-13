// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Validated, inline configuration constraints shared by plugins and graph admission.

use std::{fmt, sync::Arc};

use anyhow::{ensure, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Map, Value};

/// A compiled inline JSON Schema that constrains a configuration value.
#[derive(Clone)]
pub struct ConfigurationConstraint {
    schema: Map<String, Value>,
    compiled: Arc<jsonschema::JSONSchema>,
}

impl ConfigurationConstraint {
    /// Validates and compiles an inline schema without network or filesystem
    /// resolution.
    pub fn try_new(schema: Value) -> Result<Self> {
        let object = schema
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("configuration constraint must be a schema object"))?;
        let mut pending = vec![&schema];
        while let Some(value) = pending.pop() {
            let Some(object) = value.as_object() else {
                continue;
            };
            ensure!(
                !object.contains_key("$ref") && !object.contains_key("$id"),
                "configuration constraints must be inline, without references or base URIs"
            );
            for keyword in [
                "additionalItems",
                "contains",
                "additionalProperties",
                "propertyNames",
                "if",
                "then",
                "else",
                "not",
            ] {
                if let Some(schema) = object.get(keyword) {
                    pending.push(schema);
                }
            }
            if let Some(items) = object.get("items") {
                if let Some(schemas) = items.as_array() {
                    pending.extend(schemas);
                } else {
                    pending.push(items);
                }
            }
            for keyword in ["allOf", "anyOf", "oneOf"] {
                if let Some(schemas) = object.get(keyword).and_then(Value::as_array) {
                    pending.extend(schemas);
                }
            }
            for keyword in [
                "definitions",
                "properties",
                "patternProperties",
                "dependencies",
            ] {
                if let Some(schemas) = object.get(keyword).and_then(Value::as_object) {
                    pending.extend(schemas.values());
                }
            }
        }
        let compiled = jsonschema::JSONSchema::options()
            .with_draft(jsonschema::Draft::Draft7)
            .should_validate_formats(true)
            .with_format("uuid", |value| crate::ComponentId::try_new(value).is_ok())
            .compile(&schema)
            .map_err(|error| {
                anyhow::anyhow!(
                    "invalid configuration constraint at {}",
                    error.instance_path
                )
            })?;
        Ok(Self {
            schema: object.clone(),
            compiled: Arc::new(compiled),
        })
    }

    /// Returns whether `value` satisfies the schema.
    pub fn accepts(&self, value: &Value) -> bool {
        self.compiled.is_valid(value)
    }

    /// Returns the schema.
    pub fn schema(&self) -> &Map<String, Value> {
        &self.schema
    }

    // INVARIANT: constant output alias schema
    #[allow(clippy::expect_used)]
    /// Returns a reaction's alias map. Aliases are presentation labels, not component names.
    /// DrasiLib fills the map from the reaction's input labels; it is the
    /// derived `inputLabels` setting and an author never writes it.
    pub fn output_aliases() -> Self {
        Self::try_new(json!({
            "type": "object",
            crate::definition::DERIVED_KEYWORD: crate::definition::DerivedSetting::InputLabels.as_str(),
            "propertyNames": {"minLength": 1, "pattern": crate::ComponentName::JSON_SCHEMA_PATTERN},
            "additionalProperties": Self::endpoint(false),
        }))
        .expect("constant output alias schema")
    }

    /// Returns the constraint of an object whose keys select the
    /// component's inputs by label, fully or by their last dotted segment,
    /// and whose values match `values` (`x-drasi-keys`).
    ///
    /// # Errors
    ///
    /// `values` is not a valid JSON Schema.
    pub fn input_label_keys(values: Value) -> Result<Self> {
        Self::try_new(json!({
            "type": "object",
            crate::definition::KEYS_KEYWORD: crate::definition::DerivedSetting::InputLabels.as_str(),
            "propertyNames": {"minLength": 1},
            "additionalProperties": values,
        }))
    }

    // INVARIANT: constant component reference schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of a position that names a component of the
    /// same graph. A definition writes the component's name there; the
    /// stored value is its UUID.
    pub fn component_reference() -> Self {
        Self::try_new(Self::component_id()).expect("constant component reference schema")
    }

    // INVARIANT: constant namespace reference schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of a position that holds the namespace of a
    /// producer's records. A definition writes `name` or `name.port` there;
    /// the stored value is the namespace that output's records carry.
    pub fn namespace_reference() -> Self {
        Self::try_new(json!({
            "type": "string",
            "minLength": 1,
            crate::definition::REFERENCE_KEYWORD: crate::definition::ReferenceTarget::Namespace.as_str(),
        }))
        .expect("constant namespace reference schema")
    }

    // INVARIANT: constant nested steps schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of a position that holds a list of step
    /// entries (`{name, kind, version?, id?, config?}`).
    pub fn nested_steps() -> Self {
        Self::try_new(json!({
            "type": "array",
            crate::definition::NESTED_KEYWORD: crate::definition::NestedKind::Steps.as_str(),
            "items": {
                "type": "object",
                "required": ["name", "kind"],
                "properties": {
                    "name": {"type": "string", "minLength": 1},
                    "kind": {"type": "string", "minLength": 1},
                    "version": {"type": "string"},
                    "id": {"type": "string", "format": "uuid"},
                    "config": {"type": "object"},
                },
                "additionalProperties": false,
            },
        }))
        .expect("constant nested steps schema")
    }

    // INVARIANT: constant nested definition schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of a position that holds a whole graph
    /// definition for another instance, which that instance compiles.
    pub fn nested_definition() -> Self {
        Self::try_new(json!({
            "type": "object",
            crate::definition::NESTED_KEYWORD: crate::definition::NestedKind::Definition.as_str(),
            "required": ["version"],
            "not": {"required": ["parameters"]},
        }))
        .expect("constant nested definition schema")
    }

    // INVARIANT: constant object; constant query input schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of ordered, ID-only query execution inputs; no
    /// authoring-name shorthand.
    pub fn query_inputs() -> Self {
        let mut endpoint = Self::endpoint(false);
        let properties = endpoint["properties"]
            .as_object_mut()
            .expect("constant object");
        for field in ["nodes", "relations", "pipeline"] {
            properties.insert(
                field.into(),
                json!({"type": "array", "items": {"type": "string"}}),
            );
        }
        Self::try_new(json!({"type": "array", "items": endpoint}))
            .expect("constant query input schema")
    }

    /// One `{name, kind, config}` middleware declaration whose `kind` is one of
    /// `kinds`: the shape every middleware-hosting transformer publishes for
    /// its `middleware` field, so a definition naming an unsupported kind is
    /// rejected when the graph binds the component.
    pub fn middleware_declaration(kinds: &[&str]) -> Value {
        json!({
            "type": "object",
            "required": ["name", "kind", "config"],
            "properties": {
                "name": {"type": "string", "minLength": 1, "pattern": crate::ComponentName::JSON_SCHEMA_PATTERN},
                "kind": {"enum": kinds},
                "config": {"type": "object"},
            },
            "additionalProperties": false,
        })
    }

    /// Returns an array of [`Self::middleware_declaration`]s.
    pub fn middleware_declarations(kinds: &[&str]) -> Result<Self> {
        Self::try_new(json!({"type": "array", "items": Self::middleware_declaration(kinds)}))
    }

    // INVARIANT: constant snapshot input schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of snapshot inputs: opening one requires the exact
    /// component UUID and output port.
    pub fn snapshot_inputs() -> Self {
        Self::try_new(json!({"type": "array", "items": Self::endpoint(true)}))
            .expect("constant snapshot input schema")
    }

    // INVARIANT: constant assigned query identity schema
    #[allow(clippy::expect_used)]
    /// Returns the constraint of assigned query identity: ordinary query metadata
    /// retains authoring name/ID references.
    pub fn assigned_query_identity() -> Self {
        let name = json!({
            "type": "string", "minLength": 1,
            "pattern": crate::ComponentName::JSON_SCHEMA_PATTERN,
        });
        let id_reference = json!({
            "type": "object", "required": ["id"],
            "properties": {"id": {"type": "string", "format": "uuid"}},
            "additionalProperties": false,
        });
        let mut input = Self::endpoint(false);
        input["properties"]["component"] = json!({"anyOf": [name, id_reference]});
        for field in ["nodes", "relations", "pipeline"] {
            input["properties"][field] = json!({"type": "array", "items": {"type": "string"}});
        }
        Self::try_new(json!({
            "type": "object", "required": ["id", "name"],
            "properties": {
                "id": {"type": "string", "format": "uuid"},
                "name": name,
                "inputs": {"type": "array", "items": {"anyOf": [name, id_reference, input]}},
            },
        }))
        .expect("constant assigned query identity schema")
    }

    /// A component's UUID at a position that names a component.
    fn component_id() -> Value {
        json!({
            "type": "string",
            "format": "uuid",
            crate::definition::REFERENCE_KEYWORD: crate::definition::ReferenceTarget::Component.as_str(),
        })
    }

    fn endpoint(port_required: bool) -> Value {
        json!({
            "type": "object",
            "required": if port_required { vec!["component", "port"] } else { vec!["component"] },
            "properties": {
                "component": Self::component_id(),
                "port": {"type": if port_required { json!("string") } else { json!(["string", "null"]) }, "minLength": 1, "pattern": crate::ComponentName::JSON_SCHEMA_PATTERN},
            },
            "additionalProperties": false,
        })
    }
}

/// The schemas that apply at one position of a configuration value, for
/// following nested members and array items through a constraint. Only
/// `properties`, `additionalProperties`, `items` and `allOf` are followed;
/// other keywords never select a member schema.
#[derive(Clone, Debug, Default)]
pub struct ConfigurationPosition<'a> {
    schemas: Vec<&'a Map<String, Value>>,
}

impl<'a> ConfigurationPosition<'a> {
    fn new(schemas: impl IntoIterator<Item = &'a Map<String, Value>>) -> Self {
        let mut flattened = Vec::new();
        let mut pending: Vec<_> = schemas.into_iter().collect();
        while let Some(schema) = pending.pop() {
            if let Some(entries) = schema.get("allOf").and_then(Value::as_array) {
                pending.extend(entries.iter().filter_map(Value::as_object));
            }
            flattened.push(schema);
        }
        Self { schemas: flattened }
    }

    /// Returns the position of an object member.
    pub fn member(&self, name: &str) -> Self {
        Self::new(self.schemas.iter().filter_map(|schema| {
            schema
                .get("properties")
                .and_then(Value::as_object)
                .and_then(|properties| properties.get(name))
                .or_else(|| schema.get("additionalProperties"))
                .and_then(Value::as_object)
        }))
    }

    /// Returns the position of every item of an array.
    pub fn item(&self) -> Self {
        Self::new(
            self.schemas
                .iter()
                .filter_map(|schema| schema.get("items").and_then(Value::as_object)),
        )
    }

    /// Returns whether the position holds a secret (`writeOnly`).
    pub fn is_secret(&self) -> bool {
        self.schemas
            .iter()
            .any(|schema| schema.get("writeOnly") == Some(&Value::Bool(true)))
    }

    /// Returns whether the position or any member or item below it holds a
    /// secret.
    pub fn contains_secret(&self) -> bool {
        let mut pending = self.schemas.clone();
        while let Some(schema) = pending.pop() {
            if schema.get("writeOnly") == Some(&Value::Bool(true)) {
                return true;
            }
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                pending.extend(properties.values().filter_map(Value::as_object));
            }
            for keyword in ["additionalProperties", "items"] {
                if let Some(schema) = schema.get(keyword).and_then(Value::as_object) {
                    pending.push(schema);
                }
            }
            if let Some(entries) = schema.get("allOf").and_then(Value::as_array) {
                pending.extend(entries.iter().filter_map(Value::as_object));
            }
        }
        false
    }

    /// Returns the value of `keyword` in the first schema at this position
    /// that has it, for reading a marker such as `x-drasi-ref`.
    pub fn keyword(&self, keyword: &str) -> Option<&'a Value> {
        self.schemas.iter().find_map(|schema| schema.get(keyword))
    }

    /// Returns the single JSON type the position declares, if any.
    pub fn json_type(&self) -> Option<&'a str> {
        self.schemas
            .iter()
            .find_map(|schema| schema.get("type").and_then(Value::as_str))
    }

    /// Returns the path (`/member/0/...`) of the first part of `value` the schemas
    /// mark secret, so that a literal can be refused there.
    pub fn secret_literal(&self, value: &Value) -> Option<String> {
        if self.is_secret() {
            return Some(String::new());
        }
        match value {
            Value::Object(object) => object.iter().find_map(|(name, value)| {
                self.member(name)
                    .secret_literal(value)
                    .map(|path| format!("/{name}{path}"))
            }),
            Value::Array(items) => {
                let item = self.item();
                items.iter().enumerate().find_map(|(index, value)| {
                    item.secret_literal(value)
                        .map(|path| format!("/{index}{path}"))
                })
            }
            _ => None,
        }
    }
}

impl ConfigurationConstraint {
    /// Returns the root position of a value this constraint applies to.
    pub fn position(&self) -> ConfigurationPosition<'_> {
        ConfigurationPosition::new([&self.schema])
    }
}

impl fmt::Debug for ConfigurationConstraint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.schema.fmt(formatter)
    }
}

impl PartialEq for ConfigurationConstraint {
    fn eq(&self, other: &Self) -> bool {
        self.schema == other.schema
    }
}

impl Eq for ConfigurationConstraint {}

impl Serialize for ConfigurationConstraint {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.schema.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ConfigurationConstraint {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Self::try_new(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
