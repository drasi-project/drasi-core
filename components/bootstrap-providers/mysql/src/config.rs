// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standalone snapshot's configuration: one flat camelCase object, the
//! same shared [`MySqlSourceSettings`] as the MySQL source plus
//! `labels`. The served source (whose element identities and server id the
//! snapshot uses) and its stream come from the graph relation, not from this
//! configuration. The coordinated providers take no configuration: the
//! paired source's coordinator uses the source's own settings.

use anyhow::{Context, Result};
use drasi_mysql_common::capture::{
    definition, MySqlConfig, MySqlOutput, MySqlSourceSettings, StartFrom,
};
use drasi_plugin_sdk::contracts::{ComponentId, ConfigurationRefusal, RefusesSetting};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
use serde_json::{json, Value};

/// A parsed standalone snapshot configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct MySqlBootstrapConfig {
    /// Upper bound on the tables loaded, within `settings.tables`; empty
    /// loads the whole allowlist. A query's labels narrow it further.
    pub labels: Vec<String>,
    /// The source's flat settings.
    pub settings: MySqlSourceSettings,
}

impl MySqlBootstrapConfig {
    /// Parses and validates `value`, rejecting unknown and foreign fields.
    /// Each refusal of a rule names its setting.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown or foreign field, a wrong type or an
    /// invalid value.
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut object = value
            .as_object()
            .context("MySQL bootstrap configuration must be an object")?
            .clone();
        let labels = match object.remove("labels") {
            None => Vec::new(),
            Some(value) => serde_json::from_value(value)
                .context("labels must be strings")
                .at_setting("labels")?,
        };
        let settings: MySqlSourceSettings =
            serde_json::from_value(Value::Object(object)).context("invalid MySQL settings")?;
        settings.validate_static()?;
        ConfigurationRefusal::ensure(
            !settings.tables.is_empty(),
            "tables",
            "a standalone MySQL snapshot requires an explicit table list",
        )?;
        ConfigurationRefusal::ensure(
            settings.start_from == StartFrom::End,
            "startFrom",
            "a standalone MySQL snapshot requires startFrom end",
        )?;
        Ok(Self { labels, settings })
    }

    /// Returns the engine configuration for the served `source`, with `serverId`
    /// derived from its identity like the source derives it.
    pub fn engine_config(&self, source: &ComponentId) -> Result<MySqlConfig> {
        let config = self
            .settings
            .engine_config(source, MySqlOutput::Changes, None)?;
        config.validate()?;
        Ok(config)
    }
}

/// Returns the published standalone configuration: `labels` beside the
/// source's own settings options (`drasi_mysql_common::capture::definition`).
pub fn definition() -> Schema {
    let mut options = definition::options();
    options.push(
        Field::new("labels", ValueType::Array, false, "Upper bound on the tables loaded, within the allowlist; empty loads the whole allowlist. Each query's labels narrow it further.")
            .default(json!([])),
    );
    Schema::new(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Value {
        json!({
            "database": "app",
            "user": "drasi",
            "tables": ["items"]
        })
    }

    #[test]
    fn options_are_the_source_settings_options_plus_labels() {
        let source = Schema::new(definition::options());
        let published = definition().published();
        let mut names: Vec<_> = published.fields.keys().cloned().collect();
        names.retain(|name| name != "labels");
        assert!(names.iter().eq(source.published().fields.keys()));
        drasi_plugin_sdk::config::ensure_camel_case(&published).unwrap();
        definition().validate().unwrap();
        let mut nested = base();
        // The shared TableKey accepts only `keyColumns`.
        nested["tableKeys"] = json!([{"table": "items", "key_columns": ["id"]}]);
        assert!(MySqlBootstrapConfig::from_value(&nested).is_err());
        nested["tableKeys"] = json!([{"table": "items", "keyColumns": ["id"], "extra": 1}]);
        assert!(MySqlBootstrapConfig::from_value(&nested).is_err());
    }

    #[test]
    fn flat_configuration_has_no_source_or_stream() {
        let mut labels = base();
        labels["labels"] = json!(["items"]);
        let config = MySqlBootstrapConfig::from_value(&labels).unwrap();
        assert_eq!(config.labels, ["items"]);
        let mut retired = base();
        retired["settings"] = json!({});
        assert!(MySqlBootstrapConfig::from_value(&retired).is_err());
        for field in ["source", "stream", "retention"] {
            let mut foreign = base();
            foreign[field] = json!("x");
            assert!(
                MySqlBootstrapConfig::from_value(&foreign).is_err(),
                "{field} comes from the graph relation or the paired source"
            );
        }
        let schema = definition().published();
        let secret: Vec<_> = schema
            .fields
            .iter()
            .filter(|(_, field)| field.secret)
            .map(|(name, _)| name.to_string())
            .collect();
        assert_eq!(secret, vec!["password", "tlsClientPrivateKeyPem"]);
        definition().details().validate_schema(&schema).unwrap();
    }
}
