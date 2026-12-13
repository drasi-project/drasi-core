// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Factory configuration: one flat camelCase object, `stream` beside the
//! shared [`CdcSettings`] that the SQL Server bootstrap providers parse
//! too. `password` is the only secret.

use anyhow::{Context, Result};
use drasi_mssql_common::capture::{definition, settings::*};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
use serde_json::Value;

const STREAM: &str = "stream";

/// A parsed factory configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct MsSqlSourceConfig {
    /// The output stream.
    pub stream: String,
    /// The shared connection, table and polling settings.
    pub settings: CdcSettings,
}

impl MsSqlSourceConfig {
    /// Parses and statically validates `value`. Unknown fields, including a
    /// nested `settings` object, are rejected.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown field, a wrong type or an invalid
    /// value.
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut object = value
            .as_object()
            .context("SQL Server source configuration must be an object")?
            .clone();
        let stream = match object.remove(STREAM) {
            Some(Value::String(stream)) => stream,
            Some(_) => anyhow::bail!("stream must be a string"),
            None => anyhow::bail!("stream is required"),
        };
        let settings = CdcSettings::from_value(Value::Object(object))?;
        let config = Self { stream, settings };
        config.validate()?;
        Ok(config)
    }

    /// Validates the configuration statically: no I/O and no credentials
    /// requirement.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting.
    pub fn validate(&self) -> Result<()> {
        drasi_plugin_sdk::contracts::StreamId::try_new(self.stream.clone())?;
        self.settings.validate()
    }

    /// Returns the configuration as the factory accepts it, with defaults
    /// filled.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings cannot be serialized.
    pub fn to_value(&self) -> Result<Value> {
        let Value::Object(mut object) = serde_json::to_value(&self.settings)? else {
            anyhow::bail!("SQL Server settings did not serialize as an object");
        };
        object.insert(STREAM.into(), Value::String(self.stream.clone()));
        Ok(Value::Object(object))
    }
}

/// Returns the published configuration: `stream` beside the shared settings
/// options of `drasi_mssql_common::capture::definition`.
pub fn definition() -> Schema {
    let mut options = vec![Field::new(
        STREAM,
        ValueType::String,
        true,
        "Output stream identifier carried by every emitted change.",
    )
    .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream)];
    options.extend(definition::options());
    Schema::new(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Value {
        json!({"stream": "items/out", "database": "app", "user": "drasi", "password": "p"})
    }

    #[test]
    fn round_trips_with_defaults_and_published_defaults_agree() {
        let config = MsSqlSourceConfig::from_value(&base()).unwrap();
        let value = config.to_value().unwrap();
        let schema = definition().published();
        schema.validate(&value).unwrap();
        assert_eq!(MsSqlSourceConfig::from_value(&value).unwrap(), config);
        let details = definition().details();
        details.validate_schema(&schema).unwrap();
        assert!(details
            .equivalent_with_defaults(&schema, &base(), &value)
            .unwrap());
        for name in SETTINGS_FIELDS {
            assert!(schema.fields.contains_key(*name), "{name} is published");
        }
        assert_eq!(schema.fields.len(), SETTINGS_FIELDS.len() + 1);
    }

    #[test]
    fn password_is_the_only_top_level_secret() {
        let schema = definition().published();
        let secrets: Vec<_> = schema
            .fields
            .iter()
            .filter(|(_, field)| field.secret)
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(secrets, ["password"]);
    }

    #[test]
    fn retired_nested_and_misspelled_fields_are_rejected() {
        for (field, value) in [
            ("settings", json!({"connection": {"host": "h"}})),
            ("connection", json!({})),
            ("pasword", json!("x")),
            ("barrier_table", json!("t")),
            ("shutdown_timeout_ms", json!(1)),
        ] {
            let mut config = base();
            config[field] = value;
            assert!(MsSqlSourceConfig::from_value(&config).is_err(), "{field}");
        }
        let mut missing = base();
        missing.as_object_mut().unwrap().remove("stream");
        assert!(MsSqlSourceConfig::from_value(&missing).is_err());
    }
}
