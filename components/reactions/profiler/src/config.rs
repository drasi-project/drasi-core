// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The profiler reaction's configuration.

use anyhow::{ensure, Result};
use drasi_plugin_sdk::contracts::PermanentFailurePolicy;
use serde::{Deserialize, Serialize};

fn window_size() -> usize {
    1000
}

fn report_interval_secs() -> u64 {
    60
}

pub(crate) fn configuration_definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    Schema::new([
        Field::new(
            "windowSize",
            Integer,
            false,
            "Maximum number of profiling samples retained for percentile reports.",
        )
        .default(window_size())
        .minimum(1),
        Field::new(
            "reportIntervalSecs",
            Integer,
            false,
            "Positive interval between profiling reports.",
        )
        .default(report_interval_secs())
        .minimum(1),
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
    /// Seconds between reports (`reportIntervalSecs`); positive.
    #[serde(default = "report_interval_secs")]
    pub report_interval_secs: u64,
    /// What the graph does with an input that failed permanently.
    #[serde(default)]
    pub on_permanent_failure: PermanentFailurePolicy,
}

impl Default for ProfilerReactionConfig {
    fn default() -> Self {
        Self {
            window_size: window_size(),
            report_interval_secs: report_interval_secs(),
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
    /// `windowSize` or `reportIntervalSecs`.
    pub fn parse(value: serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value)?;
        ensure!(config.window_size > 0, "windowSize must be positive");
        ensure!(
            config.report_interval_secs > 0,
            "reportIntervalSecs must be positive"
        );
        Ok(config)
    }
}
