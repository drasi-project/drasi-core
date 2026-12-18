// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Schedules as `Schedule` nodes describe them.
//!
//! A schedule has exactly one of `cron`, `at` and `after`, and optionally
//! `timeZone`, `startAt` and `endAt` (cron only), `catchUp`, `jitter` and
//! `enabled`. Other properties are ignored, except those the configuration
//! copies to each fire. A schedule that cannot be read is invalid: it gets a
//! status with the error and never fires, and the scheduler keeps running.

use anyhow::{anyhow, Result};
use chrono::{Datelike, Timelike};
use drasi_plugin_sdk::types::models::{Element, ElementPropertyMap, ElementValue};
use serde::{Deserialize, Serialize};

use crate::recurrence::{self, CronPattern, Moment, Recurrence, HORIZON_MS};

/// Which missed times fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CatchUp {
    /// Only the latest missed time fires, once.
    #[default]
    Latest,
    /// Each missed time fires, oldest first, up to the latest `maxCatchUp`.
    All,
    /// No missed time fires.
    None,
}

impl CatchUp {
    /// Each policy by name: the one declaration parsing and the published
    /// schema share.
    pub(crate) const NAMED: [(&'static str, Self); 3] = [
        ("latest", Self::Latest),
        ("all", Self::All),
        ("none", Self::None),
    ];

    pub(crate) fn parse(text: &str) -> Result<Self> {
        Self::NAMED
            .iter()
            .find(|(name, _)| *name == text)
            .map(|(_, policy)| *policy)
            .ok_or_else(|| anyhow!("catchUp must be latest, all or none, not '{text}'"))
    }
}

/// When a schedule's times are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Timing {
    /// A recurring five-field cron pattern, optionally bounded.
    Cron {
        pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_at: Option<Moment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_at: Option<Moment>,
    },
    /// One local time in the schedule's zone, or one instant.
    At { at: Moment },
    /// A duration after the change that set it.
    After { after_ms: u64 },
}

impl Timing {
    /// Whether the times depend on the zone.
    fn zoned(&self) -> bool {
        !matches!(self, Self::After { .. })
    }
}

/// A valid schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Definition {
    pub(crate) timing: Timing,
    /// The canonical IANA name the schedule gave, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) time_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) catch_up: Option<CatchUp>,
    #[serde(default)]
    pub(crate) jitter_ms: u64,
    pub(crate) enabled: bool,
}

/// What changing a schedule changes about its times: the timing and, for
/// zoned timings, the zone. Other properties keep its next fire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TimingKey(Timing, Option<String>);

impl Definition {
    /// The zone the schedule's times are computed in.
    pub(crate) fn zone_name<'a>(&'a self, default: &'a str) -> &'a str {
        self.time_zone.as_deref().unwrap_or(default)
    }

    pub(crate) fn timing_key(&self, zone: &str) -> TimingKey {
        TimingKey(
            self.timing.clone(),
            self.timing.zoned().then(|| zone.to_owned()),
        )
    }

    /// A stable hash of [`Self::timing_key`], kept in memory to recognize an
    /// unchanged timing after a rebuild.
    pub(crate) fn timing_hash(&self, zone: &str) -> u64 {
        let key = self.timing_key(zone);
        let text = serde_json::to_string(&(&key.0, &key.1)).unwrap_or_default();
        fnv1a(text.as_bytes())
    }

    /// The recurrence of a cron schedule.
    pub(crate) fn recurrence(&self) -> Result<Option<CronPattern>> {
        match &self.timing {
            Timing::Cron { pattern, .. } => Ok(Some(CronPattern::parse(pattern)?)),
            _ => Ok(None),
        }
    }

    /// The first time strictly after `since` and after `last`, in `zone`,
    /// within the schedule's bounds: for `cron`, the first occurrence after
    /// both; for `at`, its time; for `after`, `since` plus its duration (it
    /// counts from the change that set it, which `since` is). `None` when
    /// there is none.
    pub(crate) fn first_after(
        &self,
        zone: &jiff::tz::TimeZone,
        since: u64,
        last: Option<u64>,
    ) -> Result<Option<u64>> {
        let time = match &self.timing {
            Timing::Cron {
                pattern,
                start_at,
                end_at,
            } => {
                let mut from = since.max(last.unwrap_or(0));
                if let Some(start) = start_at {
                    from = from.max(start.resolve(zone)?.saturating_sub(1));
                }
                let next = CronPattern::parse(pattern)?.next_after(from, zone)?;
                match (next, end_at) {
                    (Some(next), Some(end)) if next > end.resolve(zone)? => None,
                    (next, _) => next,
                }
            }
            Timing::At { at } => Some(at.resolve(zone)?),
            Timing::After { after_ms } => Some(
                since
                    .checked_add(*after_ms)
                    .ok_or_else(|| anyhow!("after time is out of range"))?,
            ),
        };
        Ok(time.filter(|time| last.is_none_or(|last| *time > last)))
    }

    /// The next time after `nominal` within the bounds, for a recurring
    /// schedule; `None` for a one-time schedule.
    pub(crate) fn next_after(
        &self,
        recurrence: Option<&CronPattern>,
        zone: &jiff::tz::TimeZone,
        nominal: u64,
    ) -> Result<Option<u64>> {
        let (Some(recurrence), Timing::Cron { end_at, .. }) = (recurrence, &self.timing) else {
            return Ok(None);
        };
        let next = recurrence.next_after(nominal, zone)?;
        Ok(match (next, end_at) {
            (Some(next), Some(end)) if next > end.resolve(zone)? => None,
            (next, _) => next,
        })
    }

    /// Checks what cannot be checked while reading: a cron pattern needs a
    /// time within ten years of when it starts (`since`, or its `startAt`
    /// when later), and the times it names must exist.
    pub(crate) fn validate(
        &self,
        zone: &jiff::tz::TimeZone,
        since: u64,
    ) -> std::result::Result<(), ScheduleError> {
        match &self.timing {
            Timing::Cron {
                pattern, start_at, ..
            } => {
                let from = match start_at {
                    Some(start) => since.max(
                        start
                            .resolve(zone)
                            .map_err(|error| ScheduleError::at("startAt", error))?
                            .saturating_sub(1),
                    ),
                    None => since,
                };
                let next = CronPattern::parse(pattern)
                    .and_then(|pattern| pattern.next_after(from, zone))
                    .map_err(|error| ScheduleError::at("cron", error))?;
                if next.is_none_or(|next| next - from > HORIZON_MS) {
                    return Err(ScheduleError::at(
                        "cron",
                        format!(
                            "cron pattern '{pattern}' has no time in the ten years after it starts"
                        ),
                    ));
                }
            }
            Timing::At { at } => {
                at.resolve(zone)
                    .map_err(|error| ScheduleError::at("at", error))?;
            }
            Timing::After { .. } => {}
        }
        Ok(())
    }
}

/// Why a schedule is invalid: the property at fault, and what is wrong.
///
/// The scheduler gives an invalid schedule a status with `state: invalid`
/// and this error, and never fires it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleError {
    /// The schedule property at fault: `cron`, `at`, `after`, `timeZone`,
    /// `startAt`, `endAt`, `catchUp`, `jitter` or `enabled`. `None` when
    /// the fault is the schedule as a whole: it names none of `cron`, `at`
    /// and `after`, or more than one.
    pub field: Option<&'static str>,
    /// What is wrong, as the schedule's status reports it.
    pub detail: String,
}

impl ScheduleError {
    fn at(field: &'static str, detail: impl std::fmt::Display) -> Self {
        Self {
            field: Some(field),
            detail: detail.to_string(),
        }
    }
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for ScheduleError {}

/// Reads a schedule from a node.
pub(crate) fn read(element: &Element) -> std::result::Result<Definition, ScheduleError> {
    read_properties(element.properties())
}

/// Reads a schedule from its properties. The zone is checked against the
/// bundled database.
fn read_properties(
    properties: &ElementPropertyMap,
) -> std::result::Result<Definition, ScheduleError> {
    let text = |name: &'static str| -> std::result::Result<Option<String>, ScheduleError> {
        match properties.get(name) {
            None | Some(ElementValue::Null) => Ok(None),
            Some(ElementValue::String(value)) => Ok(Some(value.to_string())),
            Some(_) => Err(ScheduleError::at(name, format!("{name} must be a string"))),
        }
    };
    let moment = |name: &'static str| -> std::result::Result<Option<Moment>, ScheduleError> {
        match properties.get(name) {
            None | Some(ElementValue::Null) => Ok(None),
            Some(ElementValue::String(value)) => Moment::parse(value)
                .map(Some)
                .map_err(|error| ScheduleError::at(name, format!("{name}: {error}"))),
            Some(ElementValue::LocalDateTime(local)) => Moment::local(
                local.year(),
                local.month(),
                local.day(),
                local.hour(),
                local.minute(),
                local.second(),
                local.nanosecond().min(999_999_999),
            )
            .map(Some)
            .map_err(|error| ScheduleError::at(name, format!("{name}: {error}"))),
            Some(ElementValue::ZonedDateTime(time)) => u64::try_from(time.timestamp_millis())
                .map(|ms| Some(Moment::Instant(ms)))
                .map_err(|_| {
                    ScheduleError::at(name, format!("{name}: times before 1970 are not supported"))
                }),
            Some(_) => Err(ScheduleError::at(
                name,
                format!("{name} must be a date and time"),
            )),
        }
    };
    let cron = text("cron")?;
    let at = moment("at")?;
    let after = text("after")?;
    let start_at = moment("startAt")?;
    let end_at = moment("endAt")?;
    let timing = match (cron, at, after) {
        (Some(pattern), None, None) => {
            let normalized = CronPattern::parse(&pattern)
                .map_err(|error| ScheduleError::at("cron", error))?
                .normalized();
            Timing::Cron {
                pattern: normalized,
                start_at,
                end_at,
            }
        }
        (None, Some(at), None) => Timing::At { at },
        (None, None, Some(after)) => Timing::After {
            after_ms: recurrence::parse_duration(&after)
                .map_err(|error| ScheduleError::at("after", format!("after: {error}")))?,
        },
        _ => {
            return Err(ScheduleError {
                field: None,
                detail: "a schedule needs exactly one of cron, at and after".into(),
            })
        }
    };
    if !matches!(timing, Timing::Cron { .. }) {
        for (name, given) in [
            ("startAt", properties.get("startAt")),
            ("endAt", properties.get("endAt")),
        ] {
            if !matches!(given, None | Some(ElementValue::Null)) {
                return Err(ScheduleError::at(
                    name,
                    "startAt and endAt apply only to cron schedules",
                ));
            }
        }
    }
    let time_zone = text("timeZone")?
        .map(|name| recurrence::zone(&name).and_then(|zone| recurrence::zone_name(&zone)))
        .transpose()
        .map_err(|error| ScheduleError::at("timeZone", error))?;
    let catch_up = text("catchUp")?
        .map(|value| CatchUp::parse(&value))
        .transpose()
        .map_err(|error| ScheduleError::at("catchUp", error))?;
    let jitter_ms = text("jitter")?
        .map(|value| recurrence::parse_duration(&value))
        .transpose()
        .map_err(|error| ScheduleError::at("jitter", format!("jitter: {error}")))?
        .unwrap_or(0);
    let enabled = match properties.get("enabled") {
        None | Some(ElementValue::Null) => true,
        Some(ElementValue::Bool(enabled)) => *enabled,
        Some(_) => return Err(ScheduleError::at("enabled", "enabled must be a boolean")),
    };
    Ok(Definition {
        timing,
        time_zone,
        catch_up,
        jitter_ms,
        enabled,
    })
}

/// Checks a schedule's properties exactly as the Continuous Scheduler checks
/// a `Schedule` node with them, so an application can refuse a schedule the
/// scheduler would mark invalid before it writes the node.
///
/// `properties` are the node's properties as JSON (converted to element
/// values as a source converts them). `default_time_zone` is the scheduler's
/// `defaultTimeZone`, the zone of a schedule without `timeZone`, and
/// `since_ms` is when the schedule's times would start (Unix epoch
/// milliseconds): the effective time of the change that sets it. A cron
/// pattern needs a time within ten years of then, or of its `startAt` when
/// that is later.
///
/// # Errors
///
/// Returns the property at fault and what is wrong with it: the error the
/// schedule's status would show.
pub fn validate(
    properties: &serde_json::Map<String, serde_json::Value>,
    default_time_zone: &str,
    since_ms: u64,
) -> std::result::Result<(), ScheduleError> {
    let definition = read_properties(&ElementPropertyMap::from(serde_json::Value::Object(
        properties.clone(),
    )))?;
    let zone = recurrence::zone(definition.zone_name(default_time_zone)).map_err(|error| {
        ScheduleError {
            field: definition.time_zone.as_ref().map(|_| "timeZone"),
            detail: error.to_string(),
        }
    })?;
    definition.validate(&zone, since_ms)
}

/// Whether a schedule ID could also be a fire's element ID
/// (`{scheduleId}@{scheduledFor}`), which would make the two outputs collide.
pub(crate) fn reserved_id(id: &str) -> bool {
    id.rsplit_once('@').is_some_and(|(_, time)| {
        time.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(time).is_ok()
    })
}

/// The jitter of one nominal time: an offset between zero and `jitter`,
/// from a hash of the schedule ID and the time, so it is the same after a
/// restart.
pub(crate) fn jitter(id: &str, nominal: u64, jitter: u64) -> u64 {
    if jitter == 0 {
        return 0;
    }
    let mut bytes = Vec::with_capacity(id.len() + 9);
    bytes.extend_from_slice(id.as_bytes());
    bytes.push(0);
    bytes.extend_from_slice(&nominal.to_le_bytes());
    fnv1a(&bytes) % (jitter + 1)
}

/// 64-bit FNV-1a, stable across builds and platforms.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
