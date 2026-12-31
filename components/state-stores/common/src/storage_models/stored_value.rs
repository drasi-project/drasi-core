// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    hash::Hasher,
    sync::Arc,
};

use bincode::Options;
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone, Utc};
use drasi_core::models::{ElementPropertyMap, ElementValue, TypedElementValue};

/// Lists and maps nested deeper than this are stored as one binary blob. Prost
/// refuses to decode messages nested more than 100 levels, so deeper compact
/// nesting could be written but never read back.
const MAX_COMPACT_DEPTH: usize = 16;

/// A stored value that cannot be written or that is corrupt on read.
#[derive(Debug)]
pub enum StoredValueError {
    /// A value slot carried no recognised value.
    MissingValue,
    /// A stored instant is outside the supported date range.
    InvalidTimestamp { seconds: i64, nanos: u32 },
    /// A stored UTC offset is outside the valid range.
    InvalidOffset(i32),
    /// A rich or deeply nested value could not be serialised.
    EncodeBinary(Box<bincode::ErrorKind>),
    /// A stored rich or deeply nested value is malformed, truncated, has
    /// trailing data, or holds a value no valid element can hold.
    DecodeBinary(Box<bincode::ErrorKind>),
}

impl fmt::Display for StoredValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingValue => write!(f, "stored value has no recognised value"),
            Self::InvalidTimestamp { seconds, nanos } => {
                write!(f, "stored timestamp {seconds}s+{nanos}ns is out of range")
            }
            Self::InvalidOffset(offset) => write!(f, "stored UTC offset {offset}s is invalid"),
            Self::EncodeBinary(error) => write!(f, "cannot encode stored value: {error}"),
            Self::DecodeBinary(error) => write!(f, "stored binary value is corrupt: {error}"),
        }
    }
}

impl std::error::Error for StoredValueError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::EncodeBinary(error) | Self::DecodeBinary(error) => Some(error),
            _ => None,
        }
    }
}

/// Binary form of rich and deeply nested values. Unlike a JSON reader, bincode
/// has no nesting limit, so anything written here can be read back. Reads are
/// bounded by the input length and reject trailing bytes.
fn binary_options() -> impl bincode::Options {
    bincode::options()
        .with_fixint_encoding()
        .reject_trailing_bytes()
}

fn encode_binary<T: serde::Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, StoredValueError> {
    binary_options()
        .serialize(value)
        .map_err(StoredValueError::EncodeBinary)
}

fn decode_binary<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, StoredValueError> {
    binary_options()
        .with_limit(bytes.len() as u64)
        .deserialize(bytes)
        .map_err(StoredValueError::DecodeBinary)
}

#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredValueContainer {
    #[prost(oneof = "StoredValue", tags = "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11")]
    pub value: ::core::option::Option<StoredValue>,
}

#[derive(PartialEq, Clone, ::prost::Oneof)]
pub enum StoredValue {
    #[prost(bool, tag = "1")]
    Bool(bool),

    #[prost(double, tag = "2")]
    Float(f64),

    #[prost(int64, tag = "3")]
    Integer(i64),

    #[prost(string, tag = "4")]
    String(String),

    #[prost(message, tag = "5")]
    List(StoredValueList),

    #[prost(message, tag = "6")]
    Object(StoredValueMap),

    /// Stores NaiveDateTime as seconds and nanoseconds since the Unix epoch
    #[prost(message, tag = "7")]
    LocalDateTime(StoredDateTime),

    /// Stores `DateTime<FixedOffset>` as an instant plus UTC offset seconds
    #[prost(message, tag = "8")]
    ZonedDateTime(StoredZonedDateTime),

    /// An explicit null. An empty container is corrupt, never null.
    #[prost(message, tag = "9")]
    Null(StoredNull),

    /// A rich value as the binary form of its validated `TypedElementValue`.
    #[prost(bytes = "vec", tag = "10")]
    Typed(Vec<u8>),

    /// A list or map nested beyond `MAX_COMPACT_DEPTH`, as the binary form of
    /// its `ElementValue`.
    #[prost(bytes = "vec", tag = "11")]
    Nested(Vec<u8>),
}

#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredNull {}

/// Protobuf message for storing a local datetime without losing precision
#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredDateTime {
    /// Seconds since Unix epoch
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    /// Nanoseconds within the second (above 999,999,999 only for a leap second)
    #[prost(uint32, tag = "2")]
    pub nanos: u32,
}

/// Protobuf message for storing a zoned datetime
#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredZonedDateTime {
    /// Seconds since Unix epoch (UTC)
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    /// Nanoseconds within the second (above 999,999,999 only for a leap second)
    #[prost(uint32, tag = "2")]
    pub nanos: u32,
    /// UTC offset in seconds (e.g. 3600 for +01:00)
    #[prost(int32, tag = "3")]
    pub offset_seconds: i32,
}

impl std::hash::Hash for StoredValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            StoredValue::Bool(b) => {
                0.hash(state);
                b.hash(state)
            }
            StoredValue::Float(f) => {
                1.hash(state);
                // Equal numbers have equal hashes: zero is one number, whatever its sign.
                (f + 0.0).to_bits().hash(state)
            }
            StoredValue::Integer(i) => {
                2.hash(state);
                i.hash(state)
            }
            StoredValue::String(s) => {
                3.hash(state);
                s.hash(state)
            }
            StoredValue::List(l) => {
                4.hash(state);
                l.hash(state)
            }
            StoredValue::Object(o) => {
                5.hash(state);
                o.hash(state)
            }
            StoredValue::LocalDateTime(dt) => {
                6.hash(state);
                dt.hash(state)
            }
            StoredValue::ZonedDateTime(zdt) => {
                7.hash(state);
                zdt.hash(state)
            }
            StoredValue::Null(n) => {
                8.hash(state);
                n.hash(state)
            }
            StoredValue::Typed(bytes) => {
                9.hash(state);
                bytes.hash(state)
            }
            StoredValue::Nested(bytes) => {
                10.hash(state);
                bytes.hash(state)
            }
        }
    }
}

#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredValueList {
    #[prost(message, repeated, tag = "1")]
    pub values: Vec<StoredValueContainer>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct StoredValueMap {
    #[prost(map = "string, message", tag = "1")]
    pub values: HashMap<String, StoredValueContainer>,
}

impl StoredValueMap {
    pub fn new() -> Self {
        StoredValueMap {
            values: HashMap::new(),
        }
    }

    /// The stored value of a property; null and absent properties are both `None`.
    pub fn get(&self, key: &str) -> Option<&StoredValue> {
        match self.values.get(key) {
            Some(v) => match v.value.as_ref() {
                Some(StoredValue::Null(_)) => None,
                value => value,
            },
            None => None,
        }
    }
}

impl std::hash::Hash for StoredValueMap {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Equal maps have equal hashes, whatever the order of their entries, and the
        // number of the entries keeps a nested map apart from what comes after it.
        self.values.len().hash(state);
        let entries: BTreeMap<_, _> = self.values.iter().collect();
        for (key, value) in entries {
            key.hash(state);
            value.hash(state);
        }
    }
}

impl TryFrom<&ElementPropertyMap> for StoredValueMap {
    type Error = StoredValueError;

    fn try_from(map: &ElementPropertyMap) -> Result<Self, Self::Error> {
        Self::from_properties(map, 0)
    }
}

impl StoredValueMap {
    fn from_properties(map: &ElementPropertyMap, depth: usize) -> Result<Self, StoredValueError> {
        let values = map
            .map_iter(move |key, value| {
                StoredValueContainer::from_value(value, depth).map(|value| (key.to_string(), value))
            })
            .collect::<Result<HashMap<_, _>, _>>()?;

        Ok(StoredValueMap { values })
    }
}

impl TryFrom<StoredValueMap> for ElementPropertyMap {
    type Error = StoredValueError;

    fn try_from(val: StoredValueMap) -> Result<Self, Self::Error> {
        let mut map = ElementPropertyMap::new();

        for (key, value) in val.values {
            map.insert(&key, ElementValue::try_from(value)?);
        }

        Ok(map)
    }
}

impl TryFrom<&ElementValue> for StoredValueContainer {
    type Error = StoredValueError;

    fn try_from(value: &ElementValue) -> Result<Self, Self::Error> {
        Self::from_value(value, 0)
    }
}

impl StoredValueContainer {
    fn from_value(value: &ElementValue, depth: usize) -> Result<Self, StoredValueError> {
        let value = match value {
            ElementValue::Null => StoredValue::Null(StoredNull {}),
            ElementValue::Bool(b) => StoredValue::Bool(*b),
            ElementValue::Float(f) => StoredValue::Float(f.into_inner()),
            ElementValue::Integer(i) => StoredValue::Integer(*i),
            ElementValue::String(s) => StoredValue::String(s.to_string()),
            ElementValue::List(_) | ElementValue::Object(_) if depth >= MAX_COMPACT_DEPTH => {
                StoredValue::Nested(encode_binary(value)?)
            }
            ElementValue::List(l) => StoredValue::List(StoredValueList {
                values: l
                    .iter()
                    .map(|value| Self::from_value(value, depth + 1))
                    .collect::<Result<_, _>>()?,
            }),
            ElementValue::Object(o) => {
                StoredValue::Object(StoredValueMap::from_properties(o, depth + 1)?)
            }
            ElementValue::LocalDateTime(dt) => {
                let utc = dt.and_utc();
                StoredValue::LocalDateTime(StoredDateTime {
                    seconds: utc.timestamp(),
                    nanos: utc.timestamp_subsec_nanos(),
                })
            }
            ElementValue::ZonedDateTime(dt) => StoredValue::ZonedDateTime(StoredZonedDateTime {
                seconds: dt.timestamp(),
                nanos: dt.timestamp_subsec_nanos(),
                offset_seconds: dt.offset().local_minus_utc(),
            }),
            ElementValue::Typed(value) => StoredValue::Typed(encode_binary(&**value)?),
        };

        Ok(StoredValueContainer { value: Some(value) })
    }
}

fn utc_from_parts(seconds: i64, nanos: u32) -> Result<DateTime<Utc>, StoredValueError> {
    DateTime::from_timestamp(seconds, nanos)
        .ok_or(StoredValueError::InvalidTimestamp { seconds, nanos })
}

impl TryFrom<StoredValueContainer> for ElementValue {
    type Error = StoredValueError;

    fn try_from(val: StoredValueContainer) -> Result<Self, Self::Error> {
        Ok(match val.value.ok_or(StoredValueError::MissingValue)? {
            StoredValue::Null(_) => ElementValue::Null,
            StoredValue::Bool(b) => ElementValue::Bool(b),
            StoredValue::Float(f) => ElementValue::Float(f.into()),
            StoredValue::Integer(i) => ElementValue::Integer(i),
            StoredValue::String(s) => ElementValue::String(Arc::from(s)),
            StoredValue::List(l) => ElementValue::List(
                l.values
                    .into_iter()
                    .map(ElementValue::try_from)
                    .collect::<Result<_, _>>()?,
            ),
            StoredValue::Object(o) => ElementValue::Object(ElementPropertyMap::try_from(o)?),
            StoredValue::LocalDateTime(dt) => {
                let utc: NaiveDateTime = utc_from_parts(dt.seconds, dt.nanos)?.naive_utc();
                ElementValue::LocalDateTime(utc)
            }
            StoredValue::ZonedDateTime(zdt) => {
                let offset = FixedOffset::east_opt(zdt.offset_seconds)
                    .ok_or(StoredValueError::InvalidOffset(zdt.offset_seconds))?;
                let utc = utc_from_parts(zdt.seconds, zdt.nanos)?;
                ElementValue::ZonedDateTime(offset.from_utc_datetime(&utc.naive_utc()))
            }
            StoredValue::Typed(bytes) => {
                let value: TypedElementValue = decode_binary(&bytes)?;
                ElementValue::Typed(Box::new(value))
            }
            StoredValue::Nested(bytes) => decode_binary(&bytes)?,
        })
    }
}

#[cfg(test)]
mod tests;
