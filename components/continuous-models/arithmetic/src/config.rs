// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Arithmetic's configuration.

use drasi_plugin_sdk::contracts::{ConfigurationRefusal, StreamId};
use serde::{Deserialize, Serialize};

fn value_field() -> String {
    "value".into()
}
fn counter_field() -> String {
    "batch_count".into()
}
fn one() -> i64 {
    1
}

pub(crate) fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    Schema::new([
        Field::new("stream", String, true, "Nonempty output stream identifier.")
            .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream),
        Field::new(
            "field",
            String,
            false,
            "Nonempty integer property to transform; must differ from counterProperty.",
        )
        .default(value_field()),
        Field::new(
            "add",
            Integer,
            false,
            "Signed amount added before multiplying; processing rejects arithmetic overflow.",
        )
        .default(0)
        .minimum(i64::MIN)
        .maximum(i64::MAX as u64),
        Field::new(
            "multiply",
            Integer,
            false,
            "Signed multiplier applied after addition; processing rejects arithmetic overflow.",
        )
        .default(one())
        .minimum(i64::MIN)
        .maximum(i64::MAX as u64),
        Field::new(
            "counterProperty",
            String,
            false,
            "Nonempty output property for the batch count; must differ from field.",
        )
        .default(counter_field()),
    ])
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ArithmeticConfig {
    pub(crate) stream: StreamId,
    #[serde(default = "value_field")]
    pub(crate) field: String,
    #[serde(default)]
    pub(crate) add: i64,
    #[serde(default = "one")]
    pub(crate) multiply: i64,
    #[serde(default = "counter_field")]
    pub(crate) counter_property: String,
}

impl ArithmeticConfig {
    /// The configuration, with the rule the schema cannot express: `field`
    /// and `counterProperty` are nonempty and distinct.
    pub(crate) fn parse(configuration: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(configuration)?;
        let message = "arithmetic fields must be nonempty and distinct";
        ConfigurationRefusal::ensure(!configuration.field.is_empty(), "field", message)?;
        ConfigurationRefusal::ensure(
            !configuration.counter_property.is_empty()
                && configuration.field != configuration.counter_property,
            "counterProperty",
            message,
        )?;
        Ok(configuration)
    }
}
