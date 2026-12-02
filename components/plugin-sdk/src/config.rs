// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The one configuration-schema API.
//!
//! A plugin declares a component's configuration once, as a [`Schema`] of
//! [`Field`]s: each field's key, [`ValueType`], requirement, secrecy, nested
//! members, description, default, supported values and form hints. The SDK
//! publishes two projections of it: [`PublishedSchema`], the field/type
//! contract in the factory's metadata that hosts enforce, and
//! [`PublishedDetails`], the human-readable descriptions, defaults and form
//! hints. [`json_schema`] renders both as one JSON Schema.
//!
//! A [`Schema`] is checked when the plugin definition is built
//! ([`Schema::validate`]), so constructing one never fails.

use crate::{abi, PluginMetadata};
use anyhow::{ensure, Result};
use drasi_contracts::{ComponentId, ComponentName, ImplementationIdentity};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueType {
    Boolean,
    Integer,
    String,
    ComponentId,
    ComponentName,
    Object,
    Array,
    Json,
}

impl ValueType {
    pub(crate) fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Boolean => value.is_boolean(),
            Self::Integer => value.as_i64().is_some() || value.as_u64().is_some(),
            Self::String => value.is_string(),
            Self::ComponentId => value
                .as_str()
                .is_some_and(|text| ComponentId::try_new(text).is_ok()),
            Self::ComponentName => value
                .as_str()
                .is_some_and(|text| ComponentName::try_new(text).is_ok()),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::Json => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedField {
    pub value_type: ValueType,
    pub required: bool,
    /// Host construction requires an unresolved secret reference, never a literal.
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<drasi_contracts::ConfigurationConstraint>,
    /// The members of an object field. Secret members, at any depth, also
    /// require secret references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<Box<PublishedSchema>>,
    /// The schema of every item of an array field, or of every member of an
    /// object field that declares no `properties` (a map with arbitrary keys).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<PublishedField>>,
}

impl PublishedField {
    /// A non-secret field without constraints or nested members.
    pub fn new(value_type: ValueType, required: bool) -> Self {
        Self {
            value_type,
            required,
            secret: false,
            constraint: None,
            properties: None,
            items: None,
        }
    }

    pub(crate) fn accepts(&self, value: &Value) -> bool {
        self.check("", value).is_ok()
    }

    /// Check a literal value against the type, constraint and nested schemas.
    fn check(&self, path: &str, value: &Value) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.value_type.accepts(value)
                && self
                    .constraint
                    .as_ref()
                    .is_none_or(|constraint| constraint.accepts(value)),
            "configuration field {path} has an incompatible type"
        );
        if let (Some(properties), Some(object)) = (&self.properties, value.as_object()) {
            properties.check_object(path, object)?;
        }
        if let Some(items) = &self.items {
            if let Some(array) = value.as_array() {
                for (index, item) in array.iter().enumerate() {
                    items.check(&format!("{path}[{index}]"), item)?;
                }
            }
            if let Some(object) = value.as_object() {
                for (name, member) in object {
                    items.check(&format!("{path}.{name}"), member)?;
                }
            }
        }
        Ok(())
    }

    /// Whether this field or any nested member is secret.
    pub fn contains_secret(&self) -> bool {
        self.secret
            || self
                .properties
                .as_ref()
                .is_some_and(|properties| properties.contains_secret())
            || self
                .items
                .as_ref()
                .is_some_and(|items| items.contains_secret())
    }

    fn validate_definition(&self, path: &str) -> anyhow::Result<()> {
        if let Some(properties) = &self.properties {
            anyhow::ensure!(
                self.value_type == ValueType::Object,
                "configuration field {path} declares members but is not an object"
            );
            properties.validate_definition_at(path)?;
        }
        if let Some(items) = &self.items {
            anyhow::ensure!(
                self.value_type == ValueType::Array
                    || (self.value_type == ValueType::Object && self.properties.is_none()),
                "configuration field {path} declares items but is neither an array nor a map"
            );
            items.validate_definition(&format!("{path}[]"))?;
        }
        if self.properties.is_some() || self.items.is_some() {
            drasi_contracts::ConfigurationConstraint::try_new(self.structure_schema()).map_err(
                |error| {
                    anyhow::anyhow!("configuration field {path} has an invalid structure: {error}")
                },
            )?;
        }
        Ok(())
    }

    /// The JSON Schema of this field's structure, without descriptions:
    /// types, nested members, items, conditions and constraints. Secret
    /// positions are `writeOnly`.
    pub fn structure_schema(&self) -> Value {
        crate::config::field_json_schema(self, None)
    }
}

/// A conditional requirement: while `field` is present (and, when `values`
/// is not empty, equal to one of them), every field in `require` must be
/// present too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub field: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Value>,
    pub require: Vec<String>,
}

impl Condition {
    fn holds(&self, object: &serde_json::Map<String, Value>) -> bool {
        object
            .get(&self.field)
            .is_some_and(|value| self.values.is_empty() || self.values.contains(value))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSchema {
    pub fields: BTreeMap<String, PublishedField>,
    pub allow_additional: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<Condition>,
}

impl PublishedSchema {
    /// Builds a closed schema with non-secret fields.
    pub fn from_fields(fields: impl IntoIterator<Item = (&'static str, ValueType, bool)>) -> Self {
        Self {
            fields: fields
                .into_iter()
                .map(|(name, value_type, required)| {
                    (name.to_owned(), PublishedField::new(value_type, required))
                })
                .collect(),
            allow_additional: false,
            conditions: Vec::new(),
        }
    }

    pub fn constrain(
        &mut self,
        field: &str,
        constraint: drasi_contracts::ConfigurationConstraint,
    ) -> anyhow::Result<()> {
        self.fields
            .get_mut(field)
            .ok_or_else(|| anyhow::anyhow!("constraint names unknown configuration field {field}"))?
            .constraint = Some(constraint);
        Ok(())
    }

    /// Whether any field, at any depth, is secret.
    pub fn contains_secret(&self) -> bool {
        self.fields.values().any(PublishedField::contains_secret)
    }

    /// Check the declaration itself: nested members only on objects, items
    /// only on arrays, and conditions naming declared fields.
    pub fn validate_definition(&self) -> anyhow::Result<()> {
        self.validate_definition_at("")
    }

    fn validate_definition_at(&self, path: &str) -> anyhow::Result<()> {
        let member = |name: &str| {
            if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            }
        };
        for (name, field) in &self.fields {
            drasi_contracts::validate_identifier("configuration field", name)?;
            field.validate_definition(&member(name))?;
        }
        for condition in &self.conditions {
            for name in std::iter::once(&condition.field).chain(&condition.require) {
                anyhow::ensure!(
                    self.fields.contains_key(name),
                    "configuration condition names unknown field {}",
                    member(name)
                );
            }
            anyhow::ensure!(
                !condition.require.is_empty(),
                "configuration condition on {} requires nothing",
                member(&condition.field)
            );
            let field = &self.fields[&condition.field];
            for value in &condition.values {
                anyhow::ensure!(
                    field.accepts(value),
                    "configuration condition value has the wrong type for {}",
                    member(&condition.field)
                );
            }
        }
        Ok(())
    }

    pub fn validate(&self, configuration: &Value) -> anyhow::Result<()> {
        let object = configuration
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("component configuration must be an object"))?;
        for name in object.keys() {
            drasi_contracts::validate_identifier("configuration field", name)?;
        }
        self.check_object("", object)
    }

    fn check_object(
        &self,
        path: &str,
        object: &serde_json::Map<String, Value>,
    ) -> anyhow::Result<()> {
        let member = |name: &str| {
            if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            }
        };
        for (name, field) in &self.fields {
            anyhow::ensure!(
                !field.required || object.contains_key(name),
                "missing configuration field {}",
                member(name)
            );
        }
        for condition in &self.conditions {
            if condition.holds(object) {
                for name in &condition.require {
                    anyhow::ensure!(
                        object.contains_key(name),
                        "configuration field {} is required when {} is set{}",
                        member(name),
                        member(&condition.field),
                        if condition.values.is_empty() {
                            String::new()
                        } else {
                            format!(" to {}", object[&condition.field])
                        }
                    );
                }
            }
        }
        for (name, value) in object {
            match self.fields.get(name) {
                Some(field) => field.check(&member(name), value)?,
                None => anyhow::ensure!(
                    self.allow_additional,
                    "unknown configuration field {}",
                    member(name)
                ),
            }
        }
        Ok(())
    }
}

/// The longest form-hint text (group, widget, placeholder or help).
pub const MAX_UI_TEXT: usize = 1024;

/// Form hints for configuration editors, published as the `x-ui:*`
/// JSON Schema extensions Drasi configuration forms read. They never change
/// what a configuration means or which values are accepted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ui {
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
    pub visible_when: Option<UiCondition>,
}

/// A sibling field that must equal `value`, or have any non-empty value
/// when `value` is absent, for a field to be shown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UiCondition {
    pub field: String,
    #[serde(
        default,
        deserialize_with = "present_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

impl Ui {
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
            drasi_contracts::validate_identifier("configuration form condition", &condition.field)?;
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
pub struct PublishedFieldDetails {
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
    pub fields: BTreeMap<String, PublishedFieldDetails>,
    /// Details of an array field's items or a map field's member values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<PublishedFieldDetails>>,
    #[serde(default, skip_serializing_if = "Ui::is_empty")]
    pub ui: Ui,
}

fn present_default<'de, D>(deserializer: D) -> std::result::Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

impl PublishedFieldDetails {
    fn validate_value(&self, name: &str, value: &Value) -> Result<()> {
        ensure!(
            self.allowed_values.is_empty() || self.allowed_values.contains(value),
            "configuration field {name} is not one of its supported values"
        );
        if let Some(minimum) = self.minimum {
            let valid = match value.as_i64() {
                Some(value) => value >= minimum,
                None => value
                    .as_u64()
                    .is_some_and(|value| minimum <= 0 || value >= minimum as u64),
            };
            ensure!(valid, "configuration field {name} is below its minimum");
        }
        if let Some(maximum) = self.maximum {
            let valid = match value.as_u64() {
                Some(value) => value <= maximum,
                None => value.as_i64().is_some_and(|value| value < 0),
            };
            ensure!(valid, "configuration field {name} exceeds its maximum");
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

    fn validate_field(&self, name: &str, field: &PublishedField) -> Result<()> {
        ensure!(
            !self.description.trim().is_empty(),
            "configuration field {name} has no description"
        );
        ensure!(
            (self.minimum.is_none() && self.maximum.is_none())
                || field.value_type == ValueType::Integer,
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

    fn undescribed(&self, name: &str, field: &PublishedField) -> Option<String> {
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
pub struct PublishedDetails {
    pub fields: BTreeMap<String, PublishedFieldDetails>,
}

impl PublishedDetails {
    pub fn validate_schema(&self, schema: &PublishedSchema) -> Result<()> {
        for (name, details) in &self.fields {
            let field = schema.fields.get(name).ok_or_else(|| {
                anyhow::anyhow!("configuration details name unknown field {name}")
            })?;
            details.validate_field(name, field)?;
        }
        Ok(())
    }

    /// The first declared field, at any depth, these details do not describe.
    pub fn undescribed_field(&self, schema: &PublishedSchema) -> Option<String> {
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
            .ok_or_else(|| anyhow::anyhow!("component configuration must be an object"))?;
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
        schema: &PublishedSchema,
        left: &Value,
        right: &Value,
    ) -> Result<bool> {
        self.validate_schema(schema)?;
        for configuration in [left, right] {
            schema.validate(configuration)?;
            self.validate(configuration)?;
        }
        let (Some(left), Some(right)) = (left.as_object(), right.as_object()) else {
            anyhow::bail!("component configuration must be an object");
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
pub fn ensure_camel_case(schema: &PublishedSchema) -> Result<()> {
    fn nested(field: &PublishedField) -> Result<()> {
        if let Some(properties) = &field.properties {
            ensure_camel_case(properties)?;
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

/// One configuration field: its published type contract and its details.
pub struct Field {
    name: String,
    field: PublishedField,
    details: PublishedFieldDetails,
    /// Why nested members or items are invalid, reported by
    /// [`Schema::validate`].
    invalid: Option<String>,
}

impl Field {
    pub fn new(name: &str, value_type: ValueType, required: bool, description: &str) -> Self {
        Self {
            name: name.into(),
            field: PublishedField::new(value_type, required),
            details: PublishedFieldDetails {
                description: description.into(),
                ..Default::default()
            },
            invalid: None,
        }
    }
    /// An array item declaration for [`Self::items`]; it has no name and is
    /// never required.
    pub fn item(value_type: ValueType, description: &str) -> Self {
        Self::new("", value_type, false, description)
    }
    /// An object field whose members are `members`.
    pub fn object(name: &str, required: bool, description: &str, members: Schema) -> Self {
        Self::new(name, ValueType::Object, required, description).members(members)
    }
    /// An array field whose every item is `item`.
    pub fn array(name: &str, required: bool, description: &str, item: Field) -> Self {
        Self::new(name, ValueType::Array, required, description).items(item)
    }
    /// An object field with arbitrary keys whose every value is `value`,
    /// such as a header map whose values are secret.
    pub fn map(name: &str, required: bool, description: &str, value: Field) -> Self {
        Self::new(name, ValueType::Object, required, description).items(value)
    }
    /// The configuration key this option describes.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Declare an object field's members. Secret members require secret
    /// references wherever they appear.
    pub fn members(mut self, members: Schema) -> Self {
        if let Err(error) = members.validate() {
            self = self.invalidate(format!("{error:#}"));
        }
        self.details.fields = members.details().fields;
        self.field.properties = Some(Box::new(members.published()));
        self
    }
    /// Declare an array field's items, or a map field's member values.
    pub fn items(mut self, item: Field) -> Self {
        self.field.items = Some(Box::new(PublishedField {
            required: false,
            ..item.field
        }));
        self.details.items = Some(Box::new(item.details));
        if let Some(error) = item.invalid {
            self = self.invalidate(error);
        }
        self
    }
    pub fn constraint(mut self, constraint: drasi_contracts::ConfigurationConstraint) -> Self {
        self.field.constraint = Some(constraint);
        self
    }
    /// Constrain the field with a constraint built at run time, such as one
    /// listing registered kinds. A constraint that failed to build makes the
    /// schema invalid ([`Schema::validate`]).
    pub fn try_constraint(
        self,
        constraint: anyhow::Result<drasi_contracts::ConfigurationConstraint>,
    ) -> Self {
        match constraint {
            Ok(constraint) => self.constraint(constraint),
            Err(error) => self.invalidate(format!("{error:#}")),
        }
    }
    fn invalidate(mut self, error: String) -> Self {
        self.invalid.get_or_insert(error);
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
    pub fn ui(mut self, ui: Ui) -> Self {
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

    /// The `onPermanentFailure` setting every reaction publishes with the same
    /// name, values, default and meaning; the reaction declares the parsed value
    /// with `ComponentDescription::with_permanent_failure`.
    pub fn on_permanent_failure() -> Self {
        Self::new(
            ON_PERMANENT_FAILURE,
            ValueType::String,
            false,
            "What the graph does with an input the destination can never accept: stall records \
             a terminal failure on the reaction and delivers nothing more until an operator acts; \
             skip logs the input, counts it on the reaction and continues with the next input. \
             Transient failures are always retried in place.",
        )
        .default(Value::from("stall"))
        .allowed(
            drasi_contracts::PermanentFailurePolicy::VALUES
                .into_iter()
                .map(Value::from),
        )
    }
}

/// The configuration key of every reaction's permanent-failure policy.
pub const ON_PERMANENT_FAILURE: &str = "onPermanentFailure";

/// A component's configuration: its fields and conditional requirements.
/// Field keys are lowerCamelCase identifiers and unique; every field has a
/// description. [`Self::validate`] checks this, and the plugin definition
/// refuses an invalid schema.
pub struct Schema {
    fields: Vec<Field>,
    conditions: Vec<Condition>,
    allow_additional: bool,
}

impl Schema {
    pub fn new(fields: impl IntoIterator<Item = Field>) -> Self {
        Self::with_conditions(fields, [])
    }

    /// A schema with conditional requirements: while a condition's field is
    /// set (to one of its values, when it lists any), its required fields
    /// must be set too.
    pub fn with_conditions(
        fields: impl IntoIterator<Item = Field>,
        conditions: impl IntoIterator<Item = Condition>,
    ) -> Self {
        Self {
            fields: fields.into_iter().collect(),
            conditions: conditions.into_iter().collect(),
            allow_additional: false,
        }
    }

    /// Rebuild a schema from its two published projections, as a Host or a
    /// hand-written producer holds them. A field `details` does not describe
    /// has an empty description, which [`Self::validate`] refuses.
    pub fn from_published(schema: PublishedSchema, mut details: PublishedDetails) -> Self {
        Self {
            fields: schema
                .fields
                .into_iter()
                .map(|(name, field)| Field {
                    details: details.fields.remove(&name).unwrap_or_default(),
                    name,
                    field,
                    invalid: None,
                })
                .collect(),
            conditions: schema.conditions,
            allow_additional: schema.allow_additional,
        }
    }

    /// Accept keys beyond the declared fields, unchecked.
    pub fn allow_additional(mut self) -> Self {
        self.allow_additional = true;
        self
    }

    /// Check the declaration: unique identifier keys, nested members only on
    /// objects, items only on arrays or maps, conditions naming declared
    /// fields, a description for every field, and defaults and supported
    /// values of the declared types.
    pub fn validate(&self) -> Result<()> {
        let mut names = std::collections::BTreeSet::new();
        for field in &self.fields {
            drasi_contracts::validate_identifier("configuration field", &field.name)?;
            if let Some(error) = &field.invalid {
                anyhow::bail!("configuration field {}: {error}", field.name);
            }
            ensure!(
                names.insert(&field.name),
                "duplicate configuration field {}",
                field.name
            );
        }
        let published = self.published();
        published.validate_definition()?;
        self.details().validate_schema(&published)
    }

    /// The field/type contract factory metadata publishes. A later field with
    /// the key of an earlier one replaces it; [`Self::validate`] refuses that.
    pub fn published(&self) -> PublishedSchema {
        PublishedSchema {
            fields: self
                .fields
                .iter()
                .map(|field| (field.name.clone(), field.field.clone()))
                .collect(),
            allow_additional: self.allow_additional,
            conditions: self.conditions.clone(),
        }
    }
    /// The descriptions, defaults, supported values and form hints the
    /// SDK publishes beside the metadata.
    pub fn details(&self) -> PublishedDetails {
        PublishedDetails {
            fields: self
                .fields
                .iter()
                .map(|field| (field.name.clone(), field.details.clone()))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryDetails {
    pub implementation: ImplementationIdentity,
    pub details: PublishedDetails,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetailsManifest {
    pub version: u32,
    pub factories: Vec<FactoryDetails>,
}

impl DetailsManifest {
    pub fn validate(&self, plugin: &PluginMetadata) -> Result<()> {
        ensure!(
            self.version == abi::configuration::VERSION,
            "unsupported configuration-description version"
        );
        let mut seen = std::collections::BTreeSet::new();
        for configuration in &self.factories {
            ensure!(
                seen.insert(&configuration.implementation),
                "duplicate configuration description"
            );
            let factory = plugin
                .factories
                .iter()
                .find(|factory| factory.implementation == configuration.implementation)
                .ok_or_else(|| {
                    anyhow::anyhow!("configuration description does not match a declared factory")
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
pub fn json_schema(schema: &PublishedSchema, details: Option<&PublishedDetails>) -> Value {
    Value::Object(object_json_schema(
        schema,
        details.map(|details| &details.fields),
    ))
}

fn object_json_schema(
    schema: &PublishedSchema,
    details: Option<&BTreeMap<String, PublishedFieldDetails>>,
) -> serde_json::Map<String, Value> {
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
    let mut object = serde_json::Map::new();
    object.insert("type".into(), json!("object"));
    object.insert("properties".into(), Value::Object(properties));
    object.insert("required".into(), json!(required));
    object.insert(
        "additionalProperties".into(),
        json!(schema.allow_additional),
    );
    if !schema.conditions.is_empty() {
        object.insert(
            "allOf".into(),
            Value::Array(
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
            ),
        );
    }
    object
}

pub(crate) fn field_json_schema(
    field: &PublishedField,
    details: Option<&PublishedFieldDetails>,
) -> Value {
    let mut property = serde_json::Map::new();
    let kind = match field.value_type {
        ValueType::Boolean => Some("boolean"),
        ValueType::Integer => Some("integer"),
        ValueType::String | ValueType::ComponentId | ValueType::ComponentName => Some("string"),
        ValueType::Object => Some("object"),
        ValueType::Array => Some("array"),
        ValueType::Json => None,
    };
    if let Some(kind) = kind {
        property.insert("type".into(), json!(kind));
        match field.value_type {
            ValueType::ComponentId => {
                property.insert("format".into(), json!("uuid"));
            }
            ValueType::ComponentName => {
                property.insert("minLength".into(), json!(1));
                property.insert(
                    "pattern".into(),
                    json!(drasi_contracts::ComponentName::JSON_SCHEMA_PATTERN),
                );
            }
            _ => {}
        }
    }
    if let Some(members) = &field.properties {
        let object = object_json_schema(members, details.map(|details| &details.fields));
        for (key, value) in object {
            if key != "type" {
                property.insert(key, value);
            }
        }
    }
    if let Some(items) = &field.items {
        let items = field_json_schema(items, details.and_then(|details| details.items.as_deref()));
        if field.value_type == ValueType::Object {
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
    use crate::config::Condition;

    fn definition() -> Schema {
        Schema::new([
            Field::new(
                "enabled",
                ValueType::Boolean,
                false,
                "Must remain disabled.",
            )
            .default(false)
            .allowed([json!(false)]),
            Field::new("count", ValueType::Integer, false, "Number of items.")
                .default(2)
                .minimum(1)
                .maximum(4),
        ])
    }

    #[test]
    fn rich_description_does_not_change_base_metadata_shape() {
        assert_eq!(
            definition().published(),
            PublishedSchema::from_fields([
                ("enabled", ValueType::Boolean, false),
                ("count", ValueType::Integer, false),
            ])
        );
        let schema = json_schema(&definition().published(), Some(&definition().details()));
        assert_eq!(schema["properties"]["enabled"]["enum"], json!([false]));
        assert_eq!(schema["properties"]["count"]["default"], 2);
        assert_eq!(schema["properties"]["count"]["minimum"], 1);
        assert_eq!(schema["properties"]["count"]["maximum"], 4);
        let old = json_schema(&definition().published(), None);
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
        assert!(Schema::new([
            Field::new("field", ValueType::String, false, "One."),
            Field::new("field", ValueType::String, false, "Two."),
        ])
        .validate()
        .is_err());
        for option in [
            Field::new("field", ValueType::Integer, false, "Wrong default.").default("text"),
            Field::new("field", ValueType::Integer, false, "Out of range.")
                .minimum(1)
                .default(0),
            Field::new("field", ValueType::String, false, "Wrong constraint.").minimum(1),
            Field::new("field", ValueType::Boolean, false, "Wrong choice.")
                .allowed([json!("false")]),
            Field::new("field", ValueType::Integer, false, "Reversed bounds.")
                .minimum(5)
                .maximum(4),
        ] {
            assert!(Schema::new([option]).validate().is_err());
        }
    }

    #[test]
    fn details_cannot_invent_fields_or_publish_secret_defaults() {
        let mut schema = definition().published();
        schema.fields.remove("count");
        assert!(definition().details().validate_schema(&schema).is_err());
        let mut schema = definition().published();
        schema.fields.get_mut("count").expect("field").secret = true;
        assert!(definition().details().validate_schema(&schema).is_err());
    }

    #[test]
    fn explicit_null_default_survives_metadata_round_trip() -> Result<()> {
        let definition =
            Schema::new([
                Field::new("value", ValueType::Json, false, "Optional JSON value.")
                    .default(Value::Null),
            ]);
        let details: PublishedDetails =
            serde_json::from_slice(&serde_json::to_vec(&definition.details())?)?;
        assert_eq!(details.fields["value"].default, Some(Value::Null));
        let schema = json_schema(&definition.published(), Some(&details));
        assert_eq!(
            schema["properties"]["value"].get("default"),
            Some(&Value::Null)
        );
        Ok(())
    }

    #[test]
    fn default_equivalence_is_symmetric_without_mutating_or_discarding_fields() -> Result<()> {
        let definition = Schema::new([
            Field::new("start", ValueType::Integer, false, "Initial value.").default(0),
            Field::new("step", ValueType::Integer, false, "Increment.").default(1),
            Field::new("label", ValueType::String, false, "Optional label.")
                .default_description("Chosen by the component."),
        ]);
        let details = definition.details();
        let mut schema = definition.published();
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
        assert!(
            !PublishedDetails::default().equivalent_with_defaults(&schema, &omitted, &expanded)?
        );
        Ok(())
    }

    #[test]
    fn default_equivalence_validates_values_and_never_merges_explicit_objects() -> Result<()> {
        let definition = Schema::new([
            Field::new("required", ValueType::String, true, "Required value.").default("value"),
            Field::new("step", ValueType::Integer, false, "Bounded increment.")
                .default(1)
                .minimum(1)
                .maximum(2),
            Field::new(
                "settings",
                ValueType::Object,
                false,
                "Whole object default.",
            )
            .default(json!({"nested": 1})),
            Field::new("nullable", ValueType::Json, false, "Literal null default.")
                .default(Value::Null),
        ]);
        let schema = definition.published();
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

    fn nested_definition() -> Schema {
        let auth = Schema::with_conditions(
            [
                Field::new("mode", ValueType::String, true, "Authentication mode.")
                    .allowed([json!("none"), json!("bearer")])
                    .group("Authentication")
                    .order(1),
                Field::new("token", ValueType::String, false, "Bearer token.")
                    .secret()
                    .widget("password")
                    .group("Authentication")
                    .order(2),
            ],
            [Condition {
                field: "mode".into(),
                values: vec![json!("bearer")],
                require: vec!["token".into()],
            }],
        );
        Schema::new([
            Field::object("auth", false, "Webhook authentication.", auth),
            Field::array(
                "ports",
                false,
                "Listening ports.",
                Field::item(ValueType::Integer, "One port.")
                    .minimum(1)
                    .maximum(65535),
            ),
        ])
    }

    #[test]
    fn nested_members_items_conditions_and_hints_reach_the_json_schema() {
        let definition = nested_definition();
        let schema = json_schema(&definition.published(), Some(&definition.details()));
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
        let map = json_schema(
            &Schema::new([Field::map(
                "secretHeaders",
                false,
                "Header name to value.",
                Field::item(ValueType::String, "Header value.").secret(),
            )])
            .published(),
            None,
        );
        assert_eq!(
            map["properties"]["secretHeaders"]["additionalProperties"],
            json!({"type": "string", "writeOnly": true})
        );
        // The structure alone, as hosts enforce it, is a valid JSON Schema
        // that keeps the secret position and drops presentation.
        let structure = definition.published().fields["auth"].structure_schema();
        assert_eq!(structure["properties"]["token"]["writeOnly"], true);
        assert!(structure["properties"]["token"]
            .get("x-ui:widget")
            .is_none());
        drasi_contracts::ConfigurationConstraint::try_new(structure).expect("compiles");
    }

    #[test]
    fn nested_values_are_validated_by_schema_and_details() -> Result<()> {
        let definition = nested_definition();
        let schema = definition.published();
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
        let members =
            || Schema::new([Field::new("token", ValueType::String, false, "Token.").secret()]);
        assert!(Schema::new([
            Field::new("settings", ValueType::String, false, "Not an object.",).members(members())
        ])
        .validate()
        .is_err());
        assert!(Schema::new([
            Field::object("settings", false, "Secret default.", members(),)
                .default(json!({"token": "literal"}))
        ])
        .validate()
        .is_err());
        assert!(Schema::with_conditions(
            [Field::new("mode", ValueType::String, false, "Mode.")],
            [Condition {
                field: "mode".into(),
                values: Vec::new(),
                require: vec!["missing".into()],
            }],
        )
        .validate()
        .is_err());
        assert!(
            Schema::new([Field::new("mode", ValueType::String, false, "Mode.").group("")])
                .validate()
                .is_err()
        );
        let definition = Schema::new([Field::object("settings", false, "Settings.", members())]);
        let mut details = definition.details();
        assert_eq!(details.undescribed_field(&definition.published()), None);
        details
            .fields
            .get_mut("settings")
            .expect("settings")
            .fields
            .clear();
        assert_eq!(
            details.undescribed_field(&definition.published()),
            Some("settings.token".into())
        );
        let mut schema = definition.published();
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
                PublishedField::new(ValueType::String, false),
            );
        assert!(ensure_camel_case(&schema).is_err());
    }
}
