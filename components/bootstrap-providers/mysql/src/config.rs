// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standalone snapshot's configuration: one flat camelCase object of
//! the options a snapshot takes from the MySQL source
//! (`drasi_mysql_common::capture::definition::snapshot_options`), parsed
//! with the source's [`MySqlSourceSettings`], plus `labels`. The source's
//! replication, start, transaction and reconnect options are refused. The
//! served source (whose element identities the snapshot uses) and its stream
//! come from the graph relation, not from this configuration. The
//! coordinated providers take no configuration: the paired source's
//! coordinator uses the source's own settings.

use anyhow::{Context, Result};
use drasi_mysql_common::capture::{definition, MySqlConfig, MySqlOutput, MySqlSourceSettings};
use drasi_plugin_sdk::contracts::{ComponentId, ConfigurationRefusal, RefusesSetting};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
use serde_json::{json, Value};

/// A parsed standalone snapshot configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct MySqlBootstrapConfig {
    /// Upper bound on the tables loaded, within `settings.tables`; empty
    /// loads the whole allowlist. A query's labels narrow it further.
    pub labels: Vec<String>,
    /// The source's flat settings; the options a snapshot does not take keep
    /// their defaults.
    pub settings: MySqlSourceSettings,
}

impl MySqlBootstrapConfig {
    /// Parses and validates `value` against the published [`definition`].
    /// A key the definition does not publish, such as the source's
    /// `startFrom`, is refused at that key, and each refusal of a rule names
    /// its setting.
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
        let published = definition().published();
        for key in object.keys() {
            ConfigurationRefusal::ensure(
                published.fields.contains_key(key),
                key.as_str(),
                "is not a setting of a standalone MySQL snapshot",
            )?;
        }
        published.validate(value)?;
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
        Ok(Self { labels, settings })
    }

    /// Returns the engine configuration for the served `source`.
    pub fn engine_config(&self, source: &ComponentId) -> Result<MySqlConfig> {
        let config = self
            .settings
            .engine_config(source, MySqlOutput::Changes, None)?;
        config.validate()?;
        Ok(config)
    }
}

/// Returns the published standalone configuration: `labels` beside the
/// options a snapshot takes from the source
/// (`drasi_mysql_common::capture::definition::snapshot_options`).
pub fn definition() -> Schema {
    let mut options = definition::snapshot_options();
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
    fn options_are_the_snapshot_options_as_the_source_publishes_them_plus_labels() {
        let source = Schema::new(definition::options()).published();
        let published = definition().published();
        for (name, field) in &published.fields {
            if name != "labels" {
                assert_eq!(Some(field), source.fields.get(name), "{name}");
            }
        }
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
    fn source_only_settings_are_refused_where_they_are_written() {
        for (key, value) in [
            ("startFrom", json!("end")),
            ("startGtidSet", json!("x")),
            ("serverId", json!(7)),
            ("heartbeatIntervalMs", json!(1000)),
            ("snapshotLockTimeoutMs", json!(1000)),
            ("maxTransactionChanges", json!(10)),
            ("reconnectBudgetMs", json!(0)),
        ] {
            let mut configuration = base();
            configuration[key] = value;
            let error = MySqlBootstrapConfig::from_value(&configuration).expect_err(key);
            assert_eq!(
                ConfigurationRefusal::of(&error).and_then(|refusal| refusal.field.as_deref()),
                Some(key),
                "{error:#}"
            );
        }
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
