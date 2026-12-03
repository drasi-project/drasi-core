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

use crate::evaluation::variable_value::integer::Integer;
use core::cmp::Ordering;
use core::fmt::{self, Debug, Display};
use core::hash::{Hash, Hasher};
use serde::de::{self, Deserialize, Deserializer, Visitor};
use serde_json::{Number, Value};

/// A 64-bit floating-point number.
///
/// Values made from text or JSON are finite; `From` conversions keep any
/// `f64`, including non-finite values.
#[derive(Clone, Default)]
pub struct Float {
    value: f64,
}

impl PartialEq for Float {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (self.value, other.value);
        a == b
    }
}

impl PartialEq<f64> for Float {
    fn eq(&self, other: &f64) -> bool {
        let (a, b) = (self.value, *other);
        a == b
    }
}

impl PartialEq<Integer> for Float {
    fn eq(&self, other: &Integer) -> bool {
        self.as_integer_exact().as_ref() == Some(other)
    }
}

impl PartialOrd for Float {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        self.value.partial_cmp(&other.value)
    }
}

impl PartialOrd<Integer> for Float {
    fn partial_cmp(&self, other: &Integer) -> Option<Ordering> {
        let value = self.value;
        if value.is_nan() {
            return None;
        }
        if value < i64::MIN as f64 {
            return Some(Ordering::Less);
        }
        if value >= u64::MAX as f64 {
            return Some(Ordering::Greater);
        }
        // Compare the integer part without rounding the other operand to f64.
        let integral = if value < 0.0 {
            Integer::from(value as i64)
        } else {
            Integer::from(value as u64)
        };
        match integral.cmp(other) {
            Ordering::Equal => value.partial_cmp(&value.trunc()),
            ordering => Some(ordering),
        }
    }
}

impl Eq for Float {}

impl Hash for Float {
    fn hash<H: Hasher>(&self, h: &mut H) {
        // There are 2 zero representations, +0 and -0, which
        // compare equal but have different bits. We use the +0 hash
        // for both so that hash(+0) == hash(-0).
        if self.value == 0.0f64 {
            0.0f64.to_bits().hash(h);
        } else {
            self.value.to_bits().hash(h);
        }
    }
}

impl Float {
    /// Returns the exact IEEE-754 bits, including non-finite values and signed zero.
    pub fn to_bits(&self) -> u64 {
        self.value.to_bits()
    }

    /// Converts an integral float without rounding or saturating at an integer boundary.
    pub(super) fn as_integer_exact(&self) -> Option<Integer> {
        let value = self.value;
        if value.fract() != 0.0 {
            return None;
        }

        // u64::MAX rounds to 2^64 in f64, so the upper bound must be exclusive.
        if value >= 0.0 && value < u64::MAX as f64 {
            Some(Integer::from(value as u64))
        } else if value < 0.0 && value >= i64::MIN as f64 {
            Some(Integer::from(value as i64))
        } else {
            None
        }
    }

    pub(super) fn eq_for_groupby(&self, other: &Self) -> bool {
        // Keep constructed non-finite values reflexive without changing query
        // comparison: NaNs share identity only when their bit patterns match.
        self == other || self.value.to_bits() == other.value.to_bits()
    }

    /// Returns whether the value is finite.
    #[inline]
    pub fn is_finite(&self) -> bool {
        self.value.is_finite()
    }

    /// Returns the value if it is finite.
    pub fn as_f64(&self) -> Option<f64> {
        match self.value {
            n if n.is_finite() => Some(n),
            _ => None,
        }
    }

    /// Returns a float for a finite `f`, otherwise `None`.
    #[inline]
    pub fn from_f64(f: f64) -> Option<Float> {
        if f.is_finite() {
            Some(Float { value: f })
        } else {
            None
        }
    }

    /// Returns a float for a finite `f`, otherwise `None`.
    #[inline]
    pub fn from_f32(f: f32) -> Option<Float> {
        if f.is_finite() {
            Some(Float { value: f as f64 })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod bit_tests {
    use super::Float;

    #[test]
    fn preserves_every_float_representation() {
        for bits in [
            0.0_f64.to_bits(),
            (-0.0_f64).to_bits(),
            1.25_f64.to_bits(),
            f64::INFINITY.to_bits(),
            f64::NEG_INFINITY.to_bits(),
            0x7ff8_0000_0000_0042,
            0xfff8_0000_0000_0081,
        ] {
            assert_eq!(Float::from(f64::from_bits(bits)).to_bits(), bits);
        }
    }
}

#[cfg(test)]
mod json_tests {
    use super::Float;
    use crate::evaluation::variable_value::VariableValue;
    use serde_json::{json, Value};

    #[test]
    fn non_finite_floats_become_json_null() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                Value::from(VariableValue::Float(Float::from(value))),
                Value::Null
            );
        }
        assert_eq!(
            Value::from(VariableValue::Float(Float::from(1.5))),
            json!(1.5)
        );
    }
}

/// Converts like serde_json's `From<f64> for Value`: a non-finite float
/// (NaN or infinity) becomes `null`, because JSON has no such numbers.
impl From<Float> for Value {
    fn from(val: Float) -> Self {
        Number::from_f64(val.value).map_or(Value::Null, Value::Number)
    }
}

impl Debug for Float {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "Float({self})")
    }
}

impl Display for Float {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        {
            let value = &self.value;
            formatter.write_str(&value.to_string())
        }
    }
}

impl<'de> Deserialize<'de> for Float {
    #[inline]
    fn deserialize<D>(deserializer: D) -> Result<Float, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct NumberVisitor;

        impl Visitor<'_> for NumberVisitor {
            type Value = Float;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a JSON number")
            }

            #[inline]
            fn visit_f64<E>(self, value: f64) -> Result<Float, E>
            where
                E: de::Error,
            {
                Ok(Float::from(value))
            }

            #[inline]
            fn visit_f32<E>(self, value: f32) -> Result<Float, E>
            where
                E: de::Error,
            {
                Ok(Float::from(value))
            }
        }

        deserializer.deserialize_any(NumberVisitor)
    }
}

macro_rules! impl_from_float {
    (
        $($ty:ty),*
    ) => {
        $(
            impl From<$ty> for Float {
                #[inline]
                fn from(i: $ty) -> Self {
                    let n = {
                        {
                            i as f64
                        }
                    };
                    Float { value: n }
                }
            }
        )*
    };
}

impl_from_float!(f32, f64, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
