// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Nominal times: five-field cron patterns, one-time local times and
//! durations, in IANA time zones.
//!
//! Every time is an instant in Unix epoch milliseconds. Cron occurrences
//! come from croner, behind [`Recurrence`] so it can be replaced; zones come
//! from the IANA database bundled with jiff, never from the host, and
//! [`database_version`] names it.
//!
//! Daylight saving time follows croner's rules with
//! `FixedTimeRule::NoWildcard`: a pattern without a wildcard or step in its
//! minute and hour fields (`30 2 * * *`, `0 9,17 * * 1-5`) is a fixed-time
//! pattern, which runs at the first valid time after a gap and once, on the
//! first pass, in a repeated hour; any other pattern runs on both passes of a
//! repeated hour and skips the times in a gap. A one-time local time
//! ([`resolve_local`]) follows the fixed-time rule.

use std::{str::FromStr, sync::OnceLock};

use anyhow::{anyhow, bail, Context, Result};
use croner::{
    errors::CronError,
    parser::{CronParser, FixedTimeRule, Seconds, Year},
    Cron,
};
use jiff::{
    civil,
    tz::{AmbiguousOffset, TimeZone, TimeZoneDatabase},
    Timestamp,
};

/// Ten years of 365.25 days: a pattern with no time this long after it
/// starts is invalid.
pub(crate) const HORIZON_MS: u64 = 315_576_000_000;

/// The bundled IANA time zone database, loaded once.
pub(crate) fn database() -> &'static TimeZoneDatabase {
    static DATABASE: OnceLock<TimeZoneDatabase> = OnceLock::new();
    DATABASE.get_or_init(TimeZoneDatabase::bundled)
}

/// The release of the bundled IANA database, such as `2026f`.
pub(crate) fn database_version() -> &'static str {
    jiff_tzdb::VERSION
}

/// Looks up an IANA zone, ignoring ASCII case.
pub(crate) fn zone(name: &str) -> Result<TimeZone> {
    database()
        .get(name)
        .map_err(|_| anyhow!("unknown time zone '{name}'"))
}

/// The canonical IANA name of a zone [`zone`] returned.
pub(crate) fn zone_name(zone: &TimeZone) -> Result<String> {
    zone.iana_name()
        .map(str::to_owned)
        .context("time zone has no IANA name")
}

pub(crate) fn timestamp(ms: u64) -> Result<Timestamp> {
    Timestamp::from_millisecond(i64::try_from(ms)?)
        .map_err(|error| anyhow!("time {ms} is out of range: {error}"))
}

pub(crate) fn milliseconds(timestamp: Timestamp) -> Result<u64> {
    u64::try_from(timestamp.as_millisecond())
        .map_err(|_| anyhow!("times before 1970 are not supported"))
}

/// The UTC offset of `zone` at instant `ms`, in seconds east of UTC.
pub(crate) fn offset_seconds(zone: &TimeZone, ms: u64) -> Result<i32> {
    Ok(zone.to_offset(timestamp(ms)?).seconds())
}

/// Where a schedule's times come from.
pub(crate) trait Recurrence: Send + Sync {
    /// The first time strictly after `after` in `zone`, or `None` when there
    /// is none.
    fn next_after(&self, after: u64, zone: &TimeZone) -> Result<Option<u64>>;

    /// The last time at or before `at` in `zone`, or `None` when there is
    /// none.
    fn last_at_or_before(&self, at: u64, zone: &TimeZone) -> Result<Option<u64>>;
}

/// A five-field cron pattern: minute, hour, day of month, month and day of
/// week, with ranges, lists, steps, names, `L`, `W`, `#` and nicknames such
/// as `@hourly`. Day of month and day of week combine with OR, as in Vixie
/// cron (`+` before the day of week requires both).
pub(crate) struct CronPattern(Cron);

impl CronPattern {
    pub(crate) fn parse(pattern: &str) -> Result<Self> {
        let parser = CronParser::builder()
            .seconds(Seconds::Disallowed)
            .year(Year::Disallowed)
            .dom_and_dow(false)
            .fixed_time_rule(FixedTimeRule::NoWildcard)
            .build();
        parser
            .parse(pattern.trim())
            .map(Self)
            .map_err(|error| anyhow!("invalid cron pattern '{pattern}': {error}"))
    }

    /// The pattern as croner normalizes it (a nickname becomes its fields).
    pub(crate) fn normalized(&self) -> String {
        self.0.pattern.to_string()
    }
}

/// Whether a croner search ended without finding a time (none within its
/// search limit, or none before the end of the supported years), rather than
/// failing.
fn exhausted(error: &CronError) -> bool {
    matches!(
        error,
        CronError::TimeSearchLimitExceeded | CronError::InvalidDate | CronError::InvalidTime
    )
}

impl Recurrence for CronPattern {
    fn next_after(&self, after: u64, zone: &TimeZone) -> Result<Option<u64>> {
        let start = timestamp(after)?.to_zoned_datetime(zone.clone());
        match self.0.find_next_occurrence(&start, false) {
            Ok(next) => Ok(Some(milliseconds(next.timestamp())?)),
            Err(error) if exhausted(&error) => Ok(None),
            Err(error) => Err(anyhow!("cron search failed: {error}")),
        }
    }

    fn last_at_or_before(&self, at: u64, zone: &TimeZone) -> Result<Option<u64>> {
        let start = timestamp(at)?.to_zoned_datetime(zone.clone());
        match self.0.find_previous_occurrence(&start, true) {
            Ok(previous) => match milliseconds(previous.timestamp()) {
                Ok(previous) => Ok(Some(previous)),
                Err(_) => Ok(None),
            },
            Err(error) if exhausted(&error) => Ok(None),
            Err(error) => Err(anyhow!("cron search failed: {error}")),
        }
    }
}

/// A point in time as a schedule gives it: a local date and time in the
/// schedule's zone, or an exact instant.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Moment {
    /// A civil date and time, `YYYY-MM-DDTHH:MM:SS`.
    Local(String),
    /// Unix epoch milliseconds.
    Instant(u64),
}

impl Moment {
    /// Reads `YYYY-MM-DDTHH:MM[:SS]` as a local time, or a time with a UTC
    /// offset (`Z` or `±HH:MM`) as an instant.
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let bytes = text.as_bytes();
        let has_time =
            bytes.len() >= 16 && matches!(bytes[10], b'T' | b't' | b' ') && bytes[13] == b':';
        let invalid = || {
            anyhow!(
                "'{text}' is not a local date and time (YYYY-MM-DDTHH:MM[:SS]) or an RFC 3339 time"
            )
        };
        if !has_time {
            return Err(invalid());
        }
        if let Ok(instant) = Timestamp::from_str(text) {
            return Ok(Self::Instant(milliseconds(instant)?));
        }
        let local = civil::DateTime::from_str(text).map_err(|_| invalid())?;
        Ok(Self::Local(local.to_string()))
    }

    /// A civil date and time from its fields.
    pub(crate) fn local(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        nanosecond: u32,
    ) -> Result<Self> {
        let local = civil::DateTime::new(
            i16::try_from(year)?,
            i8::try_from(month)?,
            i8::try_from(day)?,
            i8::try_from(hour)?,
            i8::try_from(minute)?,
            i8::try_from(second.min(59))?,
            i32::try_from(nanosecond)?,
        )
        .map_err(|error| anyhow!("invalid local date and time: {error}"))?;
        Ok(Self::Local(local.to_string()))
    }

    /// The instant this moment names in `zone`.
    pub(crate) fn resolve(&self, zone: &TimeZone) -> Result<u64> {
        match self {
            Self::Instant(ms) => Ok(*ms),
            Self::Local(text) => {
                let local = civil::DateTime::from_str(text)
                    .map_err(|error| anyhow!("invalid stored local time '{text}': {error}"))?;
                resolve_local(local, zone)
            }
        }
    }
}

/// The instant of a local time in `zone`, by the fixed-time rule: a time in
/// a gap (clocks go forward) is the first valid time after the gap, and a
/// time that happens twice (clocks go back) is its first pass.
pub(crate) fn resolve_local(local: civil::DateTime, zone: &TimeZone) -> Result<u64> {
    let instant = match zone.to_ambiguous_timestamp(local).offset() {
        AmbiguousOffset::Unambiguous { offset } | AmbiguousOffset::Fold { before: offset, .. } => {
            offset
                .to_timestamp(local)
                .map_err(|error| anyhow!("local time {local} is out of range: {error}"))?
        }
        AmbiguousOffset::Gap { after, .. } => {
            // Read with the later offset, the local time falls before the
            // transition that skipped it; the transition is the first valid
            // time after the gap.
            let before_gap = after
                .to_timestamp(local)
                .map_err(|error| anyhow!("local time {local} is out of range: {error}"))?;
            match zone.following(before_gap).next() {
                Some(transition) => transition.timestamp(),
                None => bail!("no transition follows the gap at {local}"),
            }
        }
    };
    milliseconds(instant)
}

/// Parses a duration: a whole number and `s`, `m`, `h` or `d` (24 hours).
pub(crate) fn parse_duration(text: &str) -> Result<u64> {
    let text = text.trim();
    let invalid =
        || anyhow!("'{text}' is not a duration: a whole number and s, m, h or d, such as 15m");
    let unit = text.chars().last().ok_or_else(invalid)?;
    let scale: u64 = match unit {
        's' => 1_000,
        'm' => 60_000,
        'h' => 3_600_000,
        'd' => 86_400_000,
        _ => return Err(invalid()),
    };
    let digits = &text[..text.len() - unit.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    digits
        .parse::<u64>()
        .ok()
        .and_then(|count| count.checked_mul(scale))
        .filter(|ms| *ms <= HORIZON_MS * 10)
        .ok_or_else(|| anyhow!("duration '{text}' is too long"))
}

/// A UTC time in RFC 3339 form: whole seconds, or milliseconds when it has
/// any (`2026-12-08T17:00:00Z`, `2026-12-08T17:00:00.250Z`).
pub(crate) fn format_utc(ms: u64) -> Result<String> {
    let time = chrono::DateTime::from_timestamp_millis(i64::try_from(ms)?)
        .with_context(|| format!("time {ms} is out of range"))?;
    let precision = if ms.is_multiple_of(1_000) {
        chrono::SecondsFormat::Secs
    } else {
        chrono::SecondsFormat::Millis
    };
    Ok(time.to_rfc3339_opts(precision, true))
}

/// The instant `ms` as a date and time with the UTC offset `offset_seconds`.
pub(crate) fn date_time(
    ms: u64,
    offset_seconds: i32,
) -> Result<chrono::DateTime<chrono::FixedOffset>> {
    let offset = chrono::FixedOffset::east_opt(offset_seconds)
        .with_context(|| format!("invalid UTC offset {offset_seconds}"))?;
    Ok(chrono::DateTime::from_timestamp_millis(i64::try_from(ms)?)
        .with_context(|| format!("time {ms} is out of range"))?
        .with_timezone(&offset))
}

#[cfg(test)]
mod tests;
