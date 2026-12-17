// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Continuous Scheduler configuration, validation and the published schema.
//!
//! Change classes: `maxFiresPerOutput`, `maxSchedules` and `outboxCapacity`
//! change in place (`live`); `defaultTimeZone`, `catchUp`, `missedAfter` and
//! `maxCatchUp` apply from the next start to times that come due afterwards
//! (`runtime`); the labels, `publishStatus` and `carry` shape the output, so
//! changing one recreates the scheduler (`state`). Only the `state` fields are
//! the identity retained state is reused with.

use anyhow::{Context, Result};
use drasi_plugin_sdk::contracts::{BootstrapLabels, ChangeClass, ConfigurationRefusal, StreamId};
use drasi_plugin_sdk::{config::Field, config::Schema, config::ValueType, continuous_model};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{recurrence, schedule::CatchUp};

pub(crate) const DEFAULT_SCHEDULE_LABEL: &str = "Schedule";
pub(crate) const DEFAULT_FIRE_LABEL: &str = "Fire";
pub(crate) const DEFAULT_STATUS_LABEL: &str = "ScheduleStatus";
pub(crate) const DEFAULT_TIME_ZONE: &str = "UTC";
pub(crate) const DEFAULT_MISSED_AFTER: &str = "1m";
const DEFAULT_CATCH_UP: &str = "latest";
const DEFAULT_MAX_CATCH_UP: u32 = 100;
const DEFAULT_MAX_FIRES_PER_OUTPUT: u32 = 1_000;
const DEFAULT_MAX_SCHEDULES: u64 = 1_000_000;
const MAX_CATCH_UP_CEILING: u32 = 10_000;
const MAX_FIRES_CEILING: u32 = 100_000;
const MAX_SCHEDULES_CEILING: u64 = 100_000_000;

/// The properties every fire carries; `carry` cannot name them.
pub(crate) const FIRE_PROPERTIES: [&str; 7] = [
    "scheduleId",
    "scheduledFor",
    "scheduledForLocal",
    "timeZone",
    "firedAt",
    "latenessMs",
    "missed",
];

/// The complete, normalized configuration of one Continuous Scheduler,
/// without the runtime's shared options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SchedulerConfig {
    pub(crate) stream: StreamId,
    #[serde(default = "default_schedule_label")]
    pub(crate) schedule_label: String,
    #[serde(default = "default_fire_label")]
    pub(crate) fire_label: String,
    #[serde(default = "default_status_label")]
    pub(crate) status_label: String,
    #[serde(default = "default_true")]
    pub(crate) publish_status: bool,
    #[serde(default = "default_time_zone")]
    pub(crate) default_time_zone: String,
    #[serde(default = "default_catch_up")]
    pub(crate) catch_up: String,
    #[serde(default = "default_missed_after")]
    pub(crate) missed_after: String,
    #[serde(default = "default_max_catch_up")]
    pub(crate) max_catch_up: u32,
    #[serde(default = "default_max_fires_per_output")]
    pub(crate) max_fires_per_output: u32,
    #[serde(default = "default_max_schedules")]
    pub(crate) max_schedules: u64,
    #[serde(default)]
    pub(crate) carry: Vec<String>,
}

fn default_schedule_label() -> String {
    DEFAULT_SCHEDULE_LABEL.into()
}

fn default_fire_label() -> String {
    DEFAULT_FIRE_LABEL.into()
}

fn default_status_label() -> String {
    DEFAULT_STATUS_LABEL.into()
}

fn default_true() -> bool {
    true
}

fn default_time_zone() -> String {
    DEFAULT_TIME_ZONE.into()
}

fn default_catch_up() -> String {
    DEFAULT_CATCH_UP.into()
}

fn default_missed_after() -> String {
    DEFAULT_MISSED_AFTER.into()
}

fn default_max_catch_up() -> u32 {
    DEFAULT_MAX_CATCH_UP
}

fn default_max_fires_per_output() -> u32 {
    DEFAULT_MAX_FIRES_PER_OUTPUT
}

fn default_max_schedules() -> u64 {
    DEFAULT_MAX_SCHEDULES
}

impl SchedulerConfig {
    /// The scheduler's settings of a configuration, without the shared
    /// runtime options, each rule refused at the setting it checks.
    pub(crate) fn parse(value: &serde_json::Value) -> Result<Self> {
        let mut fields = value
            .as_object()
            .context("invalid scheduler configuration: expected an object")?
            .clone();
        for field in continuous_model::OPTION_FIELDS {
            fields.remove(field);
        }
        let config: Self = serde_json::from_value(serde_json::Value::Object(fields))
            .context("invalid scheduler configuration")?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        for (name, label) in [
            ("scheduleLabel", &self.schedule_label),
            ("fireLabel", &self.fire_label),
            ("statusLabel", &self.status_label),
        ] {
            ConfigurationRefusal::ensure(
                !label.is_empty(),
                name,
                format!("{name} must not be empty"),
            )?;
        }
        ConfigurationRefusal::ensure(
            self.fire_label != self.status_label,
            "statusLabel",
            "statusLabel must differ from fireLabel",
        )?;
        recurrence::zone(&self.default_time_zone).map_err(|error| {
            anyhow::Error::from(ConfigurationRefusal::at(
                "defaultTimeZone",
                format!("defaultTimeZone: {error}"),
            ))
        })?;
        CatchUp::parse(&self.catch_up).map_err(|error| {
            anyhow::Error::from(ConfigurationRefusal::at("catchUp", error.to_string()))
        })?;
        recurrence::parse_duration(&self.missed_after).map_err(|error| {
            anyhow::Error::from(ConfigurationRefusal::at(
                "missedAfter",
                format!("missedAfter: {error}"),
            ))
        })?;
        ConfigurationRefusal::ensure(
            (1..=MAX_CATCH_UP_CEILING).contains(&self.max_catch_up),
            "maxCatchUp",
            format!("maxCatchUp must be between 1 and {MAX_CATCH_UP_CEILING}"),
        )?;
        ConfigurationRefusal::ensure(
            (1..=MAX_FIRES_CEILING).contains(&self.max_fires_per_output),
            "maxFiresPerOutput",
            format!("maxFiresPerOutput must be between 1 and {MAX_FIRES_CEILING}"),
        )?;
        ConfigurationRefusal::ensure(
            (1..=MAX_SCHEDULES_CEILING).contains(&self.max_schedules),
            "maxSchedules",
            format!("maxSchedules must be between 1 and {MAX_SCHEDULES_CEILING}"),
        )?;
        let mut carried = BTreeSet::new();
        for (index, name) in self.carry.iter().enumerate() {
            let at = format!("carry[{index}]");
            ConfigurationRefusal::ensure(
                !name.is_empty(),
                &at,
                "carried property names must not be empty",
            )?;
            ConfigurationRefusal::ensure(
                !FIRE_PROPERTIES.contains(&name.as_str()),
                &at,
                format!("'{name}' is a property every fire carries"),
            )?;
            ConfigurationRefusal::ensure(
                carried.insert(name.as_str()),
                &at,
                format!("'{name}' is carried more than once"),
            )?;
        }
        Ok(())
    }

    /// The default catch-up policy; validated by [`Self::parse`].
    pub(crate) fn catch_up(&self) -> Result<CatchUp> {
        CatchUp::parse(&self.catch_up)
    }

    /// The configuration without the settings an in-place update changes.
    fn without_live(&self) -> Self {
        Self {
            max_fires_per_output: DEFAULT_MAX_FIRES_PER_OUTPUT,
            max_schedules: DEFAULT_MAX_SCHEDULES,
            ..self.clone()
        }
    }
}

/// Whether a configuration change can apply to the running scheduler: only
/// the `live` settings changed.
pub(crate) fn in_place(current: &SchedulerConfig, proposed: &SchedulerConfig) -> bool {
    current.without_live() == proposed.without_live()
}

/// The configuration identity retained state is reused with: the settings
/// that shape the output.
pub(crate) fn identity(config: &SchedulerConfig) -> serde_json::Value {
    serde_json::json!({
        "scheduleLabel": config.schedule_label,
        "fireLabel": config.fire_label,
        "statusLabel": config.status_label,
        "publishStatus": config.publish_status,
        "carry": config.carry,
    })
}

/// The labels the scheduler reads, which a bootstrap asks each producer for:
/// its schedule nodes, and no relations. A label too long for a bootstrap
/// request bounds nothing, so the scheduler then asks for everything.
pub(crate) fn bootstrap_labels(config: &SchedulerConfig) -> Option<BootstrapLabels> {
    BootstrapLabels::new([config.schedule_label.as_str()], Vec::<String>::new()).ok()
}

pub(crate) fn definition() -> Schema {
    Schema::new(
        [
            Field::new(
                "stream",
                ValueType::String,
                true,
                "Nonempty stream identifier for this continuous model's output.",
            )
            .derived(drasi_plugin_sdk::contracts::definition::DerivedSetting::Stream),
            Field::new(
                "scheduleLabel",
                ValueType::String,
                false,
                "Label of the input nodes that are schedules; nodes with other labels are ignored.",
            )
            .default(DEFAULT_SCHEDULE_LABEL),
            Field::new(
                "fireLabel",
                ValueType::String,
                false,
                "Label of the output row each schedule's latest fire is.",
            )
            .default(DEFAULT_FIRE_LABEL),
            Field::new(
                "statusLabel",
                ValueType::String,
                false,
                "Label of each schedule's status row.",
            )
            .default(DEFAULT_STATUS_LABEL),
            Field::new(
                "publishStatus",
                ValueType::Boolean,
                false,
                "Publish a status row for each schedule.",
            )
            .default(true),
            Field::new(
                "defaultTimeZone",
                ValueType::String,
                false,
                "IANA time zone of schedules that name none.",
            )
            .change(ChangeClass::Runtime)
            .default(DEFAULT_TIME_ZONE),
            Field::new(
                "catchUp",
                ValueType::String,
                false,
                "Default policy for times missed by more than missedAfter: latest, all or none.",
            )
            .allowed(
                CatchUp::NAMED
                    .iter()
                    .map(|(name, _)| serde_json::Value::from(*name)),
            )
            .change(ChangeClass::Runtime)
            .default(DEFAULT_CATCH_UP),
            Field::new(
                "missedAfter",
                ValueType::String,
                false,
                "How late a time can fire before it counts as missed: a whole number and s, m, h or d.",
            )
            .change(ChangeClass::Runtime)
            .default(DEFAULT_MISSED_AFTER),
            Field::new(
                "maxCatchUp",
                ValueType::Integer,
                false,
                "Most missed times one schedule fires under catchUp: all.",
            )
            .minimum(1)
            .maximum(u64::from(MAX_CATCH_UP_CEILING))
            .change(ChangeClass::Runtime)
            .default(DEFAULT_MAX_CATCH_UP),
            Field::new(
                "maxFiresPerOutput",
                ValueType::Integer,
                false,
                "Most fires in one output.",
            )
            .minimum(1)
            .maximum(u64::from(MAX_FIRES_CEILING))
            .change(ChangeClass::Live)
            .default(DEFAULT_MAX_FIRES_PER_OUTPUT),
            Field::new(
                "maxSchedules",
                ValueType::Integer,
                false,
                "Schedules the scheduler holds; beyond this, new schedules are invalid.",
            )
            .minimum(1)
            .maximum(MAX_SCHEDULES_CEILING)
            .change(ChangeClass::Live)
            .default(DEFAULT_MAX_SCHEDULES),
            Field::array(
                "carry",
                false,
                "Schedule properties copied to each fire.",
                Field::item(ValueType::String, "The name of a schedule property."),
            )
            .default(serde_json::json!([])),
        ]
        .into_iter()
        // An in-place update may raise output retention.
        .chain(continuous_model::configuration_fields(
            continuous_model::OutputRetention {
                live: true,
                ..Default::default()
            },
        )),
    )
}
