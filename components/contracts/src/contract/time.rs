// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    borrow::Cow,
    fmt,
    ops::{Add, Sub},
    str::FromStr,
    time::Duration,
};

use chrono::{DateTime, SecondsFormat};
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

use super::{state::is_stored, Error};

fn parse(text: &str) -> Result<u64, Error> {
    let time = DateTime::parse_from_rfc3339(text)
        .map_err(|error| Error::permanent(format!("`{text}` is not a time: {error}")))?;
    u64::try_from(time.timestamp_millis())
        .map_err(|_| Error::permanent(format!("`{text}` is before 1970")))
}

fn write(millis: u64, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match i64::try_from(millis)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
    {
        Some(time) => f.write_str(&time.to_rfc3339_opts(SecondsFormat::Millis, true)),
        None => write!(f, "{millis} ms"),
    }
}

macro_rules! time_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        ///
        /// It counts milliseconds since the start of 1970, as the times of
        /// graph elements do. As a setting, in JSON and for people it is an RFC 3339
        /// text, such as `2027-01-01T00:00:00Z`. In the state of a component it is
        /// the number.
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u64);

        impl $name {
            /// The time that is `millis` milliseconds after the start of 1970.
            pub const fn from_millis(millis: u64) -> Self {
                Self(millis)
            }

            /// The milliseconds since the start of 1970.
            pub const fn as_millis(self) -> u64 {
                self.0
            }
        }

        impl FromStr for $name {
            type Err = Error;

            fn from_str(text: &str) -> Result<Self, Error> {
                parse(text).map(Self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                if is_stored() {
                    self.0.serialize(serializer)
                } else {
                    serializer.collect_str(self)
                }
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                if is_stored() {
                    u64::deserialize(deserializer).map(Self)
                } else {
                    let text = String::deserialize(deserializer)?;
                    text.parse().map_err(de::Error::custom)
                }
            }
        }

        impl JsonSchema for $name {
            fn inline_schema() -> bool {
                true
            }

            fn schema_name() -> Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!({ "type": "string", "format": "date-time" })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write(self.0, f)
            }
        }
    };
}

time_type!(
    /// The time in a change: when it happened outside (Rule C8). A live change without
    /// a time gets the Graph Time of its push, and starting data without one has
    /// the time 0, so that a new record always updates it (Rule B2).
    SourceTime
);
time_type!(
    /// The current time of the graph (Rule C8).
    GraphTime
);

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Add<Duration> for GraphTime {
    type Output = Self;

    fn add(self, duration: Duration) -> Self {
        Self(self.0.saturating_add(millis(duration)))
    }
}

impl Sub<Duration> for GraphTime {
    type Output = Self;

    fn sub(self, duration: Duration) -> Self {
        Self(self.0.saturating_sub(millis(duration)))
    }
}
