// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The values of properties, as an author sees them.

use std::{
    collections::{BTreeMap, HashMap},
    ops::Index,
};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use drasi_core_types::{
    data_value::DataValue,
    models::{ElementPropertyMap, ElementValue, TypedElementValue},
};
use ref_cast::RefCast;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value as Json};

use super::{
    outside::{plain, plain_object},
    state::is_stored,
    GraphTime, SourceTime,
};

/// The value of a property.
///
/// It has the two written forms of a [`super::Change`]. In the state of a component it
/// keeps its type. Everywhere else, such as in the body of a request, it is plain JSON:
/// a number, a text, true or false, a list, an object or null, with a date as an
/// RFC 3339 text. Made with [`IntoValue`]. Code that works with the query engine gets
/// the engine's value with `as_ref`.
#[derive(Debug, Clone, Default, PartialEq, RefCast)]
#[repr(transparent)]
pub struct Value(ElementValue);

impl Value {
    /// Returns whether the value is null.
    pub fn is_null(&self) -> bool {
        self.0 == ElementValue::Null
    }

    /// The value as a number. A large whole number can lose its last digits here, and
    /// not in [`Self::whole_number`].
    pub fn number(&self) -> Option<f64> {
        match &self.0 {
            ElementValue::Integer(value) => Some(*value as f64),
            ElementValue::Float(value) => Some(value.into_inner()),
            ElementValue::Typed(value) => match value.as_data_value() {
                DataValue::Unsigned(value) => Some(*value as f64),
                _ => None,
            },
            _ => None,
        }
    }

    /// The value as a whole number. A number with a fraction, and one that does not
    /// fit, gives none.
    pub fn whole_number(&self) -> Option<i64> {
        match &self.0 {
            ElementValue::Integer(value) => Some(*value),
            _ => None,
        }
    }

    /// The value as text.
    pub fn text(&self) -> Option<&str> {
        match &self.0 {
            ElementValue::String(value) => Some(value),
            _ => None,
        }
    }

    /// A value that is true or false.
    pub fn boolean(&self) -> Option<bool> {
        match &self.0 {
            ElementValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The value as a date and time with its offset from UTC. One that has no offset
    /// gives none.
    pub fn date_time(&self) -> Option<DateTime<FixedOffset>> {
        match &self.0 {
            ElementValue::ZonedDateTime(value) => Some(*value),
            ElementValue::Typed(value) => match value.as_data_value() {
                DataValue::ZonedDateTime(value, _) => Some(*value),
                _ => None,
            },
            _ => None,
        }
    }
}

impl AsRef<ElementValue> for Value {
    fn as_ref(&self) -> &ElementValue {
        &self.0
    }
}

impl From<ElementValue> for Value {
    fn from(value: ElementValue) -> Self {
        Self(value)
    }
}

impl From<&Value> for Json {
    fn from(value: &Value) -> Self {
        plain(&value.0)
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if is_stored() {
            self.0.serialize(serializer)
        } else {
            plain(&self.0).serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if is_stored() {
            return ElementValue::deserialize(deserializer).map(Self);
        }
        let json = Json::deserialize(deserializer)?;
        from_outside(&json).map_err(de::Error::custom)
    }
}

/// JSON from outside: a text in it that looks like a date stays a text, and an object
/// stays an object.
fn from_outside(json: &Json) -> Result<Value, String> {
    let value = ElementValue::from_external_json(json);
    value.map(Value).map_err(|error| error.to_string())
}

/// The properties of a node, a relation or a row, by name. They have the two written
/// forms of a [`Value`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Properties(ElementPropertyMap);

impl Properties {
    /// A property.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name).map(Value::ref_cast)
    }

    /// Every property with its name, in the order of the names.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0
            .map_iter(|name, value| (&**name, Value::ref_cast(value)))
    }

    pub(super) fn set(&mut self, name: &str, value: Value) {
        self.0.insert(name, value.0);
    }

    pub(super) fn set_from_outside(&mut self, name: &str, json: &Json) -> Result<(), String> {
        self.set(name, from_outside(json)?);
        Ok(())
    }

    /// The properties as plain JSON.
    pub(super) fn plain(&self) -> Map<String, Json> {
        plain_object(&self.0)
    }
}

/// A name that is not there gives null.
impl Index<&str> for Properties {
    type Output = Value;

    fn index(&self, name: &str) -> &Value {
        Value::ref_cast(&self.0[name])
    }
}

impl AsRef<ElementPropertyMap> for Properties {
    fn as_ref(&self) -> &ElementPropertyMap {
        &self.0
    }
}

impl From<ElementPropertyMap> for Properties {
    fn from(properties: ElementPropertyMap) -> Self {
        Self(properties)
    }
}

impl From<&Properties> for Map<String, Json> {
    fn from(properties: &Properties) -> Self {
        properties.plain()
    }
}

impl Serialize for Properties {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if is_stored() {
            self.0.serialize(serializer)
        } else {
            self.plain().serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for Properties {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if is_stored() {
            return ElementPropertyMap::deserialize(deserializer).map(Self);
        }
        let mut properties = Self::default();
        for (name, json) in &Map::deserialize(deserializer)? {
            let set = properties.set_from_outside(name, json);
            set.map_err(|error| de::Error::custom(format!("`{name}`: {error}")))?;
        }
        Ok(properties)
    }
}

/// What a Rust value becomes as a property of a node, a relation or a row.
pub trait IntoValue {
    /// Makes the property value.
    fn into_value(self) -> Value;
}

impl IntoValue for Value {
    fn into_value(self) -> Value {
        self
    }
}

/// A value of the query engine.
impl IntoValue for ElementValue {
    fn into_value(self) -> Value {
        Value(self)
    }
}

macro_rules! integers {
    ($($integer:ty)*) => {$(
        impl IntoValue for $integer {
            fn into_value(self) -> Value {
                ElementValue::from(&Json::from(self)).into()
            }
        }
    )*};
}
integers!(i8 i16 i32 i64 isize u8 u16 u32 u64 usize);

impl IntoValue for f64 {
    fn into_value(self) -> Value {
        Value(ElementValue::Float(self.into()))
    }
}

impl IntoValue for f32 {
    fn into_value(self) -> Value {
        f64::from(self).into_value()
    }
}

impl IntoValue for bool {
    fn into_value(self) -> Value {
        Value(ElementValue::Bool(self))
    }
}

impl IntoValue for &str {
    fn into_value(self) -> Value {
        Value(ElementValue::String(self.into()))
    }
}

impl IntoValue for String {
    fn into_value(self) -> Value {
        Value(ElementValue::String(self.into()))
    }
}

impl IntoValue for &String {
    fn into_value(self) -> Value {
        self.as_str().into_value()
    }
}

impl IntoValue for Json {
    fn into_value(self) -> Value {
        // Only a number that no value can hold is refused, and it becomes null.
        from_outside(&self).unwrap_or_default()
    }
}

impl IntoValue for NaiveDate {
    fn into_value(self) -> Value {
        match TypedElementValue::try_from(DataValue::Date(self)) {
            Ok(date) => Value(ElementValue::Typed(Box::new(date))),
            Err(_) => self.to_string().into_value(),
        }
    }
}

impl IntoValue for NaiveDateTime {
    fn into_value(self) -> Value {
        Value(ElementValue::LocalDateTime(self))
    }
}

impl IntoValue for DateTime<FixedOffset> {
    fn into_value(self) -> Value {
        Value(ElementValue::ZonedDateTime(self))
    }
}

impl IntoValue for DateTime<Utc> {
    fn into_value(self) -> Value {
        Value(ElementValue::ZonedDateTime(self.fixed_offset()))
    }
}

macro_rules! times {
    ($($time:ty)*) => {$(
        /// A date and time in UTC.
        impl IntoValue for $time {
            fn into_value(self) -> Value {
                let millis = i64::try_from(self.as_millis()).ok();
                let time = millis.and_then(DateTime::from_timestamp_millis);
                time.unwrap_or(DateTime::<Utc>::MAX_UTC).into_value()
            }
        }
    )*};
}
times!(GraphTime SourceTime);

impl<K: AsRef<str>, V: IntoValue> IntoValue for BTreeMap<K, V> {
    fn into_value(self) -> Value {
        object(self)
    }
}

impl<K: AsRef<str>, V: IntoValue, S> IntoValue for HashMap<K, V, S> {
    fn into_value(self) -> Value {
        object(self)
    }
}

fn object<K: AsRef<str>, V: IntoValue>(map: impl IntoIterator<Item = (K, V)>) -> Value {
    let mut object = ElementPropertyMap::new();
    for (name, value) in map {
        object.insert(name.as_ref(), value.into_value().0);
    }
    Value(ElementValue::Object(object))
}

impl<T: IntoValue> IntoValue for Option<T> {
    fn into_value(self) -> Value {
        self.map_or_else(Value::default, T::into_value)
    }
}

impl<T: IntoValue> IntoValue for Vec<T> {
    fn into_value(self) -> Value {
        let values = self.into_iter().map(|value| value.into_value().0);
        Value(ElementValue::List(values.collect()))
    }
}
