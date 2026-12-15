// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Factory configuration: one flat camelCase object per component.
//!
//! The connection, publication, slot and operational fields are the shared
//! [`PostgresTransactionConfig`], which the bootstrap providers parse too.
//! Each factory adds its mode fields (`stream`, `coordinatedSnapshot`,
//! `persistent`) at the same level.

use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::ConfigurationRefusal;
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType};
use drasi_postgres_common::capture::{
    definition, settings::PostgresTransactionConfig, settings::SlotOwnership,
};
use serde_json::Value;

/// Which of the two factories a configuration belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `drasi.source/postgres-transactions`: whole commits, query-owned progress.
    Transactions,
    /// `drasi.source/postgres-changes`: one envelope per row change.
    Changes,
}

impl Mode {
    fn has_persistent(self) -> bool {
        self == Self::Changes
    }
}

/// A parsed factory configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct PostgresSourceConfig {
    /// The factory the configuration belongs to.
    pub mode: Mode,
    /// The output stream.
    pub stream: String,
    /// `coordinatedSnapshot`: whether a new subscriber starts from a
    /// coordinated snapshot handed over by a paired provider.
    pub coordinated_snapshot: bool,
    /// `persistent` (row mode only; `false` otherwise): whether committed
    /// progress must survive a process restart. See [`Self::recoverable`].
    pub persistent: bool,
    /// The shared connection, publication, slot and operational settings.
    pub settings: PostgresTransactionConfig,
}

const STREAM: &str = "stream";
const COORDINATED: &str = "coordinatedSnapshot";
const PERSISTENT: &str = "persistent";

impl PostgresSourceConfig {
    /// Parses and statically validates `value` for `mode`. Unknown fields,
    /// including another mode's fields, are rejected.
    pub fn from_value(mode: Mode, value: &Value) -> Result<Self> {
        let mut object = value
            .as_object()
            .context("PostgreSQL source configuration must be an object")?
            .clone();
        let stream = match object.remove(STREAM) {
            Some(Value::String(stream)) => stream,
            Some(_) => anyhow::bail!("stream must be a string"),
            None => anyhow::bail!("stream is required"),
        };
        let mut flag = |name: &str, allowed: bool| -> Result<bool> {
            match object.remove(name) {
                None => Ok(false),
                Some(Value::Bool(value)) if allowed => Ok(value),
                Some(Value::Bool(_)) => Err(ConfigurationRefusal::at(
                    name,
                    format!("{name} is not supported by this factory"),
                )
                .into()),
                Some(_) => anyhow::bail!("{name} must be a boolean"),
            }
        };
        let coordinated_snapshot = flag(COORDINATED, true)?;
        let persistent = flag(PERSISTENT, mode.has_persistent())?;
        let settings: PostgresTransactionConfig =
            serde_json::from_value(Value::Object(object)).context("invalid PostgreSQL settings")?;
        let config = Self {
            mode,
            stream,
            coordinated_snapshot,
            persistent,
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
        if self.coordinated_snapshot {
            let refused = |field: &str, message: &str| -> Result<()> {
                Err(ConfigurationRefusal::at(field, message).into())
            };
            if self.settings.slot_ownership != SlotOwnership::Managed {
                refused(
                    "slotOwnership",
                    "coordinatedSnapshot creates and hands over its own slots; it requires managed slot ownership",
                )?;
            }
            if self.settings.start_lsn.is_some() {
                refused(
                    "startLsn",
                    "coordinatedSnapshot starts at its snapshot boundary; remove startLsn",
                )?;
            }
            if self.mode == Mode::Changes && !self.persistent {
                refused(
                    "persistent",
                    "coordinated PostgreSQL row bootstrap requires persistent query storage",
                )?;
            }
        }
        Ok(())
    }

    /// Returns the configuration as the factory accepts it, with defaults
    /// filled.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings cannot be serialized.
    pub fn to_value(&self) -> Result<Value> {
        let Value::Object(mut object) = serde_json::to_value(&self.settings)? else {
            anyhow::bail!("PostgreSQL settings did not serialize as an object");
        };
        object.insert(STREAM.into(), Value::String(self.stream.clone()));
        object.insert(COORDINATED.into(), Value::Bool(self.coordinated_snapshot));
        if self.mode.has_persistent() {
            object.insert(PERSISTENT.into(), Value::Bool(self.persistent));
        }
        Ok(Value::Object(object))
    }

    /// Returns whether committed progress survives a process restart.
    pub fn recoverable(&self) -> bool {
        match self.mode {
            Mode::Transactions => true,
            Mode::Changes => self.persistent || self.coordinated_snapshot,
        }
    }
}

fn string(name: &str, required: bool, description: &str) -> Field {
    Field::new(name, ValueType::String, required, description)
}

/// Returns the published configuration for `mode`: `stream`, every shared settings
/// option (`drasi_postgres_common::capture::definition`) and the mode
/// fields.
pub fn definition(mode: Mode) -> Schema {
    let mut options = vec![string(
        STREAM,
        true,
        "Output stream identifier carried by every emitted change.",
    )
    .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream)];
    options.extend(definition::options());
    options.push(
        Field::new(COORDINATED, ValueType::Boolean, false, "Start from a coordinated snapshot taken by the paired bootstrap provider, which creates and hands over a managed slot.")
            .default(false),
    );
    if mode.has_persistent() {
        options.push(
            Field::new(
                PERSISTENT,
                ValueType::Boolean,
                false,
                "Committed changes survive a process restart: the progress binding must be durable, which the graph checks when wiring.",
            )
            .default(false),
        );
    }
    Schema::new(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Value {
        json!({
            "stream": "changes",
            "database": "app",
            "user": "drasi",
            "publication": "pub"
        })
    }

    #[test]
    fn round_trips_with_defaults_and_rejects_foreign_fields() {
        for mode in [Mode::Transactions, Mode::Changes] {
            let config = PostgresSourceConfig::from_value(mode, &base()).unwrap();
            let value = config.to_value().unwrap();
            definition(mode).published().validate(&value).unwrap();
            assert_eq!(
                PostgresSourceConfig::from_value(mode, &value).unwrap(),
                config
            );
            let mut unknown = base();
            unknown["autoCreateSlot"] = json!(true);
            assert!(PostgresSourceConfig::from_value(mode, &unknown).is_err());
        }
        let mut persistent = base();
        persistent["persistent"] = json!(true);
        assert!(PostgresSourceConfig::from_value(Mode::Transactions, &persistent).is_err());
    }

    #[test]
    fn coordinated_snapshot_requires_managed_slots_and_no_start_lsn() {
        let mut value = base();
        value["coordinatedSnapshot"] = json!(true);
        PostgresSourceConfig::from_value(Mode::Transactions, &value).unwrap();
        let mut external = value.clone();
        external["slotOwnership"] = json!("external");
        external["slotName"] = json!("ops");
        assert!(PostgresSourceConfig::from_value(Mode::Transactions, &external).is_err());
        let mut start = value.clone();
        start["startLsn"] = json!("0/16B3748");
        assert!(PostgresSourceConfig::from_value(Mode::Transactions, &start).is_err());
        assert!(
            PostgresSourceConfig::from_value(Mode::Changes, &value).is_err(),
            "coordinated rows need persistent storage"
        );
        value["persistent"] = json!(true);
        PostgresSourceConfig::from_value(Mode::Changes, &value).unwrap();
    }

    #[test]
    fn password_and_client_key_are_top_level_secrets() {
        let schema = definition(Mode::Transactions).published();
        assert!(schema.fields["password"].secret);
        assert!(schema.fields["tlsClientPrivateKeyPem"].secret);
        assert!(schema.fields.values().filter(|field| field.secret).count() == 2);
    }
}
