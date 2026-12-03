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

//! Lossless, serializable representation of every [`VariableValue`].
//!
//! `VariableValue`'s own JSON serialization erases types or rejects values, so
//! graph and query publishers use [`DataValue`] instead. It keeps integer sign,
//! temporal zone metadata, element identities, list ranges and expression-valued
//! results. Float payloads are stored as raw IEEE-754 bits, so signed zero,
//! infinities and NaN payloads survive unchanged. This module only converts
//! data; it never evaluates expressions or parses query text.

use std::{collections::BTreeMap, sync::Arc};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use drasi_query_ast::ast::{
    self, BinaryExpression as Binary, Expression, Literal, UnaryExpression as Unary,
};
use serde::{Deserialize, Serialize};

use crate::{
    evaluation::variable_value::{
        duration::Duration, float::Float, integer::Integer, zoned_datetime::ZonedDateTime,
        zoned_time::ZonedTime, ListRange, RangeBound, VariableValue,
    },
    models::{Element, ElementMetadata, ElementReference},
};

/// A value that cannot be converted to or from [`DataValue`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, thiserror::Error)]
pub enum DataValueError {
    /// The integer fits neither `u64` nor `i64`.
    #[error("invalid query integer")]
    InvalidInteger,
    /// The UTC offset is out of range.
    #[error("invalid fixed offset")]
    InvalidFixedOffset,
    /// The duration's nanosecond remainder is not below one second.
    #[error("invalid duration remainder")]
    InvalidDurationRemainder,
    /// The duration does not fit a [`chrono::Duration`].
    #[error("duration is out of range")]
    DurationOutOfRange,
    /// The binary operator tag is unknown.
    #[error("invalid binary expression tag")]
    InvalidBinaryTag(u8),
    /// The unary operator tag is unknown.
    #[error("invalid unary expression tag")]
    InvalidUnaryTag(u8),
    /// The function position does not fit `usize` on this platform.
    #[error("function position {0} does not fit this platform")]
    PositionOutOfRange(u64),
}

/// Lossless data form of a [`VariableValue`].
///
/// Integers up to `u64::MAX` use `Unsigned`; only negative integers use
/// `Signed`. `Float` holds [`Float::to_bits`] verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataValue {
    /// The null value.
    Null,
    /// A boolean.
    Bool(bool),
    /// A negative integer.
    Signed(i64),
    /// A non-negative integer.
    Unsigned(u64),
    /// Raw IEEE-754 bits, including signed zero, infinities and NaN payloads.
    Float(u64),
    /// A string.
    String(String),
    /// A list of values.
    List(Vec<DataValue>),
    /// A map from keys to values.
    Object(BTreeMap<String, DataValue>),
    /// A calendar date.
    Date(NaiveDate),
    /// A time of day without a time zone.
    LocalTime(NaiveTime),
    /// Local time and its offset in seconds east of UTC.
    ZonedTime(NaiveTime, i32),
    /// A date and time without a time zone.
    LocalDateTime(NaiveDateTime),
    /// Instant plus the optional original timezone name.
    ZonedDateTime(DateTime<FixedOffset>, Option<String>),
    /// A duration: an exact part and calendar years and months.
    Duration {
        /// Whole seconds of the exact part.
        seconds: i64,
        /// Nanosecond remainder of the exact part, below one second in magnitude.
        nanos: i32,
        /// Calendar years.
        years: i64,
        /// Calendar months.
        months: i64,
    },
    /// List range bounds; `None` is unbounded.
    Range(Option<i64>, Option<i64>),
    /// A graph element.
    Element(Element),
    /// The metadata of a graph element.
    Metadata(ElementMetadata),
    /// A reference to a graph element.
    Reference(ElementReference),
    /// An unevaluated query expression.
    Expression(DataExpression),
    /// A result that is not available yet (see [`VariableValue::Awaiting`]).
    Awaiting,
}

impl DataValue {
    /// Converts a query value into its lossless data form.
    ///
    /// # Errors
    ///
    /// Returns [`DataValueError::InvalidInteger`] for an integer that fits
    /// neither `u64` nor `i64`.
    pub fn encode(value: &VariableValue) -> Result<Self, DataValueError> {
        Ok(match value {
            VariableValue::Null => Self::Null,
            VariableValue::Bool(value) => Self::Bool(*value),
            VariableValue::Integer(value) => {
                if let Some(value) = value.as_u64() {
                    Self::Unsigned(value)
                } else {
                    Self::Signed(value.as_i64().ok_or(DataValueError::InvalidInteger)?)
                }
            }
            VariableValue::Float(value) => Self::Float(value.to_bits()),
            VariableValue::String(value) => Self::String(value.clone()),
            VariableValue::List(values) => {
                Self::List(values.iter().map(Self::encode).collect::<Result<_, _>>()?)
            }
            VariableValue::Object(values) => Self::Object(encode_variables(values)?),
            VariableValue::Date(value) => Self::Date(*value),
            VariableValue::LocalTime(value) => Self::LocalTime(*value),
            VariableValue::ZonedTime(value) => {
                Self::ZonedTime(*value.time(), value.offset().local_minus_utc())
            }
            VariableValue::LocalDateTime(value) => Self::LocalDateTime(*value),
            VariableValue::ZonedDateTime(value) => {
                Self::ZonedDateTime(*value.datetime(), value.timezone_name().clone())
            }
            VariableValue::Duration(value) => Self::Duration {
                seconds: value.duration().num_seconds(),
                nanos: value.duration().subsec_nanos(),
                years: *value.year(),
                months: *value.month(),
            },
            VariableValue::ListRange(value) => {
                let bound = |bound: &RangeBound| match bound {
                    RangeBound::Index(value) => Some(*value),
                    RangeBound::Unbounded => None,
                };
                Self::Range(bound(&value.start), bound(&value.end))
            }
            VariableValue::Element(value) => Self::Element(value.as_ref().clone()),
            VariableValue::ElementMetadata(value) => Self::Metadata(value.clone()),
            VariableValue::ElementReference(value) => Self::Reference(value.clone()),
            VariableValue::Expression(value) => Self::Expression(DataExpression::encode(value)),
            VariableValue::Awaiting => Self::Awaiting,
        })
    }

    /// Rebuilds the query value.
    ///
    /// # Errors
    ///
    /// Returns a [`DataValueError`] for data no valid query value can hold: an
    /// out-of-range offset or duration, or an unknown expression tag.
    pub fn decode(self) -> Result<VariableValue, DataValueError> {
        Ok(match self {
            Self::Null => VariableValue::Null,
            Self::Bool(value) => VariableValue::Bool(value),
            Self::Signed(value) => VariableValue::Integer(Integer::from(value)),
            Self::Unsigned(value) => VariableValue::Integer(Integer::from(value)),
            Self::Float(bits) => VariableValue::Float(Float::from(f64::from_bits(bits))),
            Self::String(value) => VariableValue::String(value),
            Self::List(values) => VariableValue::List(
                values
                    .into_iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            ),
            Self::Object(values) => VariableValue::Object(decode_variables(values)?),
            Self::Date(value) => VariableValue::Date(value),
            Self::LocalTime(value) => VariableValue::LocalTime(value),
            Self::ZonedTime(value, offset) => VariableValue::ZonedTime(ZonedTime::new(
                value,
                FixedOffset::east_opt(offset).ok_or(DataValueError::InvalidFixedOffset)?,
            )),
            Self::LocalDateTime(value) => VariableValue::LocalDateTime(value),
            Self::ZonedDateTime(value, zone) => {
                VariableValue::ZonedDateTime(ZonedDateTime::new(value, zone))
            }
            Self::Duration {
                seconds,
                nanos,
                years,
                months,
            } => {
                if !(-999_999_999..=999_999_999).contains(&nanos) {
                    return Err(DataValueError::InvalidDurationRemainder);
                }
                let duration = chrono::Duration::try_seconds(seconds)
                    .and_then(|duration| {
                        duration.checked_add(&chrono::Duration::nanoseconds(i64::from(nanos)))
                    })
                    .ok_or(DataValueError::DurationOutOfRange)?;
                VariableValue::Duration(Duration::new(duration, years, months))
            }
            Self::Range(start, end) => VariableValue::ListRange(ListRange {
                start: start
                    .map(RangeBound::Index)
                    .unwrap_or(RangeBound::Unbounded),
                end: end.map(RangeBound::Index).unwrap_or(RangeBound::Unbounded),
            }),
            Self::Element(value) => VariableValue::Element(Arc::new(value)),
            Self::Metadata(value) => VariableValue::ElementMetadata(value),
            Self::Reference(value) => VariableValue::ElementReference(value),
            Self::Expression(value) => VariableValue::Expression(value.decode()?),
            Self::Awaiting => VariableValue::Awaiting,
        })
    }
}

impl TryFrom<&VariableValue> for DataValue {
    type Error = DataValueError;

    fn try_from(value: &VariableValue) -> Result<Self, Self::Error> {
        Self::encode(value)
    }
}

impl TryFrom<DataValue> for VariableValue {
    type Error = DataValueError;

    fn try_from(value: DataValue) -> Result<Self, Self::Error> {
        value.decode()
    }
}

/// Converts a named set of query values, such as a result row or property map.
///
/// # Errors
///
/// Returns the first value's [`DataValueError`], as [`DataValue::encode`].
pub fn encode_variables<K: AsRef<str>>(
    values: &BTreeMap<K, VariableValue>,
) -> Result<BTreeMap<String, DataValue>, DataValueError> {
    values
        .iter()
        .map(|(key, value)| Ok((key.as_ref().to_owned(), DataValue::encode(value)?)))
        .collect()
}

/// Rebuilds a named set of query values encoded by [`encode_variables`].
///
/// # Errors
///
/// Returns the first value's [`DataValueError`], as [`DataValue::decode`].
pub fn decode_variables<K: From<String> + Ord>(
    values: BTreeMap<String, DataValue>,
) -> Result<BTreeMap<K, VariableValue>, DataValueError> {
    values
        .into_iter()
        .map(|(key, value)| Ok((key.into(), value.decode()?)))
        .collect()
}

/// Data form of a query AST expression carried by an expression-valued result.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataExpression {
    /// A unary expression.
    Unary(DataUnary),
    /// Operator tag and both operands. Tags 0..=19 are And, Or, Eq, Ne, Lt, Le, Gt, Ge,
    /// In, Add, Subtract, Multiply, Divide, Modulo, Exponent, HasLabel, Index,
    /// StartsWith, EndsWith, Contains.
    Binary(u8, Box<DataExpression>, Box<DataExpression>),
    /// Function name, arguments and the function's position in the query.
    Function(String, Vec<DataExpression>, u64),
    /// A `CASE` expression: optional subject, `WHEN`/`THEN` pairs and optional
    /// `ELSE`.
    Case(
        Option<Box<DataExpression>>,
        Vec<(DataExpression, DataExpression)>,
        Option<Box<DataExpression>>,
    ),
    /// A list expression.
    List(Vec<DataExpression>),
    /// A map expression.
    Object(BTreeMap<String, DataExpression>),
    /// A list comprehension: item name, source list, optional filter and optional
    /// mapping.
    Iterator(
        String,
        Box<DataExpression>,
        Option<Box<DataExpression>>,
        Option<Box<DataExpression>>,
    ),
}

/// Data form of a unary query AST expression.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataUnary {
    /// Tag 0 `Not`, 1 `Exists`, 2 `IsNull`, 3 `IsNotNull`.
    Operator(u8, Box<DataExpression>),
    /// A literal.
    Literal(DataLiteral),
    /// A property of a named variable: variable name and property key.
    Property(String, String),
    /// A property of an expression's value: the expression and property key.
    ExpressionProperty(Box<DataExpression>, String),
    /// A query parameter by name.
    Parameter(String),
    /// An identifier.
    Identifier(String),
    /// A named variable and the expression that defines it.
    Variable(String, Box<DataExpression>),
    /// An expression and its alias.
    Alias(Box<DataExpression>, String),
    /// A list range with optional start and end expressions.
    Range(Option<Box<DataExpression>>, Option<Box<DataExpression>>),
}

/// Data form of a query AST literal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataLiteral {
    /// An integer literal.
    Integer(i64),
    /// Raw IEEE-754 bits of the real literal.
    Real(u64),
    /// A boolean literal.
    Boolean(bool),
    /// A text literal.
    Text(String),
    /// A date literal, as written.
    Date(String),
    /// A local time literal, as written.
    LocalTime(String),
    /// A zoned time literal, as written.
    ZonedTime(String),
    /// A local date-time literal, as written.
    LocalDateTime(String),
    /// A zoned date-time literal, as written.
    ZonedDateTime(String),
    /// A duration literal, as written.
    Duration(String),
    /// A map literal.
    Object(Vec<(String, DataLiteral)>),
    /// An expression literal.
    Expression(Box<DataExpression>),
    /// The null literal.
    Null,
}

fn encoded_optional(value: Option<&Expression>) -> Option<Box<DataExpression>> {
    value.map(|value| Box::new(DataExpression::encode(value)))
}

fn decoded_optional(
    value: Option<Box<DataExpression>>,
) -> Result<Option<Box<Expression>>, DataValueError> {
    value.map(|value| value.decode().map(Box::new)).transpose()
}

macro_rules! binary_tags {
    ($apply:ident!($($prefix:tt)*)) => {
        $apply!($($prefix)*
            0=>And,1=>Or,2=>Eq,3=>Ne,4=>Lt,5=>Le,6=>Gt,7=>Ge,8=>In,9=>Add,
            10=>Subtract,11=>Multiply,12=>Divide,13=>Modulo,14=>Exponent,
            15=>HasLabel,16=>Index,17=>StartsWith,18=>EndsWith,19=>Contains)
    };
}
macro_rules! binary_parts {
    ($value:expr; $($tag:literal => $name:ident),+ $(,)?) => {
        match $value { $(Binary::$name(left, right) => ($tag, left, right)),+ }
    };
}
macro_rules! binary_from {
    ($tag:expr, $left:expr, $right:expr; $($number:literal => $name:ident),+ $(,)?) => {
        match $tag {
            $($number => Binary::$name($left, $right)),+,
            tag => return Err(DataValueError::InvalidBinaryTag(tag)),
        }
    };
}

impl DataExpression {
    /// Converts a query expression into its data form.
    pub fn encode(value: &Expression) -> Self {
        match value {
            Expression::UnaryExpression(value) => Self::Unary(DataUnary::encode(value)),
            Expression::BinaryExpression(value) => {
                let (tag, left, right) = binary_tags!(binary_parts!(value;));
                Self::Binary(
                    tag,
                    Box::new(Self::encode(left)),
                    Box::new(Self::encode(right)),
                )
            }
            Expression::FunctionExpression(value) => Self::Function(
                value.name.to_string(),
                value.args.iter().map(Self::encode).collect(),
                value.position_in_query as u64,
            ),
            Expression::CaseExpression(value) => Self::Case(
                encoded_optional(value.match_.as_deref()),
                value
                    .when
                    .iter()
                    .map(|(left, right)| (Self::encode(left), Self::encode(right)))
                    .collect(),
                encoded_optional(value.else_.as_deref()),
            ),
            Expression::ListExpression(value) => {
                Self::List(value.elements.iter().map(Self::encode).collect())
            }
            Expression::ObjectExpression(value) => Self::Object(
                value
                    .elements
                    .iter()
                    .map(|(key, value)| (key.to_string(), Self::encode(value)))
                    .collect(),
            ),
            Expression::IteratorExpression(value) => Self::Iterator(
                value.item_identifier.to_string(),
                Box::new(Self::encode(&value.list_expression)),
                encoded_optional(value.filter.as_deref()),
                encoded_optional(value.map_expression.as_deref()),
            ),
        }
    }

    /// Rebuilds the query expression.
    ///
    /// # Errors
    ///
    /// Returns a [`DataValueError`] for an unknown operator tag or a function
    /// position that does not fit `usize`.
    pub fn decode(self) -> Result<Expression, DataValueError> {
        Ok(match self {
            Self::Unary(value) => Expression::UnaryExpression(value.decode()?),
            Self::Binary(tag, left, right) => {
                let left = Box::new(left.decode()?);
                let right = Box::new(right.decode()?);
                Expression::BinaryExpression(binary_tags!(binary_from!(tag, left, right;)))
            }
            Self::Function(name, args, position) => {
                Expression::FunctionExpression(ast::FunctionExpression {
                    name: Arc::from(name),
                    args: args
                        .into_iter()
                        .map(Self::decode)
                        .collect::<Result<_, _>>()?,
                    position_in_query: usize::try_from(position)
                        .map_err(|_| DataValueError::PositionOutOfRange(position))?,
                })
            }
            Self::Case(match_, when, else_) => Expression::CaseExpression(ast::CaseExpression {
                match_: decoded_optional(match_)?,
                else_: decoded_optional(else_)?,
                when: when
                    .into_iter()
                    .map(|(left, right)| Ok((left.decode()?, right.decode()?)))
                    .collect::<Result<_, DataValueError>>()?,
            }),
            Self::List(elements) => Expression::ListExpression(ast::ListExpression {
                elements: elements
                    .into_iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            }),
            Self::Object(elements) => Expression::ObjectExpression(ast::ObjectExpression {
                elements: elements
                    .into_iter()
                    .map(|(key, value)| Ok((Arc::from(key), value.decode()?)))
                    .collect::<Result<_, DataValueError>>()?,
            }),
            Self::Iterator(item, list, filter, map) => {
                Expression::IteratorExpression(ast::IteratorExpression {
                    item_identifier: Arc::from(item),
                    list_expression: Box::new(list.decode()?),
                    filter: decoded_optional(filter)?,
                    map_expression: decoded_optional(map)?,
                })
            }
        })
    }
}

impl DataUnary {
    fn encode(value: &Unary) -> Self {
        match value {
            Unary::Not(value) => Self::Operator(0, Box::new(DataExpression::encode(value))),
            Unary::Exists(value) => Self::Operator(1, Box::new(DataExpression::encode(value))),
            Unary::IsNull(value) => Self::Operator(2, Box::new(DataExpression::encode(value))),
            Unary::IsNotNull(value) => Self::Operator(3, Box::new(DataExpression::encode(value))),
            Unary::Literal(value) => Self::Literal(DataLiteral::encode(value)),
            Unary::Property { name, key } => Self::Property(name.to_string(), key.to_string()),
            Unary::ExpressionProperty { exp, key } => {
                Self::ExpressionProperty(Box::new(DataExpression::encode(exp)), key.to_string())
            }
            Unary::Parameter(value) => Self::Parameter(value.to_string()),
            Unary::Identifier(value) => Self::Identifier(value.to_string()),
            Unary::Variable { name, value } => {
                Self::Variable(name.to_string(), Box::new(DataExpression::encode(value)))
            }
            Unary::Alias { source, alias } => {
                Self::Alias(Box::new(DataExpression::encode(source)), alias.to_string())
            }
            Unary::ListRange {
                start_bound,
                end_bound,
            } => Self::Range(
                encoded_optional(start_bound.as_deref()),
                encoded_optional(end_bound.as_deref()),
            ),
        }
    }

    fn decode(self) -> Result<Unary, DataValueError> {
        Ok(match self {
            Self::Operator(tag, value) => {
                let value = Box::new(value.decode()?);
                match tag {
                    0 => Unary::Not(value),
                    1 => Unary::Exists(value),
                    2 => Unary::IsNull(value),
                    3 => Unary::IsNotNull(value),
                    tag => return Err(DataValueError::InvalidUnaryTag(tag)),
                }
            }
            Self::Literal(value) => Unary::Literal(value.decode()?),
            Self::Property(name, key) => Unary::Property {
                name: Arc::from(name),
                key: Arc::from(key),
            },
            Self::ExpressionProperty(exp, key) => Unary::ExpressionProperty {
                exp: Box::new(exp.decode()?),
                key: Arc::from(key),
            },
            Self::Parameter(value) => Unary::Parameter(Arc::from(value)),
            Self::Identifier(value) => Unary::Identifier(Arc::from(value)),
            Self::Variable(name, value) => Unary::Variable {
                name: Arc::from(name),
                value: Box::new(value.decode()?),
            },
            Self::Alias(source, alias) => Unary::Alias {
                source: Box::new(source.decode()?),
                alias: Arc::from(alias),
            },
            Self::Range(start_bound, end_bound) => Unary::ListRange {
                start_bound: decoded_optional(start_bound)?,
                end_bound: decoded_optional(end_bound)?,
            },
        })
    }
}

impl DataLiteral {
    fn encode(value: &Literal) -> Self {
        match value {
            Literal::Integer(value) => Self::Integer(*value),
            Literal::Real(value) => Self::Real(value.to_bits()),
            Literal::Boolean(value) => Self::Boolean(*value),
            Literal::Text(value) => Self::Text(value.to_string()),
            Literal::Date(value) => Self::Date(value.to_string()),
            Literal::LocalTime(value) => Self::LocalTime(value.to_string()),
            Literal::ZonedTime(value) => Self::ZonedTime(value.to_string()),
            Literal::LocalDateTime(value) => Self::LocalDateTime(value.to_string()),
            Literal::ZonedDateTime(value) => Self::ZonedDateTime(value.to_string()),
            Literal::Duration(value) => Self::Duration(value.to_string()),
            Literal::Object(values) => Self::Object(
                values
                    .iter()
                    .map(|(key, value)| (key.to_string(), Self::encode(value)))
                    .collect(),
            ),
            Literal::Expression(value) => Self::Expression(Box::new(DataExpression::encode(value))),
            Literal::Null => Self::Null,
        }
    }

    fn decode(self) -> Result<Literal, DataValueError> {
        Ok(match self {
            Self::Integer(value) => Literal::Integer(value),
            Self::Real(value) => Literal::Real(f64::from_bits(value)),
            Self::Boolean(value) => Literal::Boolean(value),
            Self::Text(value) => Literal::Text(Arc::from(value)),
            Self::Date(value) => Literal::Date(Arc::from(value)),
            Self::LocalTime(value) => Literal::LocalTime(Arc::from(value)),
            Self::ZonedTime(value) => Literal::ZonedTime(Arc::from(value)),
            Self::LocalDateTime(value) => Literal::LocalDateTime(Arc::from(value)),
            Self::ZonedDateTime(value) => Literal::ZonedDateTime(Arc::from(value)),
            Self::Duration(value) => Literal::Duration(Arc::from(value)),
            Self::Object(values) => Literal::Object(
                values
                    .into_iter()
                    .map(|(key, value)| Ok((Arc::from(key), value.decode()?)))
                    .collect::<Result<_, DataValueError>>()?,
            ),
            Self::Expression(value) => Literal::Expression(Box::new(value.decode()?)),
            Self::Null => Literal::Null,
        })
    }
}

#[cfg(test)]
mod tests;
