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

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use core::fmt::{self, Debug, Display};
use drasi_query_ast::ast::Expression as AstExpression;
use duration::Duration;
use float::Float;
use index::Index;
use integer::Integer;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    hash::{Hash, Hasher},
    sync::Arc,
};
use zoned_datetime::ZonedDateTime;
use zoned_time::ZonedTime;

use crate::models::{Element, ElementMetadata, ElementReference};

/// A value a query expression evaluates to: a Cypher/GQL value, a graph
/// element or an evaluation marker.
///
/// Equality is structural, with numeric values compared across [`Integer`] and
/// [`Float`]; [`VariableValue::eq_for_groupby`] and
/// [`VariableValue::hash_for_groupby`] define grouping identity. Only the
/// JSON-like variants and the date and local-time variants serialize.
#[allow(clippy::derived_hash_with_manual_eq)]
#[derive(Clone, Hash, Eq, Default)]
pub enum VariableValue {
    /// The null value.
    #[default]
    Null,
    /// A boolean.
    Bool(bool),
    /// A floating-point number.
    Float(Float),
    /// An integer.
    Integer(Integer),
    /// A string.
    String(String),
    /// A list of values.
    List(Vec<VariableValue>),
    /// A map from keys to values, ordered by key.
    Object(BTreeMap<String, VariableValue>), //Do we need our own map type?

    /// A calendar date without a time zone.
    Date(NaiveDate), //NaiveDate does not support TimeZone, which is consistent with Neo4j's documentation
    /// A time of day without a time zone.
    LocalTime(NaiveTime),
    /// A time of day with a UTC offset.
    ZonedTime(ZonedTime),
    /// A date and time without a time zone.
    LocalDateTime(NaiveDateTime), // no timezone info
    /// A date and time with a time zone.
    ZonedDateTime(ZonedDateTime),
    /// A duration.
    Duration(Duration),
    /// An unevaluated query expression, passed to a function that evaluates it.
    Expression(AstExpression),
    /// A list slice range.
    ListRange(ListRange),
    /// A graph element (node or relation).
    Element(Arc<Element>),
    /// The metadata of a graph element.
    ElementMetadata(ElementMetadata),
    /// A reference to a graph element.
    ElementReference(ElementReference),
    /// A result that is not available yet: a future function is waiting for a
    /// later evaluation, and the row is held back until then.
    Awaiting,
}

impl From<VariableValue> for Value {
    fn from(val: VariableValue) -> Self {
        match val {
            VariableValue::Null => Value::Null,
            VariableValue::Bool(b) => Value::Bool(b),
            VariableValue::Float(f) => Value::Number(f.into()),
            VariableValue::Integer(i) => Value::Number(i.into()),
            VariableValue::String(s) => Value::String(s),
            VariableValue::List(l) => Value::Array(l.into_iter().map(|x| x.into()).collect()),
            VariableValue::Object(o) => {
                Value::Object(o.into_iter().map(|(k, v)| (k, v.into())).collect())
            }
            VariableValue::Date(d) => Value::String(d.to_string()),
            VariableValue::LocalTime(t) => Value::String(t.to_string()),
            VariableValue::ZonedTime(t) => Value::String(t.to_string()),
            VariableValue::LocalDateTime(t) => Value::String(t.to_string()),
            VariableValue::ZonedDateTime(t) => Value::String(t.to_string()),
            VariableValue::Duration(d) => Value::String(d.to_string()),
            VariableValue::Expression(e) => Value::String(format!("{e:?}")),
            VariableValue::ListRange(r) => Value::String(r.to_string()),
            VariableValue::Element(e) => e.as_ref().into(),
            VariableValue::ElementMetadata(m) => Value::String(m.to_string()),
            VariableValue::ElementReference(r) => Value::String(r.to_string()),
            VariableValue::Awaiting => Value::String("Awaiting".to_string()),
        }
    }
}

/// A list slice range, `start..end`.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ListRange {
    /// The first index of the range.
    pub start: RangeBound,
    /// The end of the range, exclusive.
    pub end: RangeBound,
}

impl Display for ListRange {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// One bound of a [`ListRange`].
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum RangeBound {
    /// A list index; negative counts from the end.
    Index(i64),
    /// No bound: the start or end of the list.
    Unbounded,
}

impl Display for RangeBound {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RangeBound::Index(i) => write!(f, "{i}"),
            RangeBound::Unbounded => write!(f, "..."),
        }
    }
}

impl VariableValue {
    /// Returns the list element or object entry at `index`, if present.
    pub fn get<I: Index>(&self, index: I) -> Option<&VariableValue> {
        index.index_into(self)
    }

    /// Returns a mutable reference to the list element or object entry at
    /// `index`, if present.
    pub fn get_mut<I: Index>(&mut self, index: I) -> Option<&mut VariableValue> {
        index.index_into_mut(self)
    }

    /// Returns the map of an [`Object`](VariableValue::Object).
    pub fn as_object(&self) -> Option<&BTreeMap<String, VariableValue>> {
        match self {
            VariableValue::Object(map) => Some(map),
            _ => None,
        }
    }

    /// Returns the mutable map of an [`Object`](VariableValue::Object).
    pub fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, VariableValue>> {
        match self {
            VariableValue::Object(map) => Some(map),
            _ => None,
        }
    }

    /// Returns whether the value is an [`Object`](VariableValue::Object).
    pub fn is_object(&self) -> bool {
        self.as_object().is_some()
    }

    /// Returns the values of a [`List`](VariableValue::List).
    pub fn as_array(&self) -> Option<&Vec<VariableValue>> {
        match self {
            VariableValue::List(list) => Some(list),
            _ => None,
        }
    }

    /// Returns the mutable values of a [`List`](VariableValue::List).
    pub fn as_array_mut(&mut self) -> Option<&mut Vec<VariableValue>> {
        match self {
            VariableValue::List(list) => Some(list),
            _ => None,
        }
    }

    /// Returns whether the value is a [`List`](VariableValue::List).
    pub fn is_array(&self) -> bool {
        self.as_array().is_some()
    }

    /// Returns the text of a [`String`](VariableValue::String).
    pub fn as_str(&self) -> Option<&str> {
        match self {
            VariableValue::String(s) => Some(s),
            _ => None,
        }
    }

    /// Returns whether the value is a [`String`](VariableValue::String).
    pub fn is_string(&self) -> bool {
        self.as_str().is_some()
    }

    /// Returns whether the value is an [`Integer`](VariableValue::Integer) or a
    /// [`Float`](VariableValue::Float).
    pub fn is_number(&self) -> bool {
        matches!(*self, VariableValue::Integer(_) | VariableValue::Float(_))
    }

    /// Returns whether the value is an integer that fits in an `i64`.
    pub fn is_i64(&self) -> bool {
        match self {
            VariableValue::Integer(n) => n.is_i64(),
            _ => false,
        }
    }

    /// Returns whether the value is a float that fits in an `f64`.
    pub fn is_f64(&self) -> bool {
        match self {
            VariableValue::Float(n) => n.is_f64(),
            _ => false,
        }
    }

    /// Returns whether the value is an integer that fits in a `u64`.
    pub fn is_u64(&self) -> bool {
        match self {
            VariableValue::Integer(n) => n.is_u64(),
            _ => false,
        }
    }

    /// Returns an integer as an `i64`, if it fits.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            VariableValue::Integer(n) => n.as_i64(),
            _ => None,
        }
    }

    /// Returns a float, or an integer converted to `f64`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            VariableValue::Float(n) => n.as_f64(),
            VariableValue::Integer(n) => n.as_i64().map(|n| n as f64),
            _ => None,
        }
    }

    /// Returns an integer as a `u64`, if it fits.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            VariableValue::Integer(n) => n.as_u64(),
            _ => None,
        }
    }

    /// Returns the value of a [`Bool`](VariableValue::Bool).
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            VariableValue::Bool(b) => Some(b),
            _ => None,
        }
    }

    /// Returns whether the value is a [`Bool`](VariableValue::Bool).
    pub fn is_boolean(&self) -> bool {
        self.as_bool().is_some()
    }

    /// Returns `Some(())` for [`Null`](VariableValue::Null).
    pub fn as_null(&self) -> Option<()> {
        match *self {
            VariableValue::Null => Some(()),
            _ => None,
        }
    }

    /// Returns whether the value is [`Null`](VariableValue::Null).
    pub fn is_null(&self) -> bool {
        self.as_null().is_some()
    }

    /// Returns the date of a [`Date`](VariableValue::Date).
    pub fn as_date(&self) -> Option<NaiveDate> {
        match *self {
            VariableValue::Date(d) => Some(d),
            _ => None,
        }
    }

    /// Returns whether the value is a [`Date`](VariableValue::Date).
    pub fn is_date(&self) -> bool {
        self.as_date().is_some()
    }

    /// Returns the time of a [`LocalTime`](VariableValue::LocalTime).
    pub fn as_local_time(&self) -> Option<NaiveTime> {
        match *self {
            VariableValue::LocalTime(t) => Some(t),
            _ => None,
        }
    }

    /// Returns the time of a [`ZonedTime`](VariableValue::ZonedTime).
    pub fn as_time(&self) -> Option<ZonedTime> {
        match self {
            VariableValue::ZonedTime(t) => Some(*t),
            _ => None,
        }
    }

    /// Returns the date and time of a
    /// [`LocalDateTime`](VariableValue::LocalDateTime).
    pub fn as_local_date_time(&self) -> Option<NaiveDateTime> {
        match *self {
            VariableValue::LocalDateTime(t) => Some(t),
            _ => None,
        }
    }

    /// Returns the date and time of a
    /// [`ZonedDateTime`](VariableValue::ZonedDateTime).
    pub fn as_zoned_date_time(&self) -> Option<ZonedDateTime> {
        match self {
            VariableValue::ZonedDateTime(t) => Some(t.clone()),
            _ => None,
        }
    }

    /// Returns the `year`, `month` or `day` of a [`Date`](VariableValue::Date) as
    /// text; `None` for another property or value.
    pub fn get_date_property(&self, property: String) -> Option<String> {
        if self.is_date() {
            match property.as_str() {
                "year" => Some(match self.as_date() {
                    Some(date) => date.year().to_string(),
                    None => return None,
                }),
                "month" => Some(match self.as_date() {
                    Some(date) => date.month().to_string(),
                    None => return None,
                }),
                "day" => Some(match self.as_date() {
                    Some(date) => date.day().to_string(),
                    None => return None,
                }),
                _ => None,
            }
        } else {
            None
        }
    }

    /// Returns the duration of a [`Duration`](VariableValue::Duration).
    pub fn as_duration(&self) -> Option<Duration> {
        match self {
            VariableValue::Duration(d) => Some(d.clone()),
            _ => None,
        }
    }

    /// Returns the expression of an [`Expression`](VariableValue::Expression).
    pub fn as_expression(&self) -> Option<AstExpression> {
        match self {
            VariableValue::Expression(e) => Some(e.clone()),
            _ => None,
        }
    }

    /// Returns the range of a [`ListRange`](VariableValue::ListRange).
    pub fn as_list_range(&self) -> Option<ListRange> {
        match self {
            VariableValue::ListRange(r) => Some(r.clone()),
            _ => None,
        }
    }

    /// Looks up a nested value by JSON Pointer (RFC 6901), through objects and
    /// lists.
    ///
    /// An empty pointer returns the value itself; a pointer that does not start
    /// with `/` or does not resolve returns `None`.
    pub fn pointer(&self, pointer: &str) -> Option<&VariableValue> {
        if pointer.is_empty() {
            return Some(self);
        }
        if !pointer.starts_with('/') {
            return None;
        }
        pointer
            .split('/')
            .skip(1)
            .map(|x| x.replace("~1", "/").replace("~0", "~"))
            .try_fold(self, |target, token| match target {
                VariableValue::Object(map) => map.get(&token),
                VariableValue::List(list) => parse_index(&token).and_then(|x| list.get(x)),
                _ => None,
            })
    }

    /// Hashes the identity compared by `eq_for_groupby`, including nested values.
    ///
    /// Exactly integral floats use the equivalent integer's grouping hash; integers are
    /// never rounded through `f64`. Elements use their stable reference.
    pub fn hash_for_groupby<H: Hasher>(&self, state: &mut H) {
        match self {
            VariableValue::Element(element) => element.reference().hash(state),
            VariableValue::Integer(value) => {
                std::mem::discriminant(self).hash(state);
                value.hash_for_groupby(state);
            }
            VariableValue::Float(value) => match value.as_integer_exact() {
                Some(integer) => VariableValue::Integer(integer).hash_for_groupby(state),
                None => self.hash(state),
            },
            VariableValue::List(values) => {
                std::mem::discriminant(self).hash(state);
                values.len().hash(state);
                for value in values {
                    value.hash_for_groupby(state);
                }
            }
            VariableValue::Object(values) => {
                std::mem::discriminant(self).hash(state);
                values.len().hash(state);
                for (key, value) in values {
                    key.hash(state);
                    value.hash_for_groupby(state);
                }
            }
            _ => self.hash(state),
        }
    }

    /// Compares grouping identities, paired with `hash_for_groupby`.
    ///
    /// Elements compare by reference, not mutable properties. Numeric equality
    /// is exact: an integral float shares an integer's group only when conversion
    /// loses no information. Lists/objects apply these rules recursively.
    /// Grouping-equal values must hash equally in every index/output path.
    pub fn eq_for_groupby(&self, other: &Self) -> bool {
        match (self, other) {
            (VariableValue::Element(left), VariableValue::Element(right)) => {
                left.reference() == right.reference()
            }
            (VariableValue::Integer(integer), VariableValue::Float(float))
            | (VariableValue::Float(float), VariableValue::Integer(integer)) => {
                float.as_integer_exact().as_ref() == Some(integer)
            }
            (VariableValue::Float(left), VariableValue::Float(right)) => left.eq_for_groupby(right),
            (VariableValue::List(left), VariableValue::List(right)) => {
                left.len() == right.len()
                    && left.iter().zip(right).all(|(a, b)| a.eq_for_groupby(b))
            }
            (VariableValue::Object(left), VariableValue::Object(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right)
                        .all(|((ak, av), (bk, bv))| ak == bk && av.eq_for_groupby(bv))
            }
            _ => self == other,
        }
    }
}

fn parse_index(s: &str) -> Option<usize> {
    if s.starts_with('+') || (s.starts_with('0') && s.len() != 1) {
        return None;
    }
    s.parse().ok()
}

impl Debug for VariableValue {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        match self {
            VariableValue::Null => formatter.write_str("Null"),
            VariableValue::Bool(boolean) => write!(formatter, "Bool({boolean})"),
            VariableValue::Integer(integer) => write!(formatter, "Integer({integer})"),
            VariableValue::Float(float) => write!(formatter, "Float({float})"),
            VariableValue::String(string) => write!(formatter, "String({string:?})"),
            VariableValue::List(vec) => {
                let _ = formatter.write_str("List ");
                Debug::fmt(vec, formatter)
            }
            VariableValue::Object(map) => {
                let _ = formatter.write_str("Object ");
                Debug::fmt(map, formatter)
            }
            VariableValue::Date(date) => write!(formatter, "Date({date})"),
            VariableValue::LocalTime(time) => write!(formatter, "LocalTime({time})"),
            VariableValue::ZonedTime(time) => write!(formatter, "Time({time})"),
            VariableValue::LocalDateTime(time) => write!(formatter, "LocalDateTime({time})"),
            VariableValue::ZonedDateTime(time) => write!(formatter, "ZonedDateTime({time})"),
            VariableValue::Duration(duration) => write!(formatter, "Duration({duration})"),
            VariableValue::Expression(expression) => {
                write!(formatter, "Expression({expression:?})")
            }
            VariableValue::ListRange(range) => write!(formatter, "ListRange({range:?})"),
            VariableValue::Element(element) => write!(formatter, "Element({element:?})"),
            VariableValue::ElementMetadata(metadata) => {
                write!(formatter, "ElementMetadata({metadata:?})")
            }
            VariableValue::ElementReference(reference) => {
                write!(formatter, "ElementReference({reference:?})")
            }
            VariableValue::Awaiting => write!(formatter, "Awaiting"),
        }
    }
}

impl Display for VariableValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self {
            VariableValue::Null => write!(f, "null"),
            VariableValue::Bool(b) => write!(f, "{b}"),
            VariableValue::Integer(i) => write!(f, "{i}"),
            VariableValue::Float(fl) => write!(f, "{fl}"),
            VariableValue::String(s) => write!(f, "{s}"),
            VariableValue::List(l) => {
                let mut first = true;
                write!(f, "[")?;
                for item in l {
                    if first {
                        first = false;
                    } else {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            VariableValue::Object(o) => {
                let mut first = true;
                write!(f, "{{")?;
                for (key, value) in o {
                    if first {
                        first = false;
                    } else {
                        write!(f, ", ")?;
                    }
                    write!(f, "{key}: {value}")?;
                }
                write!(f, "}}")
            }
            VariableValue::Date(d) => write!(f, "{d}"),
            VariableValue::LocalTime(t) => write!(f, "{t}"),
            VariableValue::ZonedTime(t) => write!(f, "{t}"),
            VariableValue::LocalDateTime(t) => write!(f, "{t}"),
            VariableValue::ZonedDateTime(t) => write!(f, "{t}"),
            VariableValue::Duration(d) => write!(f, "{d}"),
            VariableValue::Expression(e) => write!(f, "{e:?}"),
            VariableValue::ListRange(r) => write!(f, "{r}"),
            VariableValue::Element(e) => write!(f, "{e:?}"),
            VariableValue::ElementMetadata(m) => write!(f, "{m}"),
            VariableValue::ElementReference(r) => write!(f, "{r}"),
            VariableValue::Awaiting => write!(f, "Awaiting"),
        }
    }
}

/// JSON deserialization of [`VariableValue`].
pub mod de;
/// The [`Duration`] value type.
pub mod duration;
/// The [`Float`] value type.
pub mod float;
mod from;
mod index;
/// The [`Integer`] value type.
pub mod integer;
mod partial_eq;
/// Serde serialization of [`VariableValue`]; variants without a serialized
/// form return an error.
pub mod ser;
/// The [`ZonedDateTime`] value type.
pub mod zoned_datetime;
/// The [`ZonedTime`] value type.
pub mod zoned_time;
