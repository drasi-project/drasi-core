// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The profiler reaction's configuration.

use anyhow::Result;
use drasi_plugin_sdk::contracts::PermanentFailurePolicy;
use serde::{Deserialize, Serialize};

fn window_size() -> usize {
    1000
}

fn report_interval_ms() -> u64 {
    60_000
}

pub(crate) fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::contracts::ChangeClass::Runtime;
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    // The samples live in memory only, and the reaction takes no update in
    // place: a change rebuilds it.
    Schema::new([
        Field::new(
            "windowSize",
            Integer,
            false,
            "Maximum number of profiling samples retained for percentile reports.",
        )
        .default(window_size())
        .minimum(1)
        .change(Runtime),
        Field::new(
            "reportIntervalMs",
            Integer,
            false,
            "Positive interval between profiling reports, in milliseconds.",
        )
        .default(report_interval_ms())
        .minimum(1)
        .change(Runtime),
        Field::on_permanent_failure(),
    ])
}

/// A profiler reaction's configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProfilerReactionConfig {
    /// Number of samples the statistics cover (`windowSize`).
    #[serde(default = "window_size")]
    pub window_size: usize,
    /// Milliseconds between reports (`reportIntervalMs`); positive.
    #[serde(default = "report_interval_ms")]
    pub report_interval_ms: u64,
    /// What the graph does with an input that failed permanently.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
}

impl Default for ProfilerReactionConfig {
    fn default() -> Self {
        Self {
            window_size: window_size(),
            report_interval_ms: report_interval_ms(),
            on_permanent_failure: PermanentFailurePolicy::default(),
        }
    }
}

impl ProfilerReactionConfig {
    /// Parses and validates a configuration object.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown key, a wrong type, or a zero
    /// `windowSize` or `reportIntervalMs`.
    pub fn parse(value: serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        use drasi_plugin_sdk::contracts::ConfigurationRefusal;
        ConfigurationRefusal::ensure(
            config.window_size > 0,
            "windowSize",
            "windowSize must be positive",
        )?;
        ConfigurationRefusal::ensure(
            config.report_interval_ms > 0,
            "reportIntervalMs",
            "reportIntervalMs must be positive",
        )?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::ProfilerReactionConfig;
    use serde_json::json;

    #[test]
    fn report_interval_is_in_milliseconds() {
        let config = ProfilerReactionConfig::parse(json!({"reportIntervalMs": 250})).unwrap();
        assert_eq!(config.report_interval_ms, 250);
        assert_eq!(ProfilerReactionConfig::default().report_interval_ms, 60_000);
        assert!(ProfilerReactionConfig::parse(json!({"reportIntervalSecs": 1})).is_err());
        assert!(ProfilerReactionConfig::parse(json!({"reportIntervalMs": 0})).is_err());
    }
}
