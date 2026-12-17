// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Factory configuration: one flat camelCase object per component.
//!
//! The connection, selection, start and operational fields are the shared
//! [`MySqlSourceSettings`], which the MySQL bootstrap providers parse
//! too. Each factory adds its mode fields (`stream`, and where it applies
//! `retention`) at the same level.

use anyhow::{Context, Result};
use drasi_mysql_common::capture::{
    definition, settings::*, MySqlConfig, MySqlOutput, MySqlRetention, MySqlSourceSettings,
};
use drasi_plugin_sdk::contracts::{ComponentId, ConfigurationRefusal};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
use serde_json::{json, Value};

/// Which of the four factories a configuration belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `drasi.source/mysql-changes`: untracked row changes.
    Changes,
    /// `drasi.source/mysql-untracked-transactions`: untracked whole transactions.
    UntrackedTransactions,
    /// `drasi.source/mysql-transactions`: whole transactions, query-owned progress.
    Transactions,
    /// `drasi.source/mysql-positional-changes`: untracked rows keyed by `@N` offsets.
    PositionalChanges,
}

/// Every mode, in factory registration order.
pub const MODES: [Mode; 4] = [
    Mode::Changes,
    Mode::UntrackedTransactions,
    Mode::Transactions,
    Mode::PositionalChanges,
];

impl Mode {
    /// Returns the factory kind.
    pub fn implementation(self) -> &'static str {
        match self {
            Self::Changes => crate::MYSQL_CHANGES_KIND,
            Self::UntrackedTransactions => crate::MYSQL_UNTRACKED_TRANSACTIONS_KIND,
            Self::Transactions => crate::MYSQL_TRANSACTIONS_KIND,
            Self::PositionalChanges => crate::MYSQL_POSITIONAL_CHANGES_KIND,
        }
    }
    /// Returns the output port format.
    pub fn output(self) -> MySqlOutput {
        match self {
            Self::UntrackedTransactions | Self::Transactions => MySqlOutput::Transactions,
            Self::Changes | Self::PositionalChanges => MySqlOutput::Changes,
        }
    }
    /// Returns whether committed progress (and replay retention) applies.
    pub fn tracked(self) -> bool {
        self == Self::Transactions
    }
    /// Returns whether rows use positional (`@N`) properties.
    pub fn positional(self) -> bool {
        self == Self::PositionalChanges
    }
    /// Returns whether `startFrom: snapshot` (a paired coordinated bootstrap)
    /// applies.
    pub fn allows_snapshot(self) -> bool {
        self == Self::Transactions
    }
    /// Returns whether the mode requires a fixed initial position (`position`
    /// or `snapshot`) because subscribers replay whole transactions from it.
    pub fn requires_fixed_start(self) -> bool {
        self == Self::Transactions
    }
}

/// A parsed factory configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct MySqlSourceConfig {
    /// The factory the configuration belongs to.
    pub mode: Mode,
    /// The output stream.
    pub stream: String,
    /// Upstream history retention; tracked modes only.
    pub retention: MySqlRetention,
    /// The shared connection, selection, start and operational settings.
    pub settings: MySqlSourceSettings,
}

const STREAM: &str = "stream";
const RETENTION: &str = "retention";

/// A placeholder identity for static validation; the real component ID only
/// changes the derived `serverId`.
fn validation_id() -> Result<ComponentId> {
    Ok(ComponentId::try_new(
        "00000000-0000-4000-8000-000000000000",
    )?)
}

impl MySqlSourceConfig {
    /// Parses and statically validates `value` for `mode`. Unknown fields,
    /// including another mode's fields, are rejected.
    pub fn from_value(mode: Mode, value: &Value) -> Result<Self> {
        let mut object = value
            .as_object()
            .context("MySQL source configuration must be an object")?
            .clone();
        let stream = match object.remove(STREAM) {
            Some(Value::String(stream)) => stream,
            Some(_) => anyhow::bail!("stream must be a string"),
            None => anyhow::bail!("stream is required"),
        };
        let retention = match object.remove(RETENTION) {
            None => MySqlRetention::Server,
            Some(_) if !mode.tracked() => {
                anyhow::bail!("retention is not supported by this untracked factory")
            }
            Some(value) => retention_from(&value)?,
        };
        let settings: MySqlSourceSettings =
            serde_json::from_value(Value::Object(object)).context("invalid MySQL settings")?;
        let config = Self {
            mode,
            stream,
            retention,
            settings,
        };
        config.validate()?;
        Ok(config)
    }

    /// Validates the configuration statically: no I/O and no owner identity.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting.
    pub fn validate(&self) -> Result<()> {
        drasi_plugin_sdk::contracts::StreamId::try_new(self.stream.clone())?;
        self.settings.validate_static()?;
        let start = self.settings.start_from;
        if start == StartFrom::Snapshot && !self.mode.allows_snapshot() {
            return Err(ConfigurationRefusal::at(
                "startFrom",
                "startFrom snapshot needs a paired coordinated bootstrap provider, which this factory does not support",
            )
            .into());
        }
        if self.mode.requires_fixed_start()
            && !matches!(start, StartFrom::Position | StartFrom::Snapshot)
        {
            return Err(ConfigurationRefusal::at(
                "startFrom",
                "whole-transaction replay requires startFrom position or snapshot",
            )
            .into());
        }
        if self.mode.positional() && self.settings.table_keys.is_empty() {
            return Err(ConfigurationRefusal::at(
                "tableKeys",
                "positional MySQL requires explicit @N tableKeys",
            )
            .into());
        }
        self.engine_config(&validation_id()?)?.validate()
    }

    /// Returns the engine configuration for component `id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings do not form a valid engine
    /// configuration.
    pub fn engine_config(&self, id: &ComponentId) -> Result<MySqlConfig> {
        self.settings.engine_config(
            id,
            self.mode.output(),
            self.mode.tracked().then_some(self.retention),
        )
    }

    /// Returns the configuration as the factory accepts it, with defaults
    /// filled.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings cannot be serialized.
    pub fn to_value(&self) -> Result<Value> {
        let Value::Object(mut object) = serde_json::to_value(&self.settings)? else {
            anyhow::bail!("MySQL settings did not serialize as an object");
        };
        object.insert(STREAM.into(), Value::String(self.stream.clone()));
        if self.mode.tracked() {
            object.insert(RETENTION.into(), json!(retention_name(self.retention)));
        }
        Ok(Value::Object(object))
    }
}

/// Returns the camelCase name of a retention mode.
pub fn retention_name(retention: MySqlRetention) -> &'static str {
    match retention {
        MySqlRetention::Server => "server",
        MySqlRetention::UntilProcessed => "untilProcessed",
    }
}

/// Parses a camelCase retention name.
///
/// # Errors
///
/// Returns an error for a value that names no retention mode.
pub fn retention_from(value: &Value) -> Result<MySqlRetention> {
    match value.as_str() {
        Some("server") => Ok(MySqlRetention::Server),
        Some("untilProcessed") => Ok(MySqlRetention::UntilProcessed),
        _ => anyhow::bail!("retention must be \"server\" or \"untilProcessed\""),
    }
}

fn string(name: &str, required: bool, description: &str) -> Field {
    Field::new(name, ValueType::String, required, description)
}

/// Returns the published configuration for `mode`: `stream`, every shared settings
/// option (`drasi_mysql_common::capture::definition`) and the mode fields.
pub fn definition(mode: Mode) -> Schema {
    let mut options = vec![string(
        STREAM,
        true,
        "Output stream identifier carried by every emitted change.",
    )
    .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream)];
    // Without a cursor, the start fields only choose where the next
    // activation starts.
    options.extend(definition::options().into_iter().map(|field| {
        if !mode.tracked() && definition::START_FIELDS.contains(&field.name()) {
            field.change(drasi_plugin_sdk::contracts::ChangeClass::Runtime)
        } else {
            field
        }
    }));
    if mode.tracked() {
        options.push(
            string(RETENTION, false, "server: resume only while the server retains the history (a gap fails). untilProcessed: requires automatic binlog expiry disabled; never purges logs itself.")
                .default("server")
                .allowed([json!("server"), json!("untilProcessed")]),
        );
    }
    Schema::new(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn base(mode: Mode) -> Value {
        let mut value = json!({"stream": "changes", "database": "app", "user": "drasi"});
        if mode.requires_fixed_start() {
            value["startFrom"] = json!("position");
            value["startBinlogFile"] = json!("binlog.000001");
            value["startBinlogPosition"] = json!(4);
        }
        if mode.positional() {
            value["tables"] = json!(["items"]);
            value["tableKeys"] = json!([{"table": "items", "keyColumns": ["@0"]}]);
        }
        value
    }

    #[test]
    fn every_mode_round_trips_with_defaults_and_rejects_foreign_fields() {
        for mode in MODES {
            let config = MySqlSourceConfig::from_value(mode, &base(mode)).unwrap();
            let value = config.to_value().unwrap();
            definition(mode).published().validate(&value).unwrap();
            definition(mode).details().validate(&value).unwrap();
            assert_eq!(MySqlSourceConfig::from_value(mode, &value).unwrap(), config);
            for (field, foreign) in [
                ("settings", json!({})),
                ("autoCreateSlot", json!(true)),
                ("ssl_mode", json!("disabled")),
                ("persistent", json!(true)),
            ] {
                let mut unknown = base(mode);
                unknown[field] = foreign;
                assert!(
                    MySqlSourceConfig::from_value(mode, &unknown).is_err(),
                    "{mode:?} {field}"
                );
            }
            let mut retention = base(mode);
            retention["retention"] = json!("untilProcessed");
            assert_eq!(
                MySqlSourceConfig::from_value(mode, &retention).is_ok(),
                mode.tracked(),
                "{mode:?} retention"
            );
        }
    }

    #[test]
    fn published_defaults_equal_serde_defaults() {
        let parsed: MySqlSourceSettings =
            serde_json::from_value(json!({"database": "app", "user": "drasi"})).unwrap();
        let serialized = serde_json::to_value(&parsed).unwrap();
        for (name, field) in definition(Mode::Transactions).details().fields {
            if let Some(default) = field.default {
                let actual = match name.as_ref() {
                    RETENTION => json!("server"),
                    other => serialized[other].clone(),
                };
                assert_eq!(actual, default, "{name}");
            }
        }
    }

    #[test]
    fn start_rules_follow_the_factory() {
        let mut snapshot = base(Mode::Changes);
        snapshot["startFrom"] = json!("snapshot");
        assert!(MySqlSourceConfig::from_value(Mode::Changes, &snapshot).is_err());
        assert!(MySqlSourceConfig::from_value(Mode::PositionalChanges, &{
            let mut value = base(Mode::PositionalChanges);
            value["startFrom"] = json!("snapshot");
            value
        })
        .is_err());
        let mut transactions = base(Mode::Transactions);
        transactions["startFrom"] = json!("end");
        transactions
            .as_object_mut()
            .unwrap()
            .remove("startBinlogFile");
        transactions
            .as_object_mut()
            .unwrap()
            .remove("startBinlogPosition");
        assert!(MySqlSourceConfig::from_value(Mode::Transactions, &transactions).is_err());
        transactions["startFrom"] = json!("snapshot");
        MySqlSourceConfig::from_value(Mode::Transactions, &transactions).unwrap();
        let mut positional = base(Mode::PositionalChanges);
        positional["tableKeys"] = json!([]);
        assert!(MySqlSourceConfig::from_value(Mode::PositionalChanges, &positional).is_err());
    }

    #[test]
    fn only_the_password_and_client_key_are_secret() {
        for mode in MODES {
            let schema = definition(mode).published();
            let secret: Vec<_> = schema
                .fields
                .iter()
                .filter(|(_, field)| field.secret)
                .map(|(name, _)| name.to_string())
                .collect();
            assert_eq!(secret, vec!["password", "tlsClientPrivateKeyPem"]);
        }
    }
}
