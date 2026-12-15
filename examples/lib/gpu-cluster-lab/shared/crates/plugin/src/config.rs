// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Configuration and its published definition.

use anyhow::{Context, Result};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use drasi_plugin_sdk::contracts::definition::DerivedSetting;
use drasi_plugin_sdk::contracts::StreamId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The complete configuration of `gpu-lab.continuous-model/telemetry-simulator`. A graph
/// definition writes none of it: DrasiLib derives both settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TelemetrySimulatorContinuousModelConfig {
    /// The stream of the simulator's own volatile output.
    pub stream: StreamId,
    /// Whether the graph gives the simulator its inputs' current rows before
    /// their changes.
    #[serde(default)]
    pub bootstrap: bool,
}

impl TelemetrySimulatorContinuousModelConfig {
    /// The published field definition.
    pub(crate) fn definition() -> Schema {
        Schema::new([
            Field::new(
                "stream",
                ValueType::String,
                true,
                "Nonempty stream identifier for this continuous model's own volatile output.",
            )
            .derived(DerivedSetting::Stream),
            Field::new(
                "bootstrap",
                ValueType::Boolean,
                false,
                "Start from the current rows of the connected inputs, then follow their changes.",
            )
            .default(false)
            .derived(DerivedSetting::Bootstrap),
        ])
    }

    /// Parses and validates a configuration.
    ///
    /// # Errors
    ///
    /// Returns an error naming the setting the published definition refuses.
    pub(crate) fn parse(value: Value) -> Result<Self> {
        Self::definition().details().validate(&value)?;
        serde_json::from_value(value).context("invalid telemetry simulator configuration")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_derived_settings_parse_and_anything_else_is_refused() -> Result<()> {
        let config = TelemetrySimulatorContinuousModelConfig::parse(
            json!({"stream": "simulator/out", "bootstrap": true}),
        )?;
        assert_eq!(config.stream.as_str(), "simulator/out");
        assert!(config.bootstrap);
        let config =
            TelemetrySimulatorContinuousModelConfig::parse(json!({"stream": "simulator/out"}))?;
        assert!(!config.bootstrap);
        assert!(TelemetrySimulatorContinuousModelConfig::parse(json!({})).is_err());
        assert!(TelemetrySimulatorContinuousModelConfig::parse(json!({"stream": ""})).is_err());
        assert!(TelemetrySimulatorContinuousModelConfig::parse(
            json!({"stream": "simulator/out", "intervalMs": 25})
        )
        .is_err());
        Ok(())
    }
}
