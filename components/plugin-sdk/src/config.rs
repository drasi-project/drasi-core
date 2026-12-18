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
use anyhow::Context as _;
use anyhow::{ensure, Result};
use drasi_contracts::{ComponentId, ComponentName, ImplementationIdentity};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The type of a configuration value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueType {
    /// A boolean.
    Boolean,
    /// An integer.
    Integer,
    /// A string.
    String,
    /// A component ID (a UUID).
    ComponentId,
    /// A component name.
    ComponentName,
    /// An object.
    Object,
    /// An array.
    Array,
    /// Any JSON value.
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

/// The published type contract of one configuration field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedField {
    /// The value's type.
    pub value_type: ValueType,
    /// Whether the field must be present.
    pub required: bool,
    /// Host construction requires an unresolved secret reference, never a literal.
    pub secret: bool,
    /// An inline JSON Schema the value must also satisfy, if any.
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
    /// The graph fact DrasiLib fills this setting with; an author never
    /// writes a derived setting (`x-drasi-derived`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived: Option<drasi_contracts::definition::DerivedSetting>,
    /// A store plugin's location setting, which DrasiLib fills for a
    /// `temporary` store (`x-drasi-location`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub location: bool,
    /// What a change of this field means for a built component
    /// (`x-drasi-change`): `state`, `runtime` or `live`. An unmarked field
    /// takes its enclosing field's class, and a top-level unmarked field is
    /// `state`. The fingerprints are computed from these marks
    /// ([`fingerprints`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<drasi_contracts::ChangeClass>,
}

impl PublishedField {
    /// Returns a non-secret field without constraints or nested members.
    pub fn new(value_type: ValueType, required: bool) -> Self {
        Self {
            value_type,
            required,
            secret: false,
            constraint: None,
            properties: None,
            items: None,
            derived: None,
            location: false,
            change: None,
        }
    }

    /// The derived setting this field is: its own marker, or the marker its
    /// constraint carries (as the reactions' alias map does).
    pub fn derived_setting(&self) -> Option<drasi_contracts::definition::DerivedSetting> {
        self.derived.or_else(|| {
            self.constraint
                .as_ref()?
                .schema()
                .get(drasi_contracts::definition::DERIVED_KEYWORD)?
                .as_str()
                .and_then(drasi_contracts::definition::DerivedSetting::parse)
        })
    }

    pub(crate) fn accepts(&self, value: &Value) -> bool {
        self.check("", value).is_ok()
    }

    /// Checks a literal value against the type, constraint and nested schemas.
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

    /// Returns whether this field or any nested member is secret.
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
        anyhow::ensure!(
            self.derived_setting().is_none() || !self.secret,
            "configuration field {path} is derived, so it cannot be secret"
        );
        anyhow::ensure!(
            !self.location
                || self.value_type == ValueType::String
                    && !self.secret
                    && self.derived_setting().is_none(),
            "configuration field {path} is a location, so it is a string that is neither secret nor derived"
        );
        anyhow::ensure!(
            self.change.is_none() || self.derived_setting().is_none(),
            "configuration field {path} is derived, so it never enters a fingerprint and takes no change class"
        );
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
            drasi_contracts::ConfigurationConstraint::try_new(self.structure_schema())
                .with_context(|| format!("configuration field {path} has an invalid structure"))?;
        }
        Ok(())
    }

    /// Returns the JSON Schema of this field's structure, without descriptions:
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
    /// The field whose presence triggers the condition.
    pub field: String,
    /// The values of `field` that trigger it; empty means any value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Value>,
    /// The fields that must then be present.
    pub require: Vec<String>,
}

impl Condition {
    fn holds(&self, object: &serde_json::Map<String, Value>) -> bool {
        object
            .get(&self.field)
            .is_some_and(|value| self.values.is_empty() || self.values.contains(value))
    }
}

/// The published type contract of a configuration, which hosts enforce.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedSchema {
    /// The fields, by key.
    pub fields: BTreeMap<String, PublishedField>,
    /// Whether keys the schema does not declare are accepted.
    pub allow_additional: bool,
    /// The conditional requirements.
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

    /// Adds a constraint to a declared field.
    ///
    /// # Errors
    ///
    /// Returns an error when `field` is not declared.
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

    /// Returns whether any field, at any depth, is secret.
    pub fn contains_secret(&self) -> bool {
        self.fields.values().any(PublishedField::contains_secret)
    }

    /// Checks the declaration itself: nested members only on objects, items
    /// only on arrays or maps, and conditions naming declared fields.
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

    /// Checks a configuration value against the schema: an object of declared,
    /// well-typed fields with every required and conditionally required field
    /// present.
    ///
    /// # Errors
    ///
    /// Returns an error describing the first violation.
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
    /// Text shown in an empty field (`x-ui:placeholder`).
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
    /// The sibling field.
    pub field: String,
    /// The value it must equal; `None` requires any non-empty value.
    #[serde(
        default,
        deserialize_with = "present_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

impl Ui {
    /// Returns whether no form hint is set.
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

/// The human-readable details of one configuration field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedFieldDetails {
    /// What the field means.
    pub description: String,
    /// The value used when the field is absent, if any.
    #[serde(
        default,
        deserialize_with = "present_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub default: Option<Value>,
    /// A description of a default that is not a literal, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_description: Option<String>,
    /// The smallest allowed integer value, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<i64>,
    /// The largest allowed integer value, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<u64>,
    /// The allowed values; empty means any value of the type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<Value>,
    /// Whether the field is deprecated.
    #[serde(default)]
    pub deprecated: bool,
    /// Details of an object field's declared members.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, PublishedFieldDetails>,
    /// Details of an array field's items or a map field's member values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<PublishedFieldDetails>>,
    /// The field's form hints.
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
    /// Refuses a value outside the field's supported values or range, at
    /// the setting (`name`, its dotted path) with a
    /// [`drasi_contracts::ConfigurationRefusal`].
    fn validate_value(&self, name: &str, value: &Value) -> Result<()> {
        use drasi_contracts::ConfigurationRefusal;
        ConfigurationRefusal::ensure(
            self.allowed_values.is_empty() || self.allowed_values.contains(value),
            name,
            format!("configuration field {name} is not one of its supported values"),
        )?;
        if let Some(minimum) = self.minimum {
            let valid = match value.as_i64() {
                Some(value) => value >= minimum,
                None => value
                    .as_u64()
                    .is_some_and(|value| minimum <= 0 || value >= minimum as u64),
            };
            ConfigurationRefusal::ensure(
                valid,
                name,
                format!("configuration field {name} is below its minimum"),
            )?;
        }
        if let Some(maximum) = self.maximum {
            let valid = match value.as_u64() {
                Some(value) => value <= maximum,
                None => value.as_i64().is_some_and(|value| value < 0),
            };
            ConfigurationRefusal::ensure(
                valid,
                name,
                format!("configuration field {name} exceeds its maximum"),
            )?;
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

/// The human-readable details of a configuration's fields.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedDetails {
    /// The details, by field key.
    pub fields: BTreeMap<String, PublishedFieldDetails>,
}

impl PublishedDetails {
    /// Checks that the details describe only declared fields, consistently with
    /// their types.
    ///
    /// # Errors
    ///
    /// Returns an error for details of an unknown field or details that contradict
    /// a field's type.
    pub fn validate_schema(&self, schema: &PublishedSchema) -> Result<()> {
        for (name, details) in &self.fields {
            let field = schema.fields.get(name).ok_or_else(|| {
                anyhow::anyhow!("configuration details name unknown field {name}")
            })?;
            details.validate_field(name, field)?;
        }
        Ok(())
    }

    /// Returns the first declared field, at any depth, these details do not describe.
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

    /// Validates explicit values, including those of described nested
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

    /// Compares configurations after filling only missing top-level fields with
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
    /// Returns a field with a key, type, requirement and description.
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
    /// Returns an array item declaration for [`Self::items`]; it has no name and is
    /// never required.
    pub fn item(value_type: ValueType, description: &str) -> Self {
        Self::new("", value_type, false, description)
    }
    /// Returns an object field whose members are `members`.
    pub fn object(name: &str, required: bool, description: &str, members: Schema) -> Self {
        Self::new(name, ValueType::Object, required, description).members(members)
    }
    /// Returns an array field whose every item is `item`.
    pub fn array(name: &str, required: bool, description: &str, item: Field) -> Self {
        Self::new(name, ValueType::Array, required, description).items(item)
    }
    /// Returns an object field with arbitrary keys whose every value is `value`,
    /// such as a header map whose values are secret.
    pub fn map(name: &str, required: bool, description: &str, value: Field) -> Self {
        Self::new(name, ValueType::Object, required, description).items(value)
    }
    /// Returns the configuration key this option describes.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Declares an object field's members. Secret members require secret
    /// references wherever they appear.
    pub fn members(mut self, members: Schema) -> Self {
        if let Err(error) = members.validate() {
            self = self.invalidate(format!("{error:#}"));
        }
        self.details.fields = members.details().fields;
        self.field.properties = Some(Box::new(members.published()));
        self
    }
    /// Declares an array field's items, or a map field's member values.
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
    /// Constrains the field's value with an inline JSON Schema.
    pub fn constraint(mut self, constraint: drasi_contracts::ConfigurationConstraint) -> Self {
        self.field.constraint = Some(constraint);
        self
    }
    /// Constrains the field with a constraint built at run time, such as one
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
    /// Sets the value used when the field is absent.
    pub fn default(mut self, value: impl Into<Value>) -> Self {
        self.details.default = Some(value.into());
        self
    }
    /// Describes a default that is not a literal value.
    pub fn default_description(mut self, description: &str) -> Self {
        self.details.default_description = Some(description.into());
        self
    }
    /// Sets the smallest allowed integer value.
    pub fn minimum(mut self, value: i64) -> Self {
        self.details.minimum = Some(value);
        self
    }
    /// Sets the largest allowed integer value.
    pub fn maximum(mut self, value: u64) -> Self {
        self.details.maximum = Some(value);
        self
    }
    /// Sets the allowed values.
    pub fn allowed(mut self, values: impl IntoIterator<Item = Value>) -> Self {
        self.details.allowed_values = values.into_iter().collect();
        self
    }
    /// Marks the field deprecated.
    pub fn deprecated(mut self) -> Self {
        self.details.deprecated = true;
        self
    }
    /// Marks the field as a derived setting: DrasiLib fills it in from the
    /// graph and an author never writes it. The published schema carries the
    /// marker as `x-drasi-derived`.
    pub fn derived(mut self, setting: drasi_contracts::definition::DerivedSetting) -> Self {
        self.field.derived = Some(setting);
        self
    }
    /// Marks a store plugin's string field as its location: DrasiLib fills
    /// it with a private directory for a `temporary` store, and an author
    /// never writes it there. The published schema carries the marker as
    /// `x-drasi-location`.
    pub fn location(mut self) -> Self {
        self.field.location = true;
        self
    }
    /// Marks what a change of this field means for a built component
    /// (`x-drasi-change`): `state` (its stored state no longer applies; the
    /// default for an unmarked field), `runtime` (it is built again and keeps
    /// its state) or `live` (the live object can take it). Members and items
    /// without their own mark take this one. The SDK computes the kind's
    /// fingerprints from these marks.
    pub fn change(mut self, class: drasi_contracts::ChangeClass) -> Self {
        self.field.change = Some(class);
        self
    }
    /// Marks the field secret: hosts accept only an unresolved secret or
    /// environment reference for it, never a literal, a parameter or a
    /// reference with a default, and it cannot publish a default.
    pub fn secret(mut self) -> Self {
        self.field.secret = true;
        self
    }
    /// Sets all form hints at once.
    pub fn ui(mut self, ui: Ui) -> Self {
        self.details.ui = ui;
        self
    }
    /// Sets the form section (`x-ui:group`).
    pub fn group(mut self, group: &str) -> Self {
        self.details.ui.group = Some(group.into());
        self
    }
    /// Sets the position within the form section (`x-ui:order`).
    pub fn order(mut self, order: i64) -> Self {
        self.details.ui.order = Some(order);
        self
    }
    /// Sets the form editor (`x-ui:widget`), such as `password` or `textarea`.
    pub fn widget(mut self, widget: &str) -> Self {
        self.details.ui.widget = Some(widget.into());
        self
    }
    /// Sets the text shown in an empty field (`x-ui:placeholder`).
    pub fn placeholder(mut self, placeholder: &str) -> Self {
        self.details.ui.placeholder = Some(placeholder.into());
        self
    }
    /// Sets the help shown below the field (`x-ui:help`).
    pub fn help(mut self, help: &str) -> Self {
        self.details.ui.help = Some(help.into());
        self
    }

    /// Returns the `onPermanentFailure` setting every reaction publishes with the same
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
        // The graph reads the policy from the built instance's declaration.
        .change(drasi_contracts::ChangeClass::Runtime)
    }
}

/// The configuration key of every reaction's permanent-failure policy.
pub const ON_PERMANENT_FAILURE: &str = "onPermanentFailure";

/// A component's configuration: its fields and conditional requirements.
/// Field keys are unique identifiers and every field has a description;
/// [`Self::validate`] checks this, and the plugin definition refuses an
/// invalid schema. Keys are lowerCamelCase: the plugin definition refuses
/// any other key for every factory role ([`ensure_camel_case`]).
pub struct Schema {
    fields: Vec<Field>,
    conditions: Vec<Condition>,
    allow_additional: bool,
}

impl Schema {
    /// Returns a schema of fields, with no conditions and no additional keys.
    pub fn new(fields: impl IntoIterator<Item = Field>) -> Self {
        Self::with_conditions(fields, [])
    }

    /// Returns a schema with conditional requirements: while a condition's field is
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

    /// Rebuilds a schema from its two published projections, as a Host or a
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

    /// Accepts keys beyond the declared fields, unchecked.
    pub fn allow_additional(mut self) -> Self {
        self.allow_additional = true;
        self
    }

    /// Checks the declaration: unique identifier keys, nested members only on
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

    /// Returns the field/type contract factory metadata publishes. A later field with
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
    /// Returns the descriptions, defaults, supported values and form hints the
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

/// The configuration details of one factory.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryDetails {
    /// The factory's implementation.
    pub implementation: ImplementationIdentity,
    /// Its configuration details.
    pub details: PublishedDetails,
}

/// The configuration details of every factory of a plugin, published through
/// the configuration extension.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetailsManifest {
    /// The manifest version, [`abi::configuration::VERSION`].
    pub version: u32,
    /// The details of each factory.
    pub factories: Vec<FactoryDetails>,
}

impl DetailsManifest {
    /// Checks the manifest against the plugin's metadata.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsupported version, a duplicate or unknown
    /// factory, or details that contradict a factory's published schema.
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

/// Produces the same JSON Schema for API discovery and generated documentation.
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
    if let Some(setting) = field.derived_setting() {
        property.insert(
            drasi_contracts::definition::DERIVED_KEYWORD.into(),
            json!(setting.as_str()),
        );
    }
    if field.location {
        property.insert(
            drasi_contracts::definition::LOCATION_KEYWORD.into(),
            json!(true),
        );
    }
    if let Some(class) = field.change {
        property.insert(
            drasi_contracts::CHANGE_KEYWORD.into(),
            json!(class.as_str()),
        );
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
mod tests;

/// The fingerprints of a configuration, computed from the schema's change
/// marks with no plugin code (`x-drasi-change`; [`Field::change`]):
///
/// - the state fingerprint covers every value of class `state` (an unmarked
///   top-level field, or a key the schema does not declare);
/// - the runtime fingerprint covers every value of class `state` or
///   `runtime`, so a `runtime` change changes only it;
/// - a `live` value enters neither.
///
/// Derived settings (`x-drasi-derived`: the graph's wiring, such as the
/// component's ID, its inputs and streams) never enter either fingerprint:
/// DrasiLib adds the graph facts that matter itself. Secrets never do
/// either: a value at a secret field, or at one of the JSON pointers in
/// `unresolved`, is replaced by one marker, so neither its placeholder nor
/// its resolved value changes a fingerprint. Object keys are compared in a
/// canonical order.
pub fn fingerprints(
    schema: &PublishedSchema,
    version: u32,
    configuration: &Value,
    unresolved: &[String],
) -> drasi_contracts::Fingerprints {
    use drasi_contracts::ChangeClass;
    const SECRET: &str = "\u{0}secret";
    fn escape(token: &str) -> String {
        token.replace('~', "~0").replace('/', "~1")
    }
    struct Walk<'a> {
        unresolved: &'a [String],
    }
    impl Walk<'_> {
        /// The value's projections onto the state and runtime fingerprints,
        /// each `None` when nothing of it enters that fingerprint.
        fn value(
            &self,
            field: Option<&PublishedField>,
            class: ChangeClass,
            pointer: &str,
            value: &Value,
        ) -> (Option<Value>, Option<Value>) {
            if field.is_some_and(|field| field.derived_setting().is_some()) {
                return (None, None);
            }
            let class = field.and_then(|field| field.change).unwrap_or(class);
            if field.is_some_and(|field| field.secret)
                || self.unresolved.iter().any(|place| place == pointer)
            {
                let marker = Value::String(SECRET.into());
                return match class {
                    ChangeClass::State => (Some(marker.clone()), Some(marker)),
                    ChangeClass::Runtime => (None, Some(marker)),
                    ChangeClass::Live => (None, None),
                };
            }
            match value {
                Value::Object(members) => {
                    let properties = field.and_then(|field| field.properties.as_deref());
                    let items = field.and_then(|field| field.items.as_deref());
                    self.object(properties, items, class, pointer, members)
                }
                Value::Array(values) => {
                    let items = field.and_then(|field| field.items.as_deref());
                    let mut state = Vec::new();
                    let mut runtime = Vec::new();
                    for (index, item) in values.iter().enumerate() {
                        let (s, r) = self.value(items, class, &format!("{pointer}/{index}"), item);
                        state.push(s.unwrap_or(Value::Null));
                        runtime.push(r.unwrap_or(Value::Null));
                    }
                    (
                        (class == ChangeClass::State || state.iter().any(|v| !v.is_null()))
                            .then_some(Value::Array(state)),
                        (class != ChangeClass::Live || runtime.iter().any(|v| !v.is_null()))
                            .then_some(Value::Array(runtime)),
                    )
                }
                scalar => match class {
                    ChangeClass::State => (Some(scalar.clone()), Some(scalar.clone())),
                    ChangeClass::Runtime => (None, Some(scalar.clone())),
                    ChangeClass::Live => (None, None),
                },
            }
        }

        fn object(
            &self,
            properties: Option<&PublishedSchema>,
            items: Option<&PublishedField>,
            class: ChangeClass,
            pointer: &str,
            members: &serde_json::Map<String, Value>,
        ) -> (Option<Value>, Option<Value>) {
            let mut state = serde_json::Map::new();
            let mut runtime = serde_json::Map::new();
            for (name, member) in members {
                let field = properties
                    .and_then(|properties| properties.fields.get(name))
                    .or(items);
                let (s, r) =
                    self.value(field, class, &format!("{pointer}/{}", escape(name)), member);
                if let Some(s) = s {
                    state.insert(name.clone(), s);
                }
                if let Some(r) = r {
                    runtime.insert(name.clone(), r);
                }
            }
            (
                (class == ChangeClass::State || !state.is_empty()).then_some(Value::Object(state)),
                (class != ChangeClass::Live || !runtime.is_empty())
                    .then_some(Value::Object(runtime)),
            )
        }
    }
    let walk = Walk { unresolved };
    let (state, runtime) = match configuration {
        Value::Object(members) => walk.object(Some(schema), None, ChangeClass::State, "", members),
        other => walk.value(None, ChangeClass::State, "", other),
    };
    drasi_contracts::Fingerprints::of(
        version,
        &state.unwrap_or(Value::Null),
        &runtime.unwrap_or(Value::Null),
    )
}
