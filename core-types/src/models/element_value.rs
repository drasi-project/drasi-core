// Copyright 2025 The Drasi Authors.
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

use super::ConversionError;

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::{Index, IndexMut},
};

use crate::data_value::{DataValue, DataValueError};
use crate::evaluation::variable_value::{
    float::Float, integer::Integer, zoned_datetime::ZonedDateTime as VarZonedDateTime,
    VariableValue,
};

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, NaiveDateTime};
use ordered_float::OrderedFloat;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A property value of a graph element.
#[derive(Debug, Clone, Hash, Eq, PartialEq, Default, Serialize, Deserialize)]
pub enum ElementValue {
    /// The null value.
    #[default]
    Null,
    /// A boolean.
    Bool(bool),
    /// A floating-point number, stored by its exact bits.
    Float(#[serde(with = "float_image")] OrderedFloat<f64>),
    /// An integer.
    Integer(i64),
    /// A string.
    String(Arc<str>),
    /// A list of values.
    List(Vec<ElementValue>),
    /// A map of values.
    Object(ElementPropertyMap),
    /// A date and time without a time zone.
    LocalDateTime(NaiveDateTime),
    // ElementValue stores zoned datetimes as fixed offsets only; optional
    // IANA timezone names from VariableValue are not represented here.
    /// A date and time with a UTC offset.
    ZonedDateTime(DateTime<FixedOffset>),
    /// A value outside the primitive forms (such as a duration or a date),
    /// kept in its typed form so primitive properties stay small.
    Typed(Box<TypedElementValue>),
}

impl ElementValue {
    /// Decodes the typed JSON projection of a value.
    ///
    /// Plain JSON construction remains available through `From`; this method
    /// additionally restores typed values produced by the JSON projection.
    ///
    /// # Errors
    ///
    /// Returns a JSON error for a malformed typed-value envelope.
    pub fn try_from_data_json(value: &serde_json::Value) -> Result<Self, serde_json::Error> {
        use serde::de::Error;

        match value {
            serde_json::Value::Object(object)
                if object
                    .get(DRASI_ENVELOPE_MARKER_TAG)
                    .and_then(|v| v.as_str())
                    == Some(DRASI_DATA_VALUE_MARKER) =>
            {
                let payload = object
                    .get("value")
                    .ok_or_else(|| serde_json::Error::custom("typed value has no payload"))?;
                let value = serde_json::from_value::<DataValue>(payload.clone())?
                    .decode()
                    .map_err(serde_json::Error::custom)?;
                (&value).try_into().map_err(serde_json::Error::custom)
            }
            serde_json::Value::Object(object)
                if object
                    .get(DRASI_ENVELOPE_MARKER_TAG)
                    .and_then(|v| v.as_str())
                    == Some(DRASI_ENVELOPE_MARKER_VALUE) =>
            {
                Ok(value.into())
            }
            serde_json::Value::Object(object) => {
                let mut properties = ElementPropertyMap::new();
                for (name, value) in object {
                    properties.insert(name, Self::try_from_data_json(value)?);
                }
                Ok(Self::Object(properties))
            }
            serde_json::Value::Array(values) => Ok(Self::List(
                values
                    .iter()
                    .map(Self::try_from_data_json)
                    .collect::<Result<_, _>>()?,
            )),
            _ => Ok(value.into()),
        }
    }
}

/// A validated value outside the compact primitive property representation.
#[derive(Debug, Clone, Hash, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct TypedElementValue(DataValue);

impl TypedElementValue {
    /// Returns the value's lossless data form.
    pub fn as_data_value(&self) -> &DataValue {
        &self.0
    }

    fn from_variable(value: &VariableValue) -> Result<Self, DataValueError> {
        Ok(Self(DataValue::encode(value)?))
    }

    // INVARIANT: TypedElementValue is validated at construction and deserialization
    #[allow(clippy::expect_used)]
    fn to_variable(&self) -> VariableValue {
        self.0
            .clone()
            .decode()
            .expect("TypedElementValue is validated at construction and deserialization")
    }
}

impl TryFrom<DataValue> for TypedElementValue {
    type Error = DataValueError;

    fn try_from(value: DataValue) -> Result<Self, Self::Error> {
        value.clone().decode()?;
        Ok(Self(value))
    }
}

impl<'de> Deserialize<'de> for TypedElementValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        DataValue::deserialize(deserializer)?
            .try_into()
            .map_err(serde::de::Error::custom)
    }
}

mod float_image {
    use super::*;

    pub(super) fn serialize<S: Serializer>(
        value: &OrderedFloat<f64>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        if !serializer.is_human_readable() {
            return value.serialize(serializer);
        }
        #[derive(Serialize)]
        struct Bits {
            bits: String,
        }
        Bits {
            bits: format!("{:016x}", value.0.to_bits()),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<OrderedFloat<f64>, D::Error> {
        if !deserializer.is_human_readable() {
            return OrderedFloat::deserialize(deserializer);
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Image {
            Number(f64),
            Bits { bits: String },
        }
        match Image::deserialize(deserializer)? {
            Image::Number(value) => Ok(OrderedFloat(value)),
            Image::Bits { bits } => {
                if bits.len() != 16 {
                    return Err(serde::de::Error::custom("expected 16 float bit digits"));
                }
                let bits = u64::from_str_radix(&bits, 16).map_err(serde::de::Error::custom)?;
                Ok(OrderedFloat(f64::from_bits(bits)))
            }
        }
    }
}

impl From<&ElementPropertyMap> for VariableValue {
    fn from(val: &ElementPropertyMap) -> Self {
        let mut map = BTreeMap::new();
        for (key, value) in val.values.iter() {
            map.insert(key.to_string(), value.into());
        }
        VariableValue::Object(map)
    }
}

impl From<&ElementValue> for VariableValue {
    fn from(val: &ElementValue) -> Self {
        match val {
            ElementValue::Null => VariableValue::Null,
            ElementValue::Bool(b) => VariableValue::Bool(*b),
            ElementValue::Float(f) => VariableValue::Float(Float::from(f.0)),
            ElementValue::Integer(i) => VariableValue::Integer(Integer::from(*i)),
            ElementValue::String(s) => VariableValue::String(s.to_string()),
            ElementValue::List(l) => VariableValue::List(l.iter().map(|x| x.into()).collect()),
            ElementValue::Object(o) => o.into(),
            ElementValue::LocalDateTime(dt) => VariableValue::LocalDateTime(*dt),
            ElementValue::ZonedDateTime(dt) => {
                // ElementValue cannot carry IANA timezone names, so we emit None.
                VariableValue::ZonedDateTime(VarZonedDateTime::new(*dt, None))
            }
            ElementValue::Typed(value) => value.to_variable(),
        }
    }
}

impl TryInto<ElementValue> for &VariableValue {
    type Error = ConversionError;

    // INVARIANT: checked signed integer
    #[allow(clippy::expect_used)]
    fn try_into(self) -> Result<ElementValue, ConversionError> {
        match self {
            VariableValue::Null => Ok(ElementValue::Null),
            VariableValue::Bool(b) => Ok(ElementValue::Bool(*b)),
            VariableValue::Float(f) => Ok(ElementValue::Float(OrderedFloat(f64::from_bits(
                f.to_bits(),
            )))),
            VariableValue::Integer(i) if i.as_i64().is_some() => Ok(ElementValue::Integer(
                i.as_i64().expect("checked signed integer"),
            )),
            VariableValue::String(s) => Ok(ElementValue::String(Arc::from(s.as_str()))),
            VariableValue::List(l) => Ok(ElementValue::List(
                l.iter().map(|x| x.try_into()).collect::<Result<_, _>>()?,
            )),
            VariableValue::Object(o) => Ok(ElementValue::Object(o.try_into()?)),
            VariableValue::LocalDateTime(dt) => Ok(ElementValue::LocalDateTime(*dt)),
            VariableValue::ZonedDateTime(zdt) if zdt.timezone_name().is_none() => {
                Ok(ElementValue::ZonedDateTime(*zdt.datetime()))
            }
            value => TypedElementValue::from_variable(value)
                .map(|value| ElementValue::Typed(Box::new(value)))
                .map_err(|_| ConversionError {}),
        }
    }
}

impl TryInto<ElementValue> for VariableValue {
    type Error = ConversionError;

    fn try_into(self) -> Result<ElementValue, ConversionError> {
        (&self).try_into()
    }
}

/// Tag used inside JSON envelopes to preserve `ElementValue` datetime type
/// information across serialization round-trips.
/// This key is intentionally specific to minimize collisions with user data.
/// This envelope is for internal round-trips, not an external API shape.
const DRASI_TYPE_TAG: &str = "__drasi_v1_type__";
const DRASI_ENVELOPE_MARKER_TAG: &str = "__drasi_v1_envelope__";
const DRASI_ENVELOPE_MARKER_VALUE: &str = "drasi.element_value.datetime";
const DRASI_DATA_VALUE_MARKER: &str = "drasi.data-value";

fn typed_json(value: &DataValue) -> serde_json::Value {
    serde_json::json!({
        DRASI_ENVELOPE_MARKER_TAG: DRASI_DATA_VALUE_MARKER,
        "value": value,
    })
}

impl From<&ElementValue> for serde_json::Value {
    fn from(val: &ElementValue) -> Self {
        match val {
            ElementValue::Null => serde_json::Value::Null,
            ElementValue::Bool(b) => serde_json::Value::Bool(*b),
            ElementValue::Float(f) => serde_json::Number::from_f64(f.into_inner())
                .map(serde_json::Value::Number)
                .unwrap_or_else(|| typed_json(&DataValue::Float(f.0.to_bits()))),
            ElementValue::Integer(i) => serde_json::Value::Number(serde_json::Number::from(*i)),
            ElementValue::String(s) => serde_json::Value::String(s.to_string()),
            ElementValue::List(l) => serde_json::Value::Array(l.iter().map(|x| x.into()).collect()),
            ElementValue::Object(o) => serde_json::Value::Object(o.into()),
            ElementValue::LocalDateTime(dt) => {
                serde_json::json!({
                    DRASI_ENVELOPE_MARKER_TAG: DRASI_ENVELOPE_MARKER_VALUE,
                    DRASI_TYPE_TAG: "drasi.LocalDateTime",
                    "value": dt.to_string()
                })
            }
            ElementValue::ZonedDateTime(dt) => {
                serde_json::json!({
                    DRASI_ENVELOPE_MARKER_TAG: DRASI_ENVELOPE_MARKER_VALUE,
                    DRASI_TYPE_TAG: "drasi.ZonedDateTime",
                    "value": dt.to_rfc3339()
                })
            }
            ElementValue::Typed(value) => typed_json(value.as_data_value()),
        }
    }
}

/// A JSON number without loss: a signed 64-bit integer is `Integer`, a
/// larger unsigned one an unsigned typed value (never a rounded float), any
/// other number `Float`. `None` only for a number none of them can hold.
fn json_number(number: &serde_json::Number) -> Option<ElementValue> {
    if let Some(i) = number.as_i64() {
        Some(ElementValue::Integer(i))
    } else if let Some(i) = number.as_u64() {
        Some(ElementValue::Typed(Box::new(TypedElementValue(
            DataValue::Unsigned(i),
        ))))
    } else {
        number
            .as_f64()
            .map(|f| ElementValue::Float(OrderedFloat(f)))
    }
}

impl ElementValue {
    /// Converts a JSON payload received from outside Drasi (an HTTP body, a
    /// webhook, a bootstrap response, a mapped value). Numbers convert
    /// exactly as in `From<&serde_json::Value>` (an unsigned integer above
    /// `i64::MAX` stays exact), but an object is always an object: Drasi's
    /// internal date-time envelope is never decoded from external data.
    ///
    /// # Errors
    ///
    /// Returns [`ConversionError`](super::ConversionError) only for a number no
    /// element value can hold.
    pub fn from_external_json(value: &serde_json::Value) -> Result<Self, super::ConversionError> {
        Ok(match value {
            serde_json::Value::Null => ElementValue::Null,
            serde_json::Value::Bool(b) => ElementValue::Bool(*b),
            serde_json::Value::Number(n) => json_number(n).ok_or(super::ConversionError {})?,
            serde_json::Value::String(s) => ElementValue::String(Arc::from(s.as_str())),
            serde_json::Value::Array(items) => ElementValue::List(
                items
                    .iter()
                    .map(Self::from_external_json)
                    .collect::<Result<_, _>>()?,
            ),
            serde_json::Value::Object(object) => {
                let mut values = BTreeMap::new();
                for (key, value) in object {
                    values.insert(Arc::from(key.as_str()), Self::from_external_json(value)?);
                }
                ElementValue::Object(ElementPropertyMap { values })
            }
        })
    }
}

impl From<&serde_json::Value> for ElementValue {
    fn from(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => ElementValue::Null,
            serde_json::Value::Bool(b) => ElementValue::Bool(*b),
            serde_json::Value::Number(n) => json_number(n).unwrap_or(ElementValue::Null),
            serde_json::Value::String(s) => ElementValue::String(Arc::from(s.as_str())),
            serde_json::Value::Array(a) => ElementValue::List(a.iter().map(|x| x.into()).collect()),
            serde_json::Value::Object(o) => {
                // Check for tagged datetime envelope
                let has_internal_marker = o.get(DRASI_ENVELOPE_MARKER_TAG).and_then(|v| v.as_str())
                    == Some(DRASI_ENVELOPE_MARKER_VALUE);
                if has_internal_marker {
                    if let Some(type_tag) = o.get(DRASI_TYPE_TAG).and_then(|v| v.as_str()) {
                        if let Some(val_str) = o.get("value").and_then(|v| v.as_str()) {
                            match type_tag {
                                "drasi.LocalDateTime" => {
                                    if let Ok(dt) = NaiveDateTime::parse_from_str(
                                        val_str,
                                        "%Y-%m-%d %H:%M:%S%.f",
                                    ) {
                                        return ElementValue::LocalDateTime(dt);
                                    }
                                }
                                "drasi.ZonedDateTime" => {
                                    if let Ok(dt) = DateTime::parse_from_rfc3339(val_str) {
                                        return ElementValue::ZonedDateTime(dt);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                ElementValue::Object(o.into())
            }
        }
    }
}

impl TryInto<ElementPropertyMap> for &VariableValue {
    type Error = ConversionError;

    fn try_into(self) -> Result<ElementPropertyMap, ConversionError> {
        match self {
            VariableValue::Object(o) => {
                let mut values = BTreeMap::new();
                for (key, value) in o.iter() {
                    values.insert(Arc::from(key.as_str()), value.try_into()?);
                }
                Ok(ElementPropertyMap { values })
            }
            _ => Err(ConversionError {}),
        }
    }
}

/// The properties of a graph element, by name.
///
/// Indexing with a missing name yields [`ElementValue::Null`].
#[derive(Debug, Clone, Hash, Eq, PartialEq, Serialize, Deserialize)]
pub struct ElementPropertyMap {
    values: BTreeMap<Arc<str>, ElementValue>,
}

impl Default for ElementPropertyMap {
    fn default() -> Self {
        Self::new()
    }
}

impl ElementPropertyMap {
    /// Returns an empty map.
    pub fn new() -> Self {
        ElementPropertyMap {
            values: BTreeMap::new(),
        }
    }

    /// Returns the value of a property, if present.
    pub fn get(&self, key: &str) -> Option<&ElementValue> {
        self.values.get(key)
    }

    /// Sets the value of a property.
    pub fn insert(&mut self, key: &str, value: ElementValue) {
        self.values.insert(Arc::from(key), value);
    }

    /// Returns whether the property is present.
    pub fn contains_key(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// Adds the properties of `other` that this map does not have.
    pub fn merge(&mut self, other: &ElementPropertyMap) {
        for (key, value) in other.values.iter() {
            self.values
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
    }

    /// Adds properties missing from this map, except names in `removed`.
    pub fn merge_except(&mut self, other: &ElementPropertyMap, removed: &BTreeSet<String>) {
        for (key, value) in other.values.iter() {
            if !removed.contains(&**key) {
                self.values
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
            }
        }
    }

    /// Returns an iterator applying `f` to every name and value, in name order.
    pub fn map_iter<'a, T>(
        &'a self,
        f: impl Fn(&'a Arc<str>, &'a ElementValue) -> T + 'a,
    ) -> impl Iterator<Item = T> + 'a {
        self.values.iter().map(move |(k, v)| f(k, v))
    }
}

impl Index<&str> for ElementPropertyMap {
    type Output = ElementValue;

    fn index(&self, key: &str) -> &Self::Output {
        static NULL: ElementValue = ElementValue::Null;
        match self.values.get(key) {
            Some(value) => value,
            None => &NULL,
        }
    }
}

impl IndexMut<&str> for ElementPropertyMap {
    fn index_mut(&mut self, key: &str) -> &mut Self::Output {
        self.values
            .entry(Arc::from(key))
            .or_insert_with(|| ElementValue::Null)
    }
}

impl TryFrom<&BTreeMap<String, VariableValue>> for ElementPropertyMap {
    type Error = ConversionError;

    fn try_from(map: &BTreeMap<String, VariableValue>) -> Result<Self, Self::Error> {
        let mut values = BTreeMap::new();
        for (key, value) in map.iter() {
            values.insert(Arc::from(key.as_str()), value.try_into()?);
        }
        Ok(ElementPropertyMap { values })
    }
}

impl TryFrom<BTreeMap<String, VariableValue>> for ElementPropertyMap {
    type Error = ConversionError;

    fn try_from(map: BTreeMap<String, VariableValue>) -> Result<Self, Self::Error> {
        let mut values = BTreeMap::new();
        for (key, value) in map {
            values.insert(Arc::from(key.as_str()), value.try_into()?);
        }
        Ok(ElementPropertyMap { values })
    }
}

impl From<BTreeMap<String, ElementValue>> for ElementPropertyMap {
    fn from(map: BTreeMap<String, ElementValue>) -> Self {
        let mut values = BTreeMap::new();
        for (key, value) in map {
            values.insert(Arc::from(key.as_str()), value);
        }
        ElementPropertyMap { values }
    }
}

impl From<&ElementPropertyMap> for serde_json::Map<String, serde_json::Value> {
    fn from(val: &ElementPropertyMap) -> Self {
        val.values
            .iter()
            .map(|(k, v)| (k.to_string(), v.into()))
            .collect()
    }
}

impl From<&serde_json::Map<String, serde_json::Value>> for ElementPropertyMap {
    fn from(map: &serde_json::Map<String, serde_json::Value>) -> Self {
        let mut values = BTreeMap::new();
        for (key, value) in map.iter() {
            values.insert(Arc::from(key.as_str()), value.into());
        }
        ElementPropertyMap { values }
    }
}

impl From<serde_json::Value> for ElementPropertyMap {
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::Object(o) => (&o).into(),
            _ => ElementPropertyMap::new(),
        }
    }
}

impl From<&serde_json::Value> for ElementPropertyMap {
    fn from(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Object(o) => o.into(),
            _ => ElementPropertyMap::new(),
        }
    }
}

#[cfg(test)]
mod tests;
