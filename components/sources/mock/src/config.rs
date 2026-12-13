// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The mock source's configuration, its published declaration and its
//! update assessment.

use drasi_plugin_sdk::contracts::{
    ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan, StreamId,
};
use drasi_plugin_sdk::{config::Schema, lifecycle::Assessment, wire::UpdateRequest};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Default `intervalMs`.
pub const DEFAULT_INTERVAL_MS: u64 = 5_000;
/// Upper bound on `intervalMs` (one day).
pub const MAX_INTERVAL_MS: u64 = 86_400_000;
/// Default `dataType.sensorCount`.
pub const DEFAULT_SENSOR_COUNT: u32 = 5;
/// Upper bound on `dataType.sensorCount`.
pub const MAX_SENSOR_COUNT: u32 = 100_000;

fn default_interval_ms() -> u64 {
    DEFAULT_INTERVAL_MS
}

fn default_sensor_count() -> u32 {
    DEFAULT_SENSOR_COUNT
}

/// The synthetic data a mock source generates, selected by `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum DataType {
    /// Inserts `Counter` nodes `counter_1`, `counter_2`, ... with the tick
    /// number as `value`. (Every variant is a struct variant so that
    /// unknown keys are refused.)
    Counter {},
    /// Inserts each `SensorReading` node `sensor_<n>` once, then updates it
    /// with new readings; with `mesh`, also maintains `CONNECTED_TO`
    /// relations between the sensors.
    #[serde(rename_all = "camelCase")]
    SensorReading {
        /// Number of distinct sensors, `1..=MAX_SENSOR_COUNT`.
        #[serde(default = "default_sensor_count")]
        sensor_count: u32,
        /// Whether to emit the `CONNECTED_TO` sensor mesh.
        #[serde(default)]
        mesh: bool,
    },
    /// Inserts `Generic` nodes `generic_1`, `generic_2`, ... with a random
    /// integer `value` and a fixed `message`.
    Generic {},
}

impl Default for DataType {
    fn default() -> Self {
        DataType::Generic {}
    }
}

impl fmt::Display for DataType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DataType::Counter {} => "counter",
            DataType::SensorReading { .. } => "sensorReading",
            DataType::Generic {} => "generic",
        })
    }
}

/// A mock source's configuration (configuration version 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MockSourceConfig {
    /// The output stream of the `out` port.
    pub stream: StreamId,
    /// What to generate; defaults to `generic`.
    #[serde(default)]
    pub data_type: DataType,
    /// Milliseconds between generation ticks, `1..=MAX_INTERVAL_MS`.
    #[serde(default = "default_interval_ms")]
    pub interval_ms: u64,
}

impl MockSourceConfig {
    /// Parses and validates a configuration object.
    pub fn parse(value: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        configuration.validate()?;
        Ok(configuration)
    }

    /// Checks the ranges the published schema cannot express for nested
    /// fields, and the interval range.
    pub fn validate(&self) -> anyhow::Result<()> {
        use drasi_plugin_sdk::contracts::ConfigurationRefusal;
        ConfigurationRefusal::ensure(
            (1..=MAX_INTERVAL_MS).contains(&self.interval_ms),
            "intervalMs",
            format!("mock intervalMs must be between 1 and {MAX_INTERVAL_MS}"),
        )?;
        if let DataType::SensorReading { sensor_count, .. } = self.data_type {
            ConfigurationRefusal::ensure(
                (1..=MAX_SENSOR_COUNT).contains(&sensor_count),
                "dataType.sensorCount",
                format!("mock dataType.sensorCount must be between 1 and {MAX_SENSOR_COUNT}"),
            )?;
        }
        Ok(())
    }
}

/// The one declaration behind the factory's schema and field details.
/// `dataType` decides the changes the source emits, so it is `state`;
/// `intervalMs` is applied in place (`live`).
pub(crate) fn definition() -> Schema {
    use drasi_plugin_sdk::{config::Field, config::ValueType::*};
    Schema::new([
        Field::new(
            "stream",
            String,
            true,
            "Nonempty output stream identifier of the out port.",
        )
        .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream),
        Field::new(
            "dataType",
            Object,
            false,
            "What to generate, selected by `type`: `counter` (Counter nodes), `generic` (Generic \
             nodes with a random value) or `sensorReading` (SensorReading nodes inserted once and \
             then updated; optional `sensorCount`, 1 to 100000, default 5, and `mesh`, default \
             false, which adds CONNECTED_TO relations between the sensors).",
        )
        .default(serde_json::json!({"type": "generic"})),
        Field::new(
            "intervalMs",
            Integer,
            false,
            "Milliseconds between generation ticks. Changes apply in place.",
        )
        .default(DEFAULT_INTERVAL_MS)
        .minimum(1)
        .maximum(MAX_INTERVAL_MS)
        .change(drasi_plugin_sdk::contracts::ChangeClass::Live),
    ])
}

/// Assesses an update without side effects: `intervalMs` applies in place
/// with the generated data preserved; any other change needs a new
/// component.
pub(crate) fn assess(request: &UpdateRequest) -> anyhow::Result<Assessment> {
    anyhow::ensure!(
        request.current.id == request.proposed.id
            && request.current.implementation == request.proposed.implementation
            && request.current.configuration_version == request.proposed.configuration_version,
        "mock updates cannot change identity, implementation or configuration version"
    );
    let mut current = MockSourceConfig::parse(request.current.configuration.clone())?;
    let proposed = MockSourceConfig::parse(request.proposed.configuration.clone())?;
    current.interval_ms = proposed.interval_ms;
    if current != proposed {
        return Ok(Assessment::unsupported(
            "mock live updates support intervalMs only; other changes require a new component",
        ));
    }
    Ok(Assessment::from(in_place()))
}

pub(crate) fn in_place() -> ComponentUpdatePlan {
    ComponentUpdatePlan {
        mode: ComponentUpdateMode::InPlace,
        data: ComponentUpdateData::Preserve,
    }
}
