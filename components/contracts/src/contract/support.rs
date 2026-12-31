// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the code that `#[derive(Settings)]` writes calls. No one else does.

use schemars::{generate::SchemaSettings, JsonSchema, SchemaGenerator};
use serde::{de::DeserializeOwned, Serialize};
pub use serde_json::Value;
use serde_json::{json, Map};

use super::{error::Fault, Error, Faults, Result, Secret};

/// The mark of a setting in the JSON schema, which says what a new value does.
const CHANGE_KEYWORD: &str = "x-drasi-change";

/// The word of JSON Schema for a value that is never shown.
const WRITE_ONLY: &str = "writeOnly";

/// Reads the settings of a component from JSON, one after the other. It goes on after a
/// value that is wrong, so that its user sees every fault at once.
pub struct SettingsReader<'a> {
    given: Option<&'a Map<String, Value>>,
    known: Vec<&'static str>,
    faults: Faults,
}

impl<'a> SettingsReader<'a> {
    /// Reads from an object. Null is an object with nothing in it.
    ///
    /// # Errors
    ///
    /// Returns an error for any other JSON.
    pub fn new(json: &'a Value) -> Result<Self> {
        let given = match json {
            Value::Null => None,
            Value::Object(given) => Some(given),
            _ => return Err(Error::permanent("the settings are not an object")),
        };
        Ok(Self {
            given,
            known: Vec::new(),
            faults: Faults::default(),
        })
    }

    /// A setting that the user gives, else its default. None when its value does not
    /// fit.
    pub fn or_default<T: DeserializeOwned + JsonSchema>(
        &mut self,
        name: &'static str,
        default: impl FnOnce() -> T,
    ) -> Option<T> {
        self.known.push(name);
        match self.given.and_then(|given| given.get(name)) {
            Some(value) => self.read(name, value),
            None => Some(default()),
        }
    }

    /// A setting that the user must give. None when it is missing or does not fit.
    pub fn required<T: DeserializeOwned + JsonSchema>(&mut self, name: &'static str) -> Option<T> {
        self.known.push(name);
        if let Some(value) = self.given.and_then(|given| given.get(name)) {
            return self.read(name, value);
        }
        self.faults.push(Fault::with_text(
            format!("config.{name}"),
            "is missing".to_owned(),
            format!("`{name}` is missing"),
        ));
        None
    }

    fn read<T: DeserializeOwned + JsonSchema>(
        &mut self,
        name: &'static str,
        value: &Value,
    ) -> Option<T> {
        let error = match serde_path_to_error::deserialize(value) {
            Ok(value) => return Some(value),
            Err(error) => error,
        };
        let setting = format!("config.{name}");
        // A part whose name serde does not know has a `?`.
        let inside = error.path().to_string();
        let place = match inside.split('?').next().unwrap_or_default() {
            "" | "." => setting.clone(),
            list if list.starts_with('[') => format!("{setting}{list}"),
            field => format!("{setting}.{field}"),
        };
        let place = place.trim_end_matches('.').to_owned();
        let reason = if holds_secret::<T>() {
            "does not fit; its value is a secret and is not shown".to_owned()
        } else {
            format!("does not fit: {}", error.inner())
        };
        let text = match reason.strip_prefix("does not fit") {
            Some(why) if place != setting => format!("`{name}` does not fit at `{place}`{why}"),
            _ => format!("`{name}` {reason}"),
        };
        self.faults.push(Fault::with_text(place, reason, text));
        None
    }

    /// Ends the reading.
    ///
    /// # Errors
    ///
    /// Returns an error with each setting that is missing, does not fit or does not
    /// exist.
    pub fn finish(mut self) -> Result<()> {
        let names = self.given.into_iter().flat_map(Map::keys);
        for name in names.filter(|name| !self.known.contains(&name.as_str())) {
            self.faults.push(Fault::with_text(
                format!("config.{name}"),
                "there is no setting with this name".to_owned(),
                format!("there is no setting `{name}`"),
            ));
        }
        self.faults.into_result()
    }

    /// Ends the reading of settings that cannot be made, because one of them is missing
    /// or does not fit.
    pub fn refuse(self) -> Error {
        self.finish()
            .err()
            .unwrap_or_else(|| Error::permanent("the settings do not fit"))
    }
}

/// A type that is a [`Secret`], or a collection of them. The mark `secret` wants it.
#[diagnostic::on_unimplemented(
    message = "a setting with `secret` has the type `Secret`, which nothing shows",
    label = "this type does not hide its value"
)]
pub trait HoldsSecret {}
impl HoldsSecret for Secret {}
impl<T: HoldsSecret> HoldsSecret for Option<T> {}
impl<T: HoldsSecret> HoldsSecret for Vec<T> {}
impl<K, T: HoldsSecret> HoldsSecret for std::collections::BTreeMap<K, T> {}
impl<K, T: HoldsSecret, S> HoldsSecret for std::collections::HashMap<K, T, S> {}

/// Compiles only for a type that hides its value.
pub const fn is_secret<T: HoldsSecret>() {}

/// Whether a value of the type can have a secret in it, at any depth. The schema of the
/// type says so.
fn holds_secret<T: JsonSchema>() -> bool {
    let mut generator = SchemaSettings::draft07().into_generator();
    let schema = generator.subschema_for::<T>().to_value();
    let definitions = generator.take_definitions(true);
    has_secret(&schema) || definitions.values().any(has_secret)
}

fn has_secret(schema: &Value) -> bool {
    match schema {
        Value::Object(words) => {
            words.get(WRITE_ONLY) == Some(&Value::Bool(true)) || words.values().any(has_secret)
        }
        Value::Array(schemas) => schemas.iter().any(has_secret),
        _ => false,
    }
}

/// Whether the schema is of a secret, or of a collection of secrets and nothing else.
fn is_all_secret(schema: &Map<String, Value>) -> bool {
    let inside = ["items", "additionalProperties"];
    schema.get(WRITE_ONLY) == Some(&Value::Bool(true))
        || inside.iter().any(|word| {
            let inner = schema.get(*word).and_then(Value::as_object);
            inner.is_some_and(is_all_secret)
        })
}

/// Writes the JSON schema of the settings of a component.
pub struct SettingsSchema {
    generator: SchemaGenerator,
    properties: Map<String, Value>,
    required: Vec<&'static str>,
}

/// One setting, for its schema.
pub struct SettingDescription {
    /// The name in JSON.
    pub name: &'static str,
    /// The text of the author.
    pub description: &'static str,
    /// Whether the user must give it.
    pub required: bool,
    /// What a new value does: `state`, `runtime` or `live`.
    pub change: &'static str,
}

impl Default for SettingsSchema {
    fn default() -> Self {
        Self {
            generator: SchemaSettings::draft07().into_generator(),
            properties: Map::new(),
            required: Vec::new(),
        }
    }
}

impl SettingsSchema {
    /// Adds a setting of the type `T`, with its default value.
    pub fn setting<T: JsonSchema>(&mut self, setting: SettingDescription, default: Option<Value>) {
        let mut schema = match self.generator.subschema_for::<T>().to_value() {
            Value::Object(schema) => schema,
            _ => Map::new(),
        };
        // In draft 7 the words beside a `$ref` are not read.
        if let Some(reference) = schema.remove("$ref") {
            schema.insert("allOf".to_owned(), json!([{ "$ref": reference }]));
        }
        if !setting.description.is_empty() {
            schema.insert("description".to_owned(), setting.description.into());
        }
        if let Some(default) = default {
            schema.insert("default".to_owned(), default);
        }
        if is_all_secret(&schema) {
            schema.insert(WRITE_ONLY.to_owned(), true.into());
        }
        schema.insert(CHANGE_KEYWORD.to_owned(), setting.change.into());
        if setting.required {
            self.required.push(setting.name);
        }
        self.properties
            .insert(setting.name.to_owned(), Value::Object(schema));
    }

    /// The whole schema.
    pub fn finish(mut self, description: &str) -> Value {
        let mut schema = json!({
            "type": "object",
            "properties": self.properties,
            "required": self.required,
            "additionalProperties": false,
        });
        if !description.is_empty() {
            schema["description"] = description.into();
        }
        let definitions = self.generator.take_definitions(true);
        if !definitions.is_empty() {
            schema["definitions"] = Value::Object(definitions);
        }
        schema
    }
}

/// The default value of a setting, for its schema.
pub fn default_value<T: Serialize>(value: &T) -> Option<Value> {
    serde_json::to_value(value).ok()
}
