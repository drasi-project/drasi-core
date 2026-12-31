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

use std::sync::Arc;

use crate::{
    data_value::DataValue,
    evaluation::{context::QueryVariables, variable_value::VariableValue},
    models::{ElementPropertyMap, ElementReference, ElementValue},
};
use async_trait::async_trait;
use ordered_float::OrderedFloat;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::IndexError;

/// Stored accumulator values shared by evaluators and state stores.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ValueAccumulator {
    /// A running sum.
    Sum {
        /// The sum.
        value: f64,
    },
    /// A running average, kept as its sum and count.
    Avg {
        /// The sum of the values.
        sum: f64,
        /// The number of values.
        count: i64,
    },
    /// A running count.
    Count {
        /// The count.
        value: i64,
    },
    /// A recorded time, in milliseconds since the Unix epoch.
    TimeMarker {
        /// The time.
        timestamp: u64,
    },
    /// A hash of an aggregation's grouping snapshot.
    Signature(u64),
    /// The running state of a linear regression gradient (Welford's method).
    LinearGradient {
        /// The number of points.
        count: i64,
        /// The mean of the x values.
        mean_x: f64,
        /// The mean of the y values.
        mean_y: f64,
        /// The sum of squared x deviations.
        m2: f64,
        /// The co-moment of x and y.
        cov: f64,
    },
    /// A stored value.
    Value(ElementValue),
    /// A stored map of values.
    Map(ElementPropertyMap),
}

/// The result index of a query: its accumulators, sorted sets and result
/// sequence.
pub trait ResultIndex: AccumulatorIndex + ResultSequenceCounter {}

/// Accumulator state of a query, keyed by [`ResultKey`] and [`ResultOwner`].
#[async_trait]
pub trait AccumulatorIndex: LazySortedSetStore {
    /// Removes every accumulator and every sorted set, also what the open session
    /// stored. The recorded result sequence stays.
    ///
    /// During a session it is a write of the session: the reads that follow find
    /// nothing, and a rollback brings everything back. With no session open it acts at
    /// once.
    async fn clear(&self) -> Result<(), IndexError>;
    /// Returns the accumulator of a key and owner, if set.
    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError>;
    /// Sets the accumulator of a key and owner, or removes it for `None`.
    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError>;
}

/// Counted sorted sets of numbers, used by aggregations such as `min` and
/// `max`.
///
/// The numbers have the order of [`OrderedFloat`], and a set keeps each of them exactly:
/// zero is one number, whatever its sign. The number of a set says nothing about an
/// accumulator with the same hash.
#[async_trait]
pub trait LazySortedSetStore: Send + Sync {
    /// Returns the smallest value in the set greater than `value` (the smallest
    /// value for `None`) and its count.
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError>;
    /// Returns the count of `value` in the set.
    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError>;
    /// Adds `delta` to the count of `value` in the set.
    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError>;
}

/// The last result sequence a query emitted and the source change it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultSequence {
    /// The result sequence.
    pub sequence: u64,
    /// The identifier of the source change that produced it.
    pub source_change_id: Arc<str>,
}

impl Default for ResultSequence {
    fn default() -> Self {
        ResultSequence {
            sequence: 0,
            source_change_id: Arc::from(""),
        }
    }
}

/// Tracks the monotonic output sequence number for a query's result stream.
///
/// Each time a query emits a result batch, the sequence is incremented and
/// persisted so that downstream consumers (reactions) can detect ordering
/// and gaps. This is separate from the source checkpoint tracking in
/// [`CheckpointStore`](super::CheckpointStore).
#[async_trait]
pub trait ResultSequenceCounter: Send + Sync {
    /// Records the sequence and the source change that produced it.
    async fn apply_sequence(&self, sequence: u64, source_change_id: &str)
        -> Result<(), IndexError>;
    /// Returns the recorded sequence, or the default when none was recorded.
    async fn sequence(&self) -> Result<ResultSequence, IndexError>;
}

/// The owner of an accumulator under a [`ResultKey`]: a function or a query
/// part.
#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
pub enum ResultOwner {
    /// The aggregating function at this position in the query.
    Function(usize),
    /// The current grouping snapshot of this query part.
    PartCurrent(usize),
    /// The default grouping snapshot of this query part.
    PartDefault(usize),
    /// The transaction time this query part last evaluated an input at.
    PartTransactionTime(usize),
    /// The real time this query part last evaluated an input at.
    PartRealtime(usize),
    /// Source-time deletion frontier; append variants to preserve existing key hashes.
    ElementTombstone,
}

/// The key of accumulator state.
///
/// Equality and hashing use grouping identity
/// ([`VariableValue::eq_for_groupby`]).
#[derive(Debug, Clone)]
pub enum ResultKey {
    /// The values of an aggregation's grouping keys.
    GroupBy(Arc<Vec<VariableValue>>),
    /// The grouping hash of an input row.
    InputHash(u64),
    /// A graph element.
    Element(ElementReference),
}

#[derive(Serialize, Deserialize)]
enum ResultKeyImage {
    GroupBy(Vec<DataValue>),
    InputHash(u64),
    Element(ElementReference),
}

impl Serialize for ResultKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let image = match self {
            Self::GroupBy(values) => ResultKeyImage::GroupBy(
                values
                    .iter()
                    .map(DataValue::encode)
                    .collect::<Result<_, _>>()
                    .map_err(serde::ser::Error::custom)?,
            ),
            Self::InputHash(hash) => ResultKeyImage::InputHash(*hash),
            Self::Element(reference) => ResultKeyImage::Element(reference.clone()),
        };
        image.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ResultKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match ResultKeyImage::deserialize(deserializer)? {
            ResultKeyImage::GroupBy(values) => Self::GroupBy(Arc::new(
                values
                    .into_iter()
                    .map(DataValue::decode)
                    .collect::<Result<_, _>>()
                    .map_err(serde::de::Error::custom)?,
            )),
            ResultKeyImage::InputHash(hash) => Self::InputHash(hash),
            ResultKeyImage::Element(reference) => Self::Element(reference),
        })
    }
}

impl PartialEq for ResultKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::GroupBy(left), Self::GroupBy(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right.iter())
                        .all(|(a, b)| a.eq_for_groupby(b))
            }
            (Self::InputHash(left), Self::InputHash(right)) => left == right,
            (Self::Element(left), Self::Element(right)) => left == right,
            _ => false,
        }
    }
}

impl ResultKey {
    /// Returns the [`GroupBy`](ResultKey::GroupBy) key of `keys` in `variables`;
    /// a missing variable counts as null.
    pub fn groupby_from_variables(keys: &[String], variables: &QueryVariables) -> ResultKey {
        let mut grouping_keys = Vec::new();
        for key in keys.iter() {
            grouping_keys.push(
                variables
                    .get(key.as_str())
                    .unwrap_or(&VariableValue::Null)
                    .clone(),
            );
        }
        ResultKey::GroupBy(Arc::new(grouping_keys))
    }
}

impl std::hash::Hash for ResultKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            ResultKey::GroupBy(grouping_keys) => {
                for key in grouping_keys.iter() {
                    key.hash_for_groupby(state);
                }
            }

            ResultKey::InputHash(hash) => {
                hash.hash(state);
            }
            ResultKey::Element(element_reference) => {
                element_reference.hash(state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::hash_map::DefaultHasher,
        hash::{Hash, Hasher},
    };

    fn hash(key: &ResultKey) -> u64 {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn result_keys_keep_exact_numeric_grouping_identity() {
        let key = |value| ResultKey::GroupBy(Arc::new(vec![value]));
        let integer = key(VariableValue::from(serde_json::json!(
            9_007_199_254_740_992_i64
        )));
        let float = key(VariableValue::from(serde_json::json!(
            9_007_199_254_740_992.0
        )));
        let next = key(VariableValue::from(serde_json::json!(
            9_007_199_254_740_993_i64
        )));
        assert_eq!(integer, float);
        assert_eq!(hash(&integer), hash(&float));
        assert_ne!(integer, next);
    }

    #[test]
    fn result_key_messagepack_preserves_grouping_values_and_hash() {
        let images = [
            DataValue::Unsigned(9_007_199_254_740_993),
            DataValue::Float(0x7ff8_0000_0000_0042),
            DataValue::Float((-0.0_f64).to_bits()),
            DataValue::Range(None, Some(-1)),
        ];
        let key = ResultKey::GroupBy(Arc::new(
            images
                .iter()
                .cloned()
                .map(|value| value.decode().expect("valid value"))
                .collect(),
        ));
        let bytes = rmp_serde::to_vec_named(&key).expect("encode key");
        let decoded: ResultKey = rmp_serde::from_slice(&bytes).expect("decode key");
        assert_eq!(hash(&key), hash(&decoded));
        let ResultKey::GroupBy(values) = decoded else {
            panic!("expected group key");
        };
        assert_eq!(
            values
                .iter()
                .map(DataValue::encode)
                .collect::<Result<Vec<_>, _>>()
                .expect("encode values"),
            images
        );
    }

    #[test]
    fn accumulator_messagepack_preserves_float_bits() {
        let bits = 0x7ff8_0000_0000_0042;
        let value = ValueAccumulator::Sum {
            value: f64::from_bits(bits),
        };
        let bytes = rmp_serde::to_vec_named(&value).expect("encode accumulator");
        let decoded: ValueAccumulator = rmp_serde::from_slice(&bytes).expect("decode accumulator");
        let ValueAccumulator::Sum { value } = decoded else {
            panic!("expected sum");
        };
        assert_eq!(value.to_bits(), bits);
    }
}
