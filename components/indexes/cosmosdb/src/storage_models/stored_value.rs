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

    /// Stores NaiveDateTime with full nanosecond precision as (seconds, nanos).
    #[prost(message, tag = "7")]
    LocalDateTime(StoredLocalDateTime),

    /// Stores DateTime<FixedOffset> with full nanosecond precision + UTC offset seconds.
    #[prost(message, tag = "8")]
    ZonedDateTime(StoredZonedDateTime),
}

#[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
pub struct StoredLocalDateTime {
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    #[prost(uint32, tag = "2")]
    pub nanos: u32,
}

#[derive(Clone, PartialEq, Eq, ::prost::Message)]
pub struct StoredZonedDateTime {
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    #[prost(uint32, tag = "2")]
    pub nanos: u32,
    #[prost(int32, tag = "3")]
    pub offset_seconds: i32,
}

impl std::hash::Hash for StoredZonedDateTime {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Match chrono::DateTime<FixedOffset> instant semantics: equal UTC instants
        // with different offsets must hash identically for partial-join lookups.
        self.seconds.hash(state);
        self.nanos.hash(state);
    }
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
                let bits = if f.is_nan() {
                    f64::NAN.to_bits()
                } else if *f == 0.0 {
                    0.0_f64.to_bits()
                } else {
                    f.to_bits()
                };
                bits.hash(state)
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
            StoredValue::LocalDateTime(ldt) => {
                6.hash(state);
                ldt.hash(state)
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
        // Sort by key so hashing is deterministic across HashMap seeds and protobuf decodes.
        let mut entries: Vec<(&String, &StoredValueContainer)> = self.values.iter().collect();
        entries.sort_by_key(|(a, _)| *a);
        entries.len().hash(state);
        for (key, value) in entries {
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
            ElementValue::LocalDateTime(dt) => {
                let utc = dt.and_utc();
                StoredValueContainer {
                    value: Some(StoredValue::LocalDateTime(StoredLocalDateTime {
                        seconds: utc.timestamp(),
                        nanos: utc.timestamp_subsec_nanos(),
                    })),
                }
            }
            ElementValue::ZonedDateTime(dt) => StoredValueContainer {
                value: Some(StoredValue::ZonedDateTime(StoredZonedDateTime {
                    seconds: dt.timestamp(),
                    nanos: dt.timestamp_subsec_nanos(),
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
            Some(StoredValue::LocalDateTime(ldt)) => {
                match DateTime::from_timestamp(ldt.seconds, ldt.nanos) {
                    Some(dt) => ElementValue::LocalDateTime(dt.naive_utc()),
                    None => {
                        tracing::warn!(
                            seconds = ldt.seconds,
                            nanos = ldt.nanos,
                            "out-of-range LocalDateTime in storage; using Null"
                        );
                        ElementValue::Null
                    }
                }
            }
            Some(StoredValue::ZonedDateTime(zdt)) => {
                let offset = FixedOffset::east_opt(zdt.offset_seconds).unwrap_or_else(|| {
                    FixedOffset::east_opt(0).expect("zero offset is always valid")
                });
                let utc_dt = match DateTime::from_timestamp(zdt.seconds, zdt.nanos) {
                    Some(dt) => dt,
                    None => {
                        tracing::warn!(
                            seconds = zdt.seconds,
                            nanos = zdt.nanos,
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, Timelike};
    use hashers::jenkins::spooky_hash::SpookyHasher;
    use prost::Message;
    use std::hash::Hash;

    fn hash_val(v: &StoredValue) -> (u64, u64) {
        let mut h = SpookyHasher::default();
        v.hash(&mut h);
        h.finish128()
    }

    #[test]
    fn signed_zeros_hash_identically() {
        assert_eq!(
            hash_val(&StoredValue::Float(-0.0)),
            hash_val(&StoredValue::Float(0.0))
        );
    }

    #[test]
    fn zoned_datetime_hashes_by_utc_instant_and_preserves_nanos_and_offset() {
        let utc_offset = FixedOffset::east_opt(0).unwrap();
        let plus2_offset = FixedOffset::east_opt(7200).unwrap();

        let dt_utc = utc_offset
            .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
            .unwrap()
            .with_nanosecond(123_456_789)
            .unwrap();
        let dt_plus2 = plus2_offset
            .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
            .unwrap()
            .with_nanosecond(123_456_789)
            .unwrap();

        assert_eq!(dt_utc, dt_plus2);

        let c_utc: StoredValueContainer = (&ElementValue::ZonedDateTime(dt_utc)).into();
        let c_plus2: StoredValueContainer = (&ElementValue::ZonedDateTime(dt_plus2)).into();

        // Equal UTC instants with different offsets must hash identically.
        assert_eq!(
            hash_val(c_utc.value.as_ref().unwrap()),
            hash_val(c_plus2.value.as_ref().unwrap())
        );

        // Protobuf round-trip must preserve nanosecond precision AND original offset.
        let bytes = c_plus2.encode_to_vec();
        let decoded = StoredValueContainer::decode(bytes.as_slice()).unwrap();
        match ElementValue::from(decoded) {
            ElementValue::ZonedDateTime(rt) => {
                assert_eq!(rt, dt_plus2);
                assert_eq!(rt.nanosecond(), 123_456_789);
                assert_eq!(rt.offset().local_minus_utc(), 7200);
            }
            other => panic!("expected ZonedDateTime, got {other:?}"),
        }
    }

    #[test]
    fn local_datetime_preserves_nanosecond_precision() {
        let dt = NaiveDate::from_ymd_opt(2026, 5, 1)
            .unwrap()
            .and_hms_nano_opt(10, 20, 30, 987_654_321)
            .unwrap();

        let container: StoredValueContainer = (&ElementValue::LocalDateTime(dt)).into();
        let bytes = container.encode_to_vec();
        let decoded = StoredValueContainer::decode(bytes.as_slice()).unwrap();
        match ElementValue::from(decoded) {
            ElementValue::LocalDateTime(rt) => {
                assert_eq!(rt, dt);
                assert_eq!(rt.nanosecond(), 987_654_321);
            }
            other => panic!("expected LocalDateTime, got {other:?}"),
        }
    }

    #[test]
    fn object_map_hash_is_order_independent() {
        let mut m1 = StoredValueMap::new();
        for (k, v) in [("a", 1), ("b", 2), ("c", 3), ("d", 4), ("e", 5)] {
            m1.values.insert(
                k.to_string(),
                StoredValueContainer {
                    value: Some(StoredValue::Integer(v)),
                },
            );
        }

        let mut m2 = StoredValueMap::new();
        for (k, v) in [("e", 5), ("c", 3), ("a", 1), ("d", 4), ("b", 2)] {
            m2.values.insert(
                k.to_string(),
                StoredValueContainer {
                    value: Some(StoredValue::Integer(v)),
                },
            );
        }

        assert_eq!(
            hash_val(&StoredValue::Object(m1)),
            hash_val(&StoredValue::Object(m2))
        );
    }
}
