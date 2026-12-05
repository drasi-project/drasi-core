// Copyright 2026 The Drasi Authors.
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

use std::{collections::HashMap, hash::Hasher, sync::Arc};

use chrono::{DateTime, FixedOffset, TimeZone};
use drasi_core::models::{ElementPropertyMap, ElementValue};

#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredValueContainer {
    #[prost(oneof = "StoredValue", tags = "1, 2, 3, 4, 5, 6, 7, 8")]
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

    /// Stores NaiveDateTime as microseconds since Unix epoch
    #[prost(int64, tag = "7")]
    LocalDateTime(i64),

    /// Stores DateTime<FixedOffset> as timestamp micros + UTC offset seconds
    #[prost(message, tag = "8")]
    ZonedDateTime(StoredZonedDateTime),
}

#[derive(Clone, PartialEq, Hash, ::prost::Message)]
pub struct StoredZonedDateTime {
    #[prost(int64, tag = "1")]
    pub timestamp_micros: i64,
    #[prost(int32, tag = "2")]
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
                f.to_bits().hash(state)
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
            StoredValue::LocalDateTime(micros) => {
                6.hash(state);
                micros.hash(state)
            }
            StoredValue::ZonedDateTime(zdt) => {
                7.hash(state);
                zdt.hash(state)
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

    pub fn get(&self, key: &str) -> Option<&StoredValue> {
        match self.values.get(key) {
            Some(v) => v.value.as_ref(),
            None => None,
        }
    }
}

impl std::hash::Hash for StoredValueMap {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for (key, value) in self.values.iter() {
            key.hash(state);
            value.hash(state);
        }
    }
}

impl From<&ElementPropertyMap> for StoredValueMap {
    fn from(map: &ElementPropertyMap) -> Self {
        let mut values = HashMap::new();

        map.map_iter(|key, value| (key.to_string(), value.into()))
            .for_each(|(key, value)| {
                values.insert(key, value);
            });

        StoredValueMap { values }
    }
}

impl From<StoredValueMap> for ElementPropertyMap {
    fn from(val: StoredValueMap) -> Self {
        let mut map = ElementPropertyMap::new();

        for (key, value) in val.values {
            map.insert(&key, value.into());
        }

        map
    }
}

impl From<&ElementValue> for StoredValueContainer {
    fn from(value: &ElementValue) -> Self {
        match value {
            ElementValue::Null => StoredValueContainer { value: None },
            ElementValue::Bool(b) => StoredValueContainer {
                value: Some(StoredValue::Bool(*b)),
            },
            ElementValue::Float(f) => StoredValueContainer {
                value: Some(StoredValue::Float(f.into_inner())),
            },
            ElementValue::Integer(i) => StoredValueContainer {
                value: Some(StoredValue::Integer(*i)),
            },
            ElementValue::String(s) => StoredValueContainer {
                value: Some(StoredValue::String(s.to_string())),
            },
            ElementValue::List(l) => StoredValueContainer {
                value: Some(StoredValue::List(StoredValueList {
                    values: l.iter().map(|v| v.into()).collect(),
                })),
            },
            ElementValue::Object(o) => StoredValueContainer {
                value: Some(StoredValue::Object(o.into())),
            },
            ElementValue::LocalDateTime(dt) => StoredValueContainer {
                value: Some(StoredValue::LocalDateTime(dt.and_utc().timestamp_micros())),
            },
            ElementValue::ZonedDateTime(dt) => StoredValueContainer {
                value: Some(StoredValue::ZonedDateTime(StoredZonedDateTime {
                    timestamp_micros: dt.timestamp_micros(),
                    offset_seconds: dt.offset().local_minus_utc(),
                })),
            },
        }
    }
}

impl From<StoredValueContainer> for ElementValue {
    fn from(val: StoredValueContainer) -> Self {
        match val.value {
            None => ElementValue::Null,
            Some(StoredValue::Bool(b)) => ElementValue::Bool(b),
            Some(StoredValue::Float(f)) => ElementValue::Float(f.into()),
            Some(StoredValue::Integer(i)) => ElementValue::Integer(i),
            Some(StoredValue::String(s)) => ElementValue::String(Arc::from(s.as_str())),
            Some(StoredValue::List(l)) => {
                ElementValue::List(l.values.into_iter().map(|v| v.into()).collect())
            }
            Some(StoredValue::Object(o)) => ElementValue::Object(o.into()),
            Some(StoredValue::LocalDateTime(micros)) => {
                match DateTime::from_timestamp_micros(micros) {
                    Some(dt) => ElementValue::LocalDateTime(dt.naive_utc()),
                    None => {
                        tracing::warn!(micros, "out-of-range LocalDateTime in storage; using Null");
                        ElementValue::Null
                    }
                }
            }
            Some(StoredValue::ZonedDateTime(zdt)) => {
                let offset = FixedOffset::east_opt(zdt.offset_seconds).unwrap_or_else(|| {
                    FixedOffset::east_opt(0).expect("zero offset is always valid")
                });
                let utc_dt = match DateTime::from_timestamp_micros(zdt.timestamp_micros) {
                    Some(dt) => dt,
                    None => {
                        tracing::warn!(
                            micros = zdt.timestamp_micros,
                            "out-of-range ZonedDateTime in storage; using Null"
                        );
                        return ElementValue::Null;
                    }
                };
                let dt = offset.from_utc_datetime(&utc_dt.naive_utc());
                ElementValue::ZonedDateTime(dt)
            }
        }
    }
}
