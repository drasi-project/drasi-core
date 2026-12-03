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

//! Stores the per-row state of `drasi.previousValue` and
//! `drasi.previousDistinctValue` as `ElementValue`s.
//!
//! Values that `TryInto<ElementValue>` accepts keep that stored form. Other
//! values are stored as objects tagged with `TYPE_KEY`. A user map that
//! contains `TYPE_KEY` is wrapped in an `Object` envelope, so every tagged
//! object comes from this codec.
//!
//! The state is `{ "v": 1, "0": <encoded>, "1": <encoded> }`. State without
//! `"v"` was written by earlier releases and is migrated on read.

use std::collections::BTreeMap;
use std::iter;
use std::sync::Arc;

use chrono::{Datelike, FixedOffset, NaiveDate, NaiveTime, TimeDelta, Timelike};

use crate::evaluation::functions::aggregation::ValueAccumulator;
use crate::evaluation::variable_value::duration::Duration;
use crate::evaluation::variable_value::zoned_time::ZonedTime;
use crate::evaluation::variable_value::{ListRange, RangeBound, VariableValue};
use crate::evaluation::FunctionEvaluationError;
use crate::models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue};

const TYPE_KEY: &str = "__drasi_state_type__";
const VERSION_KEY: &str = "v";
const VERSION: i64 = 1;
const SLOT_KEYS: [&str; 2] = ["0", "1"];
const NANOS_PER_SECOND: i64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StateCodecError {
    /// The value contains an Expression, which holds query syntax, not data.
    Unsupported,
    /// The stored state is not valid v1 state.
    Corrupt,
}

impl From<StateCodecError> for FunctionEvaluationError {
    fn from(error: StateCodecError) -> Self {
        match error {
            StateCodecError::Unsupported => FunctionEvaluationError::InvalidType {
                expected: "ElementValue".to_string(),
            },
            StateCodecError::Corrupt => FunctionEvaluationError::CorruptData,
        }
    }
}

type Result<T> = std::result::Result<T, StateCodecError>;

pub(super) fn encode(value: &VariableValue) -> Result<ElementValue> {
    match value {
        VariableValue::Null
        | VariableValue::Bool(_)
        | VariableValue::Float(_)
        | VariableValue::Integer(_)
        | VariableValue::String(_)
        | VariableValue::LocalDateTime(_)
        | VariableValue::ZonedDateTime(_) => {
            value.try_into().map_err(|_| StateCodecError::Unsupported)
        }
        VariableValue::List(items) => Ok(ElementValue::List(
            items.iter().map(encode).collect::<Result<_>>()?,
        )),
        VariableValue::Object(map) => {
            let mut encoded = ElementPropertyMap::new();
            for (key, item) in map {
                encoded.insert(key, encode(item)?);
            }
            if map.contains_key(TYPE_KEY) {
                Ok(envelope(
                    "Object",
                    [("value", ElementValue::Object(encoded))],
                ))
            } else {
                Ok(ElementValue::Object(encoded))
            }
        }
        VariableValue::Date(date) => Ok(envelope(
            "Date",
            [("days", integer(date.num_days_from_ce()))],
        )),
        VariableValue::LocalTime(time) => Ok(envelope(
            "LocalTime",
            [
                ("secs", integer(time.num_seconds_from_midnight())),
                ("nanos", integer(time.nanosecond())),
            ],
        )),
        VariableValue::ZonedTime(zoned) => Ok(envelope(
            "ZonedTime",
            [
                ("secs", integer(zoned.time().num_seconds_from_midnight())),
                ("nanos", integer(zoned.time().nanosecond())),
                ("offset", integer(zoned.offset().local_minus_utc())),
            ],
        )),
        VariableValue::Duration(duration) => Ok(envelope(
            "Duration",
            [
                ("years", integer(*duration.year())),
                ("months", integer(*duration.month())),
                ("secs", integer(duration.duration().num_seconds())),
                ("nanos", integer(duration.duration().subsec_nanos())),
            ],
        )),
        VariableValue::ElementReference(reference) => {
            Ok(envelope("ElementReference", reference_fields(reference)))
        }
        VariableValue::ElementMetadata(metadata) => {
            Ok(envelope("ElementMetadata", metadata_fields(metadata)))
        }
        VariableValue::Element(element) => match element.as_ref() {
            Element::Node {
                metadata,
                properties,
            } => Ok(envelope(
                "Node",
                [
                    ("metadata", object(metadata_fields(metadata))),
                    ("properties", ElementValue::Object(properties.clone())),
                ],
            )),
            Element::Relation {
                metadata,
                in_node,
                out_node,
                properties,
            } => Ok(envelope(
                "Relation",
                [
                    ("metadata", object(metadata_fields(metadata))),
                    ("in_node", object(reference_fields(in_node))),
                    ("out_node", object(reference_fields(out_node))),
                    ("properties", ElementValue::Object(properties.clone())),
                ],
            )),
        },
        VariableValue::Awaiting => Ok(envelope("Awaiting", [])),
        VariableValue::ListRange(range) => Ok(envelope(
            "ListRange",
            [
                ("start", range_bound(&range.start)),
                ("end", range_bound(&range.end)),
            ],
        )),
        VariableValue::Expression(_) => Err(StateCodecError::Unsupported),
    }
}

pub(super) fn decode(value: &ElementValue) -> Result<VariableValue> {
    match value {
        ElementValue::List(items) => Ok(VariableValue::List(
            items.iter().map(decode).collect::<Result<_>>()?,
        )),
        ElementValue::Object(map) => match map.get(TYPE_KEY) {
            Some(type_name) => decode_envelope(type_name, map),
            None => decode_map(map),
        },
        ElementValue::Null
        | ElementValue::Bool(_)
        | ElementValue::Float(_)
        | ElementValue::Integer(_)
        | ElementValue::String(_)
        | ElementValue::LocalDateTime(_)
        | ElementValue::ZonedDateTime(_)
        // A typed value is already a validated, lossless encoding.
        | ElementValue::Typed(_) => Ok(VariableValue::from(value)),
    }
}

/// Returns the encoded values of slots `"0"` and `"1"`.
///
/// For v1 state, this function only checks that both slots exist. Each caller
/// decodes the slot that it returns. A slot that a call overwrites without
/// returning is not checked.
pub(super) fn read_state(state: &ElementPropertyMap) -> Result<[ElementValue; 2]> {
    match state.get(VERSION_KEY) {
        None => {
            let [first, second] = SLOT_KEYS.map(|slot| match state.get(slot) {
                Some(stored) => encode(&VariableValue::from(stored)),
                None => Ok(ElementValue::Null),
            });
            Ok([first?, second?])
        }
        Some(ElementValue::Integer(VERSION)) => {
            let [first, second] =
                SLOT_KEYS.map(|slot| state.get(slot).cloned().ok_or(StateCodecError::Corrupt));
            Ok([first?, second?])
        }
        Some(_) => Err(StateCodecError::Corrupt),
    }
}

pub(super) fn write_state(first: ElementValue, second: ElementValue) -> ValueAccumulator {
    let mut state = ElementPropertyMap::new();
    state.insert(VERSION_KEY, ElementValue::Integer(VERSION));
    state.insert(SLOT_KEYS[0], first);
    state.insert(SLOT_KEYS[1], second);
    ValueAccumulator::Map(state)
}

fn integer(value: impl Into<i64>) -> ElementValue {
    ElementValue::Integer(value.into())
}

fn range_bound(bound: &RangeBound) -> ElementValue {
    match bound {
        RangeBound::Index(index) => ElementValue::Integer(*index),
        RangeBound::Unbounded => ElementValue::Null,
    }
}

fn object(fields: impl IntoIterator<Item = (&'static str, ElementValue)>) -> ElementValue {
    let mut map = ElementPropertyMap::new();
    for (key, value) in fields {
        map.insert(key, value);
    }
    ElementValue::Object(map)
}

fn envelope(
    type_name: &str,
    fields: impl IntoIterator<Item = (&'static str, ElementValue)>,
) -> ElementValue {
    let tag = (TYPE_KEY, ElementValue::String(Arc::from(type_name)));
    object(iter::once(tag).chain(fields))
}

fn reference_fields(reference: &ElementReference) -> [(&'static str, ElementValue); 2] {
    [
        (
            "namespace",
            ElementValue::String(reference.namespace.clone()),
        ),
        (
            "element_id",
            ElementValue::String(reference.element_id.clone()),
        ),
    ]
}

fn metadata_fields(metadata: &ElementMetadata) -> [(&'static str, ElementValue); 3] {
    [
        ("reference", object(reference_fields(&metadata.reference))),
        (
            "labels",
            ElementValue::List(
                metadata
                    .labels
                    .iter()
                    .map(|label| ElementValue::String(label.clone()))
                    .collect(),
            ),
        ),
        // ElementValue::Integer is an i64 and cannot hold every u64.
        (
            "effective_from",
            ElementValue::String(Arc::from(metadata.effective_from.to_string())),
        ),
    ]
}

fn decode_map(map: &ElementPropertyMap) -> Result<VariableValue> {
    map.map_iter(|key, value| decode(value).map(|decoded| (key.to_string(), decoded)))
        .collect::<Result<BTreeMap<_, _>>>()
        .map(VariableValue::Object)
}

fn decode_envelope(type_name: &ElementValue, map: &ElementPropertyMap) -> Result<VariableValue> {
    let ElementValue::String(type_name) = type_name else {
        return Err(StateCodecError::Corrupt);
    };
    match type_name.as_ref() {
        "Object" => decode_map(object_field(map, "value")?),
        "Date" => NaiveDate::from_num_days_from_ce_opt(int_field(map, "days")?)
            .map(VariableValue::Date)
            .ok_or(StateCodecError::Corrupt),
        "LocalTime" => decode_time(map).map(VariableValue::LocalTime),
        "ZonedTime" => {
            let time = decode_time(map)?;
            let offset =
                FixedOffset::east_opt(int_field(map, "offset")?).ok_or(StateCodecError::Corrupt)?;
            Ok(VariableValue::ZonedTime(ZonedTime::new(time, offset)))
        }
        "Duration" => decode_duration(map).map(VariableValue::Duration),
        "ElementReference" => decode_reference(map).map(VariableValue::ElementReference),
        "ElementMetadata" => decode_metadata(map).map(VariableValue::ElementMetadata),
        "Node" => Ok(VariableValue::Element(Arc::new(Element::Node {
            metadata: decode_metadata(object_field(map, "metadata")?)?,
            properties: object_field(map, "properties")?.clone(),
        }))),
        "Relation" => Ok(VariableValue::Element(Arc::new(Element::Relation {
            metadata: decode_metadata(object_field(map, "metadata")?)?,
            in_node: decode_reference(object_field(map, "in_node")?)?,
            out_node: decode_reference(object_field(map, "out_node")?)?,
            properties: object_field(map, "properties")?.clone(),
        }))),
        "Awaiting" => Ok(VariableValue::Awaiting),
        "ListRange" => Ok(VariableValue::ListRange(ListRange {
            start: decode_range_bound(map, "start")?,
            end: decode_range_bound(map, "end")?,
        })),
        _ => Err(StateCodecError::Corrupt),
    }
}

fn decode_time(map: &ElementPropertyMap) -> Result<NaiveTime> {
    NaiveTime::from_num_seconds_from_midnight_opt(int_field(map, "secs")?, int_field(map, "nanos")?)
        .ok_or(StateCodecError::Corrupt)
}

fn decode_duration(map: &ElementPropertyMap) -> Result<Duration> {
    let secs: i64 = int_field(map, "secs")?;
    let nanos: i64 = int_field(map, "nanos")?;
    // TimeDelta::num_seconds and subsec_nanos both round toward zero, so the
    // parts never have opposite signs.
    if nanos <= -NANOS_PER_SECOND
        || nanos >= NANOS_PER_SECOND
        || (secs < 0 && nanos > 0)
        || (secs > 0 && nanos < 0)
    {
        return Err(StateCodecError::Corrupt);
    }
    let duration = TimeDelta::try_seconds(secs)
        .and_then(|duration| duration.checked_add(&TimeDelta::nanoseconds(nanos)))
        .ok_or(StateCodecError::Corrupt)?;
    Ok(Duration::new(
        duration,
        int_field(map, "years")?,
        int_field(map, "months")?,
    ))
}

fn decode_reference(map: &ElementPropertyMap) -> Result<ElementReference> {
    Ok(ElementReference {
        namespace: str_field(map, "namespace")?.clone(),
        element_id: str_field(map, "element_id")?.clone(),
    })
}

fn decode_metadata(map: &ElementPropertyMap) -> Result<ElementMetadata> {
    let labels = list_field(map, "labels")?
        .iter()
        .map(|label| match label {
            ElementValue::String(label) => Ok(label.clone()),
            _ => Err(StateCodecError::Corrupt),
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ElementMetadata {
        reference: decode_reference(object_field(map, "reference")?)?,
        labels: labels.into(),
        effective_from: str_field(map, "effective_from")?
            .parse()
            .map_err(|_| StateCodecError::Corrupt)?,
    })
}

fn decode_range_bound(map: &ElementPropertyMap, key: &str) -> Result<RangeBound> {
    match field(map, key)? {
        ElementValue::Integer(index) => Ok(RangeBound::Index(*index)),
        ElementValue::Null => Ok(RangeBound::Unbounded),
        _ => Err(StateCodecError::Corrupt),
    }
}

fn field<'a>(map: &'a ElementPropertyMap, key: &str) -> Result<&'a ElementValue> {
    map.get(key).ok_or(StateCodecError::Corrupt)
}

fn int_field<T: TryFrom<i64>>(map: &ElementPropertyMap, key: &str) -> Result<T> {
    match field(map, key)? {
        ElementValue::Integer(value) => T::try_from(*value).map_err(|_| StateCodecError::Corrupt),
        _ => Err(StateCodecError::Corrupt),
    }
}

fn str_field<'a>(map: &'a ElementPropertyMap, key: &str) -> Result<&'a Arc<str>> {
    match field(map, key)? {
        ElementValue::String(value) => Ok(value),
        _ => Err(StateCodecError::Corrupt),
    }
}

fn list_field<'a>(map: &'a ElementPropertyMap, key: &str) -> Result<&'a [ElementValue]> {
    match field(map, key)? {
        ElementValue::List(value) => Ok(value),
        _ => Err(StateCodecError::Corrupt),
    }
}

fn object_field<'a>(map: &'a ElementPropertyMap, key: &str) -> Result<&'a ElementPropertyMap> {
    match field(map, key)? {
        ElementValue::Object(value) => Ok(value),
        _ => Err(StateCodecError::Corrupt),
    }
}

#[cfg(test)]
mod tests;
