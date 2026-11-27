// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Human-readable defaults, supported values, nested member descriptions and
//! form hints, independently negotiated without changing the base
//! configuration wire format.

use crate::{abi, ConfigCondition, ConfigField, ConfigSchema, ConfigType, PluginMetadata};
use anyhow::{ensure, Result};
use drasi_computation_contracts::ImplementationIdentity;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The longest form-hint text (group, widget, placeholder or help).
pub const MAX_UI_TEXT: usize = 1024;

/// Form hints for configuration editors, published as the `x-ui:*`
/// JSON Schema extensions Drasi configuration forms read. They never change
/// what a configuration means or which values are accepted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigUi {
    /// The form section the field belongs to (`x-ui:group`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The position within its group, lower first (`x-ui:order`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
    /// The editor to use, such as `password`, `textarea`, `slider`, `hidden`
    /// or `code-editor` (`x-ui:widget`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Help shown below the field (`x-ui:help`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The field's group starts collapsed (`x-ui:collapsed`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    /// Show the field only while a sibling field has a value
    /// (`x-ui:condition`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<ConfigUiCondition>,
}

/// A sibling field that must equal `value`, or have any non-empty value
/// when `value` is absent, for a field to be shown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigUiCondition {
    pub field: String,
    #[serde(
        default,
        deserialize_with = "present_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

impl ConfigUi {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    fn validate(&self, name: &str) -> Result<()> {
        for text in [&self.group, &self.widget, &self.placeholder, &self.help]
            .into_iter()
            .flatten()
        {
            ensure!(
                !text.trim().is_empty()
                    && text.len() <= MAX_UI_TEXT
                    && !text.chars().any(|c| c.is_control() && c != '\n'),
                "configuration field {name} has an empty, oversized or control-character form hint"
            );
        }
        if let Some(condition) = &self.visible_when {
            drasi_computation_contracts::validate_identifier(
                "configuration form condition",
                &condition.field,
            )?;
        }
        Ok(())
    }

    fn annotate(&self, property: &mut serde_json::Map<String, Value>) {
        let mut hint = |key: &str, value: Value| {
            property.insert(format!("x-ui:{key}"), value);
        };
        if let Some(group) = &self.group {
            hint("group", json!(group));
        }
        if let Some(order) = self.order {
            hint("order", json!(order));
        }
        if let Some(widget) = &self.widget {
            hint("widget", json!(widget));
        }
        if let Some(placeholder) = &self.placeholder {
            hint("placeholder", json!(placeholder));
        }
        if let Some(help) = &self.help {
            hint("help", json!(help));
        }
        if self.collapsed {
            hint("collapsed", json!(true));
        }
        if let Some(condition) = &self.visible_when {
            hint(
                "condition",
                match &condition.value {
                    Some(value) => json!({"field": condition.field, "value": value}),
                    None => json!({"field": condition.field, "notEmpty": true}),
                },
            );
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFieldDetails {
    pub description: String,
    #[serde(
        default,
        deserialize_with = "present_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<Value>,
    #[serde(default)]
    pub deprecated: bool,
    /// Details of an object field's declared members.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, ConfigFieldDetails>,
    /// Details of an array field's items or a map field's member values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<ConfigFieldDetails>>,
    #[serde(default, skip_serializing_if = "ConfigUi::is_empty")]
    pub ui: ConfigUi,
}

fn present_default<'de, D>(deserializer: D) -> std::result::Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

impl ConfigFieldDetails {
    fn validate_value(&self, name: &str, value: &Value) -> Result<()> {
        ensure!(
            self.allowed_values.is_empty() || self.allowed_values.contains(value),
            "native configuration field {name} is not one of its supported values"
        );
        if let Some(minimum) = self.minimum {
            let valid = match value.as_i64() {
                Some(value) => value >= minimum,
                None => value
                    .as_u64()
                    .is_some_and(|value| minimum <= 0 || value >= minimum as u64),
            };
            ensure!(
                valid,
                "native configuration field {name} is below its minimum"
            );
        }
        if let Some(maximum) = self.maximum {
            let valid = match value.as_u64() {
                Some(value) => value <= maximum,
                None => value.as_i64().is_some_and(|value| value < 0),
            };
            ensure!(
                valid,
                "native configuration field {name} exceeds its maximum"
            );
        }
        if let (Some(object), false) = (value.as_object(), self.fields.is_empty()) {
            for (member, details) in &self.fields {
                if let Some(value) = object.get(member) {
                    details.validate_value(&format!("{name}.{member}"), value)?;
                }
            }
        }
        if let Some(items) = &self.items {
            if let Some(array) = value.as_array() {
                for (index, item) in array.iter().enumerate() {
                    items.validate_value(&format!("{name}[{index}]"), item)?;
                }
            }
            if let (Some(object), true) = (value.as_object(), self.fields.is_empty()) {
                for (member, item) in object {
                    items.validate_value(&format!("{name}.{member}"), item)?;
                }
            }
        }
        Ok(())
    }

    fn validate_field(&self, name: &str, field: &ConfigField) -> Result<()> {
        ensure!(
            !self.description.trim().is_empty(),
            "configuration field {name} has no description"
        );
        ensure!(
            (self.minimum.is_none() && self.maximum.is_none())
                || field.value_type == ConfigType::Integer,
            "numeric limits require an integer field: {name}"
        );
        if let (Some(minimum), Some(maximum)) = (self.minimum, self.maximum) {
            ensure!(
                minimum <= 0 || minimum as u64 <= maximum,
                "invalid configuration bounds for {name}"
            );
        }
        self.ui.validate(name)?;
        for value in &self.allowed_values {
            ensure!(
                field.accepts(value),
                "configuration choice has the wrong type for {name}"
            );
            self.validate_value(name, value)?;
        }
        if let Some(value) = &self.default {
            ensure!(
                !field.contains_secret(),
                "secret configuration field {name} cannot publish a literal default"
            );
            ensure!(
                field.accepts(value),
                "configuration default has the wrong type for {name}"
            );
            self.validate_value(name, value)?;
        }
        if !self.fields.is_empty() {
            let properties = field.properties.as_deref().ok_or_else(|| {
                anyhow::anyhow!("configuration details describe members of {name}, which has none")
            })?;
            for (member, details) in &self.fields {
                let nested = properties.fields.get(member).ok_or_else(|| {
                    anyhow::anyhow!("configuration details name unknown field {name}.{member}")
                })?;
                details.validate_field(&format!("{name}.{member}"), nested)?;
            }
        }
        if let Some(items) = &self.items {
            let field = field.items.as_deref().ok_or_else(|| {
                anyhow::anyhow!("configuration details describe items of {name}, which has none")
            })?;
            items.validate_field(&format!("{name}[]"), field)?;
        }
        Ok(())
    }

    fn undescribed(&self, name: &str, field: &ConfigField) -> Option<String> {
        if let Some(properties) = &field.properties {
            for (member, nested) in &properties.fields {
                let path = format!("{name}.{member}");
                match self.fields.get(member) {
                    Some(details) => {
                        if let Some(path) = details.undescribed(&path, nested) {
                            return Some(path);
                        }
                    }
                    None => return Some(path),
                }
            }
        }
        if let Some(items) = &field.items {
            let path = format!("{name}[]");
            return match &self.items {
                Some(details) => details.undescribed(&path, items),
                None => Some(path),
            };
        }
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigDetails {
    pub fields: BTreeMap<String, ConfigFieldDetails>,
}

impl ConfigDetails {
    pub fn validate_schema(&self, schema: &ConfigSchema) -> Result<()> {
        for (name, details) in &self.fields {
            let field = schema.fields.get(name).ok_or_else(|| {
                anyhow::anyhow!("configuration details name unknown field {name}")
            })?;
            details.validate_field(name, field)?;
        }
        Ok(())
    }

    /// The first declared field, at any depth, these details do not describe.
    pub fn undescribed_field(&self, schema: &ConfigSchema) -> Option<String> {
        for (name, field) in &schema.fields {
            match self.fields.get(name) {
                Some(details) => {
                    if let Some(path) = details.undescribed(name, field) {
                        return Some(path);
                    }
                }
                None => return Some(name.clone()),
            }
        }
        None
    }

    /// Validate explicit values, including those of described nested
    /// members. Constructors remain responsible for applying defaults and
    /// checking constraints involving several fields or resources.
    pub fn validate(&self, configuration: &Value) -> Result<()> {
        let object = configuration
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("native component configuration must be an object"))?;
        for (name, details) in &self.fields {
            if let Some(value) = object.get(name) {
                details.validate_value(name, value)?;
            }
        }
        Ok(())
    }

    /// Compare configurations after filling only missing top-level fields with
    /// their published literal defaults. Explicit values are never overwritten,
    /// unknown/additional fields are never discarded, and nested objects are
    /// compared exactly. Both inputs are validated and remain unchanged; this
    /// does not normalize accepted definitions, update requests or receipts.
    pub fn equivalent_with_defaults(
        &self,
        schema: &ConfigSchema,
        left: &Value,
        right: &Value,
    ) -> Result<bool> {
        self.validate_schema(schema)?;
        for configuration in [left, right] {
            schema.validate(configuration)?;
            self.validate(configuration)?;
        }
        let (Some(left), Some(right)) = (left.as_object(), right.as_object()) else {
            anyhow::bail!("native component configuration must be an object");
        };
        Ok(left.keys().chain(right.keys()).all(|name| {
            let default = self
                .fields
                .get(name)
                .and_then(|details| details.default.as_ref());
            left.get(name).or(default) == right.get(name).or(default)
        }))
    }
}

/// Every published configuration key, at every nesting level, is
/// lowerCamelCase (`intervalMs`, `host`), the one key convention of plugins.
pub fn ensure_camel_case_configuration(schema: &ConfigSchema) -> Result<()> {
    fn nested(field: &ConfigField) -> Result<()> {
        if let Some(properties) = &field.properties {
            ensure_camel_case_configuration(properties)?;
        }
        if let Some(items) = &field.items {
            nested(items)?;
        }
        Ok(())
    }
    for (name, value) in &schema.fields {
        let mut chars = name.chars();
        ensure!(
            chars.next().is_some_and(|first| first.is_ascii_lowercase())
                && chars.all(|c| c.is_ascii_alphanumeric()),
            "configuration key `{name}` is not lowerCamelCase"
        );
        nested(value)?;
    }
    Ok(())
}

/// One declaration supplies both the field/type schema and its details.
pub struct ConfigOption {
    name: String,
    field: ConfigField,
    details: ConfigFieldDetails,
}

impl ConfigOption {
    pub fn new(name: &str, value_type: ConfigType, required: bool, description: &str) -> Self {
        Self {
            name: name.into(),
            field: ConfigField::new(value_type, required),
            details: ConfigFieldDetails {
                description: description.into(),
                ..Default::default()
            },
        }
    }
    /// An array item declaration for [`Self::items`]; it has no name and is
    /// never required.
    pub fn item(value_type: ConfigType, description: &str) -> Self {
        Self::new("", value_type, false, description)
    }
    /// An object field whose members are `members`.
    pub fn object(
        name: &str,
        required: bool,
        description: &str,
        members: ConfigDefinition,
    ) -> Self {
        Self::new(name, ConfigType::Object, required, description).members(members)
    }
    /// An array field whose every item is `item`.
    pub fn array(name: &str, required: bool, description: &str, item: ConfigOption) -> Self {
        Self::new(name, ConfigType::Array, required, description).items(item)
    }
    /// An object field with arbitrary keys whose every value is `value`,
    /// such as a header map whose values are secret.
    pub fn map(name: &str, required: bool, description: &str, value: ConfigOption) -> Self {
        Self::new(name, ConfigType::Object, required, description).items(value)
    }
    /// The configuration key this option describes.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Declare an object field's members. Secret members require secret
    /// references wherever they appear.
    pub fn members(mut self, members: ConfigDefinition) -> Self {
        self.details.fields = members.details().fields;
        self.field.properties = Some(Box::new(members.schema()));
        self
    }
    /// Declare an array field's items, or a map field's member values.
    pub fn items(mut self, item: ConfigOption) -> Self {
        self.field.items = Some(Box::new(ConfigField {
            required: false,
            ..item.field
        }));
        self.details.items = Some(Box::new(item.details));
        self
    }
    pub fn constraint(
        mut self,
        constraint: drasi_computation_contracts::ConfigurationConstraint,
    ) -> Self {
        self.field.constraint = Some(constraint);
        self
    }
    pub fn default(mut self, value: impl Into<Value>) -> Self {
        self.details.default = Some(value.into());
        self
    }
    pub fn default_description(mut self, description: &str) -> Self {
        self.details.default_description = Some(description.into());
        self
    }
    pub fn minimum(mut self, value: i64) -> Self {
        self.details.minimum = Some(value);
        self
    }
    pub fn maximum(mut self, value: u64) -> Self {
        self.details.maximum = Some(value);
        self
    }
    pub fn allowed(mut self, values: impl IntoIterator<Item = Value>) -> Self {
        self.details.allowed_values = values.into_iter().collect();
        self
    }
    pub fn deprecated(mut self) -> Self {
        self.details.deprecated = true;
        self
    }
    /// Marks the field secret: hosts accept only an unresolved secret
    /// reference for it, never a literal, and it cannot publish a default.
    pub fn secret(mut self) -> Self {
        self.field.secret = true;
        self
    }
    /// All form hints at once.
    pub fn ui(mut self, ui: ConfigUi) -> Self {
        self.details.ui = ui;
        self
    }
    /// The form section (`x-ui:group`).
    pub fn group(mut self, group: &str) -> Self {
        self.details.ui.group = Some(group.into());
        self
    }
    /// The position within the form section (`x-ui:order`).
    pub fn order(mut self, order: i64) -> Self {
        self.details.ui.order = Some(order);
        self
    }
    /// The form editor (`x-ui:widget`), such as `password` or `textarea`.
    pub fn widget(mut self, widget: &str) -> Self {
        self.details.ui.widget = Some(widget.into());
        self
    }
    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.details.ui.placeholder = Some(placeholder.into());
        self
    }
    pub fn help(mut self, help: &str) -> Self {
        self.details.ui.help = Some(help.into());
        self
    }

    /// The `onPermanentFailure` setting every sink publishes with the same
    /// name, values, default and meaning; the sink declares the parsed value
    /// with `ComponentDescription::with_permanent_failure`.
    pub fn on_permanent_failure() -> Self {
        Self::new(
            ON_PERMANENT_FAILURE,
            ConfigType::String,
            false,
            "What the graph does with an input the destination can never accept: stall records \
             a terminal failure on the sink and delivers nothing more until an operator acts; \
             skip logs the input, counts it on the sink and continues with the next input. \
             Transient failures are always retried in place.",
        )
        .default(Value::from("stall"))
        .allowed(
            drasi_computation_contracts::PermanentFailurePolicy::VALUES
                .into_iter()
                .map(Value::from),
        )
    }
}

/// The configuration key of every sink's permanent-failure policy.
pub const ON_PERMANENT_FAILURE: &str = "onPermanentFailure";

pub struct ConfigDefinition {
    options: Vec<ConfigOption>,
    conditions: Vec<ConfigCondition>,
}

impl ConfigDefinition {
    pub fn try_new(options: impl IntoIterator<Item = ConfigOption>) -> Result<Self> {
        Self::try_with_conditions(options, [])
    }

    /// A definition with conditional requirements: while a condition's
    /// field is set (to one of its values, when it lists any), its required
    /// fields must be set too.
    pub fn try_with_conditions(
        options: impl IntoIterator<Item = ConfigOption>,
        conditions: impl IntoIterator<Item = ConfigCondition>,
    ) -> Result<Self> {
        let definition = Self {
            options: options.into_iter().collect(),
            conditions: conditions.into_iter().collect(),
        };
        let mut names = std::collections::BTreeSet::new();
        for option in &definition.options {
            drasi_computation_contracts::validate_identifier("configuration field", &option.name)?;
            ensure!(
                names.insert(&option.name),
                "duplicate configuration field {}",
                option.name
            );
        }
        let schema = definition.schema();
        schema.validate_definition()?;
        definition.details().validate_schema(&schema)?;
        Ok(definition)
    }
    pub fn schema(&self) -> ConfigSchema {
        ConfigSchema {
            fields: self
                .options
                .iter()
                .map(|option| (option.name.clone(), option.field.clone()))
                .collect(),
            allow_additional: false,
            conditions: self.conditions.clone(),
        }
    }
    pub fn details(&self) -> ConfigDetails {
        ConfigDetails {
            fields: self
                .options
                .iter()
                .map(|option| (option.name.clone(), option.details.clone()))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryConfiguration {
    pub implementation: ImplementationIdentity,
    pub details: ConfigDetails,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigurationMetadata {
    pub version: u32,
    pub factories: Vec<FactoryConfiguration>,
}

impl ConfigurationMetadata {
    pub fn validate(&self, plugin: &PluginMetadata) -> Result<()> {
        ensure!(
            self.version == abi::configuration::VERSION,
            "unsupported native configuration-description version"
        );
        let mut seen = std::collections::BTreeSet::new();
        for configuration in &self.factories {
            ensure!(
                seen.insert(&configuration.implementation),
                "duplicate native configuration description"
            );
            let factory = plugin
                .factories
                .iter()
                .find(|factory| factory.implementation == configuration.implementation)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "configuration description does not match a declared native factory"
                    )
                })?;
            configuration
                .details
                .validate_schema(&factory.configuration)?;
        }
        Ok(())
    }
}

/// Produce the same JSON Schema for API discovery and generated documentation.
/// Missing optional details leave the field/type contract intact. Nested
/// members and items are rendered as nested `properties` and `items`,
/// conditional requirements as `if`/`then` entries in `allOf`, and form
/// hints as `x-ui:*` extensions.
pub fn configuration_json_schema(schema: &ConfigSchema, details: Option<&ConfigDetails>) -> Value {
    object_json_schema(schema, details.map(|details| &details.fields))
}

fn object_json_schema(
    schema: &ConfigSchema,
    details: Option<&BTreeMap<String, ConfigFieldDetails>>,
) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for (name, field) in &schema.fields {
        properties.insert(
            name.clone(),
            field_json_schema(field, details.and_then(|details| details.get(name))),
        );
        if field.required {
            required.push(name.clone());
        }
    }
    let mut object = json!({"type":"object", "properties":properties, "required":required, "additionalProperties":schema.allow_additional});
    if !schema.conditions.is_empty() {
        object["allOf"] = Value::Array(
            schema
                .conditions
                .iter()
                .map(|condition| {
                    let selector = if condition.values.is_empty() {
                        json!({})
                    } else {
                        json!({"enum": condition.values})
                    };
                    json!({
                        "if": {"properties": {&condition.field: selector}, "required": [&condition.field]},
                        "then": {"required": condition.require},
                    })
                })
                .collect(),
        );
    }
    object
}

pub(crate) fn field_json_schema(
    field: &ConfigField,
    details: Option<&ConfigFieldDetails>,
) -> Value {
    let mut property = serde_json::Map::new();
    let kind = match field.value_type {
        ConfigType::Boolean => Some("boolean"),
        ConfigType::Integer => Some("integer"),
        ConfigType::String | ConfigType::ComponentId | ConfigType::ComponentName => Some("string"),
        ConfigType::Object => Some("object"),
        ConfigType::Array => Some("array"),
        ConfigType::Json => None,
    };
    if let Some(kind) = kind {
        property.insert("type".into(), json!(kind));
        match field.value_type {
            ConfigType::ComponentId => {
                property.insert("format".into(), json!("uuid"));
            }
            ConfigType::ComponentName => {
                property.insert("minLength".into(), json!(1));
                property.insert(
                    "pattern".into(),
                    json!(drasi_computation_contracts::ComponentName::JSON_SCHEMA_PATTERN),
                );
            }
            _ => {}
        }
    }
    if let Some(members) = &field.properties {
        let Value::Object(object) =
            object_json_schema(members, details.map(|details| &details.fields))
        else {
            unreachable!("an object schema")
        };
        for (key, value) in object {
            if key != "type" {
                property.insert(key, value);
            }
        }
    }
    if let Some(items) = &field.items {
        let items = field_json_schema(items, details.and_then(|details| details.items.as_deref()));
        if field.value_type == ConfigType::Object {
            property.insert("additionalProperties".into(), items);
        } else {
            property.insert("items".into(), items);
        }
    } else if kind == Some("array") {
        property.insert("items".into(), json!({}));
    }
    if field.secret {
        property.insert("writeOnly".into(), json!(true));
    }
    if let Some(constraint) = &field.constraint {
        let all_of = property
            .entry("allOf")
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(entries) = all_of {
            entries.push(Value::Object(constraint.schema().clone()));
        }
    }
    if let Some(details) = details {
        let description = match &details.default_description {
            Some(default) => format!("{} Default: {default}", details.description),
            None => details.description.clone(),
        };
        property.insert("description".into(), json!(description));
        if let Some(default) = &details.default {
            property.insert("default".into(), default.clone());
        }
        if let Some(minimum) = details.minimum {
            property.insert("minimum".into(), json!(minimum));
        }
        if let Some(maximum) = details.maximum {
            property.insert("maximum".into(), json!(maximum));
        }
        if !details.allowed_values.is_empty() {
            property.insert("enum".into(), json!(details.allowed_values));
        }
        if details.deprecated {
            property.insert("deprecated".into(), json!(true));
        }
        details.ui.annotate(&mut property);
    }
    Value::Object(property)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ConfigCondition;

    fn definition() -> ConfigDefinition {
        ConfigDefinition::try_new([
            ConfigOption::new(
                "enabled",
                ConfigType::Boolean,
                false,
                "Must remain disabled.",
            )
            .default(false)
            .allowed([json!(false)]),
            ConfigOption::new("count", ConfigType::Integer, false, "Number of items.")
                .default(2)
                .minimum(1)
                .maximum(4),
        ])
        .expect("valid definition")
    }

    #[test]
    fn rich_description_does_not_change_base_metadata_shape() {
        assert_eq!(
            definition().schema(),
            ConfigSchema::from_fields([
                ("enabled", ConfigType::Boolean, false),
                ("count", ConfigType::Integer, false),
            ])
        );
        let schema =
            configuration_json_schema(&definition().schema(), Some(&definition().details()));
        assert_eq!(schema["properties"]["enabled"]["enum"], json!([false]));
        assert_eq!(schema["properties"]["count"]["default"], 2);
        assert_eq!(schema["properties"]["count"]["minimum"], 1);
        assert_eq!(schema["properties"]["count"]["maximum"], 4);
        let old = configuration_json_schema(&definition().schema(), None);
        assert!(old["properties"]["count"].get("default").is_none());
    }

    #[test]
    fn validates_actual_boundary_values_without_applying_defaults() -> Result<()> {
        let description = definition().details();
        for value in [
            json!({}),
            json!({"count":1}),
            json!({"count":4,"enabled":false}),
        ] {
            description.validate(&value)?;
        }
        for value in [
            json!({"count":0}),
            json!({"count":5}),
            json!({"count":-1}),
            json!({"count":u64::MAX}),
            json!({"enabled":true}),
        ] {
            assert!(description.validate(&value).is_err(), "{value}");
        }
        Ok(())
    }

    #[test]
    fn definitions_reject_duplicates_invalid_defaults_and_incompatible_limits() {
        assert!(ConfigDefinition::try_new([
            ConfigOption::new("field", ConfigType::String, false, "One."),
            ConfigOption::new("field", ConfigType::String, false, "Two."),
        ])
        .is_err());
        for option in [
            ConfigOption::new("field", ConfigType::Integer, false, "Wrong default.")
                .default("text"),
            ConfigOption::new("field", ConfigType::Integer, false, "Out of range.")
                .minimum(1)
                .default(0),
            ConfigOption::new("field", ConfigType::String, false, "Wrong constraint.").minimum(1),
            ConfigOption::new("field", ConfigType::Boolean, false, "Wrong choice.")
                .allowed([json!("false")]),
            ConfigOption::new("field", ConfigType::Integer, false, "Reversed bounds.")
                .minimum(5)
                .maximum(4),
        ] {
            assert!(ConfigDefinition::try_new([option]).is_err());
        }
    }

    #[test]
    fn details_cannot_invent_fields_or_publish_secret_defaults() {
        let mut schema = definition().schema();
        schema.fields.remove("count");
        assert!(definition().details().validate_schema(&schema).is_err());
        let mut schema = definition().schema();
        schema.fields.get_mut("count").expect("field").secret = true;
        assert!(definition().details().validate_schema(&schema).is_err());
    }

    #[test]
    fn explicit_null_default_survives_metadata_round_trip() -> Result<()> {
        let definition = ConfigDefinition::try_new([ConfigOption::new(
            "value",
            ConfigType::Json,
            false,
            "Optional JSON value.",
        )
        .default(Value::Null)])?;
        let details: ConfigDetails =
            serde_json::from_slice(&serde_json::to_vec(&definition.details())?)?;
        assert_eq!(details.fields["value"].default, Some(Value::Null));
        let schema = configuration_json_schema(&definition.schema(), Some(&details));
        assert_eq!(
            schema["properties"]["value"].get("default"),
            Some(&Value::Null)
        );
        Ok(())
    }

    #[test]
    fn default_equivalence_is_symmetric_without_mutating_or_discarding_fields() -> Result<()> {
        let definition = ConfigDefinition::try_new([
            ConfigOption::new("start", ConfigType::Integer, false, "Initial value.").default(0),
            ConfigOption::new("step", ConfigType::Integer, false, "Increment.").default(1),
            ConfigOption::new("label", ConfigType::String, false, "Optional label.")
                .default_description("Chosen by the component."),
        ])?;
        let details = definition.details();
        let mut schema = definition.schema();
        let omitted = json!({});
        let expanded = json!({"start": 0, "step": 1});
        assert!(details.equivalent_with_defaults(&schema, &omitted, &expanded)?);
        assert!(details.equivalent_with_defaults(&schema, &expanded, &omitted)?);
        assert_eq!(omitted, json!({}));
        assert_eq!(expanded, json!({"start": 0, "step": 1}));
        assert!(!details.equivalent_with_defaults(&schema, &omitted, &json!({"step": 2}))?);
        assert!(!details.equivalent_with_defaults(
            &schema,
            &omitted,
            &json!({"label": "chosen"})
        )?);
        assert!(details
            .equivalent_with_defaults(&schema, &omitted, &json!({"extra": 1}))
            .is_err());
        schema.allow_additional = true;
        assert!(!details.equivalent_with_defaults(&schema, &omitted, &json!({"extra": 1}))?);
        assert!(details.equivalent_with_defaults(
            &schema,
            &json!({"extra": 1}),
            &json!({"extra": 1, "start": 0, "step": 1}),
        )?);
        assert!(!ConfigDetails::default().equivalent_with_defaults(&schema, &omitted, &expanded)?);
        Ok(())
    }

    #[test]
    fn default_equivalence_validates_values_and_never_merges_explicit_objects() -> Result<()> {
        let definition = ConfigDefinition::try_new([
            ConfigOption::new("required", ConfigType::String, true, "Required value.")
                .default("value"),
            ConfigOption::new("step", ConfigType::Integer, false, "Bounded increment.")
                .default(1)
                .minimum(1)
                .maximum(2),
            ConfigOption::new(
                "settings",
                ConfigType::Object,
                false,
                "Whole object default.",
            )
            .default(json!({"nested": 1})),
            ConfigOption::new("nullable", ConfigType::Json, false, "Literal null default.")
                .default(Value::Null),
        ])?;
        let schema = definition.schema();
        let details = definition.details();
        let base = json!({"required": "value"});
        assert!(details.equivalent_with_defaults(
            &schema,
            &base,
            &json!({"required": "value", "settings": {"nested": 1}, "nullable": null}),
        )?);
        assert!(!details.equivalent_with_defaults(
            &schema,
            &base,
            &json!({"required": "value", "settings": {}}),
        )?);
        for invalid in [
            json!({}),
            json!({"required": "value", "step": 0}),
            json!({"required": "value", "step": 3}),
            json!({"required": "value", "step": "1"}),
            json!({"required": "value", "step": null}),
            json!([]),
        ] {
            assert!(details
                .equivalent_with_defaults(&schema, &base, &invalid)
                .is_err());
            assert!(details
                .equivalent_with_defaults(&schema, &invalid, &base)
                .is_err());
        }
        Ok(())
    }

    fn nested_definition() -> ConfigDefinition {
        let auth = ConfigDefinition::try_with_conditions(
            [
                ConfigOption::new("mode", ConfigType::String, true, "Authentication mode.")
                    .allowed([json!("none"), json!("bearer")])
                    .group("Authentication")
                    .order(1),
                ConfigOption::new("token", ConfigType::String, false, "Bearer token.")
                    .secret()
                    .widget("password")
                    .group("Authentication")
                    .order(2),
            ],
            [ConfigCondition {
                field: "mode".into(),
                values: vec![json!("bearer")],
                require: vec!["token".into()],
            }],
        )
        .expect("valid members");
        ConfigDefinition::try_new([
            ConfigOption::object("auth", false, "Webhook authentication.", auth),
            ConfigOption::array(
                "ports",
                false,
                "Listening ports.",
                ConfigOption::item(ConfigType::Integer, "One port.")
                    .minimum(1)
                    .maximum(65535),
            ),
        ])
        .expect("valid nested definition")
    }

    #[test]
    fn nested_members_items_conditions_and_hints_reach_the_json_schema() {
        let definition = nested_definition();
        let schema = configuration_json_schema(&definition.schema(), Some(&definition.details()));
        let auth = &schema["properties"]["auth"];
        assert_eq!(auth["type"], "object");
        assert_eq!(auth["required"], json!(["mode"]));
        assert_eq!(auth["additionalProperties"], false);
        assert_eq!(
            auth["properties"]["mode"]["enum"],
            json!(["none", "bearer"])
        );
        assert_eq!(auth["properties"]["mode"]["x-ui:group"], "Authentication");
        assert_eq!(auth["properties"]["token"]["writeOnly"], true);
        assert_eq!(auth["properties"]["token"]["x-ui:widget"], "password");
        assert_eq!(auth["properties"]["token"]["x-ui:order"], 2);
        assert_eq!(
            auth["allOf"],
            json!([{
                "if": {"properties": {"mode": {"enum": ["bearer"]}}, "required": ["mode"]},
                "then": {"required": ["token"]},
            }])
        );
        let ports = &schema["properties"]["ports"];
        assert_eq!(ports["items"]["type"], "integer");
        assert_eq!(ports["items"]["maximum"], 65535);
        assert_eq!(ports["items"]["description"], "One port.");
        let map = configuration_json_schema(
            &ConfigDefinition::try_new([ConfigOption::map(
                "secretHeaders",
                false,
                "Header name to value.",
                ConfigOption::item(ConfigType::String, "Header value.").secret(),
            )])
            .expect("map")
            .schema(),
            None,
        );
        assert_eq!(
            map["properties"]["secretHeaders"]["additionalProperties"],
            json!({"type": "string", "writeOnly": true})
        );
        // The structure alone, as hosts enforce it, is a valid JSON Schema
        // that keeps the secret position and drops presentation.
        let structure = definition.schema().fields["auth"].structure_schema();
        assert_eq!(structure["properties"]["token"]["writeOnly"], true);
        assert!(structure["properties"]["token"]
            .get("x-ui:widget")
            .is_none());
        drasi_computation_contracts::ConfigurationConstraint::try_new(structure).expect("compiles");
    }

    #[test]
    fn nested_values_are_validated_by_schema_and_details() -> Result<()> {
        let definition = nested_definition();
        let schema = definition.schema();
        let details = definition.details();
        for value in [
            json!({}),
            json!({"auth": {"mode": "none"}, "ports": [1, 65535]}),
            json!({"auth": {"mode": "bearer", "token": "secret"}}),
        ] {
            schema.validate(&value)?;
            details.validate(&value)?;
        }
        for value in [
            json!({"auth": {}}),
            json!({"auth": {"mode": "bearer"}}),
            json!({"auth": {"mode": "none", "extra": 1}}),
            json!({"auth": {"mode": 1}}),
            json!({"ports": ["80"]}),
        ] {
            assert!(schema.validate(&value).is_err(), "{value}");
        }
        for value in [
            json!({"auth": {"mode": "basic"}}),
            json!({"ports": [0]}),
            json!({"ports": [70000]}),
        ] {
            assert!(details.validate(&value).is_err(), "{value}");
        }
        assert!(schema.contains_secret());
        Ok(())
    }

    #[test]
    fn nested_declarations_must_be_consistent_and_described() {
        let members = || {
            ConfigDefinition::try_new([ConfigOption::new(
                "token",
                ConfigType::String,
                false,
                "Token.",
            )
            .secret()])
            .expect("members")
        };
        assert!(ConfigDefinition::try_new([ConfigOption::new(
            "settings",
            ConfigType::String,
            false,
            "Not an object.",
        )
        .members(members())])
        .is_err());
        assert!(ConfigDefinition::try_new([ConfigOption::object(
            "settings",
            false,
            "Secret default.",
            members(),
        )
        .default(json!({"token": "literal"}))])
        .is_err());
        assert!(ConfigDefinition::try_with_conditions(
            [ConfigOption::new(
                "mode",
                ConfigType::String,
                false,
                "Mode."
            )],
            [ConfigCondition {
                field: "mode".into(),
                values: Vec::new(),
                require: vec!["missing".into()],
            }],
        )
        .is_err());
        assert!(ConfigDefinition::try_new([ConfigOption::new(
            "mode",
            ConfigType::String,
            false,
            "Mode."
        )
        .group("")])
        .is_err());
        let definition = ConfigDefinition::try_new([ConfigOption::object(
            "settings",
            false,
            "Settings.",
            members(),
        )])
        .expect("described");
        let mut details = definition.details();
        assert_eq!(details.undescribed_field(&definition.schema()), None);
        details
            .fields
            .get_mut("settings")
            .expect("settings")
            .fields
            .clear();
        assert_eq!(
            details.undescribed_field(&definition.schema()),
            Some("settings.token".into())
        );
        let mut schema = definition.schema();
        schema
            .fields
            .get_mut("settings")
            .expect("settings")
            .properties
            .as_mut()
            .expect("members")
            .fields
            .insert(
                "snake_case".into(),
                ConfigField::new(ConfigType::String, false),
            );
        assert!(ensure_camel_case_configuration(&schema).is_err());
    }
}
