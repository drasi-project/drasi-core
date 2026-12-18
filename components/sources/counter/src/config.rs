// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The counter source's configuration.

use drasi_plugin_sdk::contracts::{ConfigurationRefusal, StreamId};
use serde::{Deserialize, Serialize};

/// Upper bound on `intervalMs` (one day), a fixed limit so that `declare`
/// and `create` never read the clock.
pub(crate) const MAX_INTERVAL_MS: u64 = 86_400_000;

fn count_default() -> u64 {
    10
}
fn step_default() -> i64 {
    1
}

/// The published configuration. `count`, `start` and `step` define the
/// changes the source emits, so they are `state`: subscribers built on other
/// values no longer match. `paused` only decides how a new activation
/// starts (`runtime`), and `intervalMs` is applied in place (`live`).
pub(crate) fn definition() -> drasi_plugin_sdk::config::Schema {
    use drasi_plugin_sdk::contracts::ChangeClass::{Live, Runtime};
    use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType::*};
    Schema::new([
        Field::new("stream", String, true, "Nonempty output stream identifier.").derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream),
        Field::new("count", Integer, false, "Number of events; zero produces no events. The complete start/step range must fit signed 64-bit integers.").default(count_default()).minimum(0).maximum(u64::MAX),
        Field::new("start", Integer, false, "First counter value.").default(0).minimum(i64::MIN).maximum(i64::MAX as u64),
        Field::new("step", Integer, false, "Signed increment for each event.").default(step_default()).minimum(i64::MIN).maximum(i64::MAX as u64),
        Field::new("intervalMs", Integer, false, "Delay between events in milliseconds, at most one day (86400000); zero emits without a timer.").default(0).minimum(0).maximum(MAX_INTERVAL_MS).change(Live),
        Field::new("paused", Boolean, false, "Start paused until the component receives a resume command.").default(false).change(Runtime),
    ])
}

/// The parsed configuration; [`definition`] publishes its schema.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CounterSourceConfig {
    pub(crate) stream: StreamId,
    #[serde(default = "count_default")]
    pub(crate) count: u64,
    #[serde(default)]
    pub(crate) start: i64,
    #[serde(default = "step_default")]
    pub(crate) step: i64,
    #[serde(default)]
    pub(crate) interval_ms: u64,
    #[serde(default)]
    pub(crate) paused: bool,
}

impl CounterSourceConfig {
    /// Parses and validates a configuration: the rules `declare` and
    /// `create` share.
    pub(crate) fn parse(value: serde_json::Value) -> anyhow::Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        let last = i128::from(configuration.start)
            + i128::from(configuration.step) * i128::from(configuration.count.saturating_sub(1));
        ConfigurationRefusal::ensure(
            (i128::from(i64::MIN)..=i128::from(i64::MAX)).contains(&last),
            "count",
            "the counter range from start by step overflows i64",
        )?;
        ConfigurationRefusal::ensure(
            configuration.interval_ms <= MAX_INTERVAL_MS,
            "intervalMs",
            format!("counter intervalMs must be at most {MAX_INTERVAL_MS}"),
        )?;
        Ok(configuration)
    }
}
