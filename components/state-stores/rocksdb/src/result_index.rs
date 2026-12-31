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

use crate::IndexDb;
use async_trait::async_trait;
use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, IndexError, LazySortedSetStore, ResultIndex, ResultKey, ResultOwner,
        ResultSequence, ResultSequenceCounter,
    },
};
use ordered_float::OrderedFloat;
use prost::{
    bytes::{Bytes, BytesMut},
    Message,
};
use rocksdb::{Cache, Direction, MergeOperands, Options, SliceTransform};
use tokio::task;

use crate::storage_models::{StoredValueAccumulator, StoredValueAccumulatorContainer};
use crate::{index_session::IndexSession, RocksDbSessionState, RocksIndexOptions};

/// RocksDB accumulator index store.
///
/// Column families:
///
/// ```text
/// - values [set_id] -> ValueAccumulator
/// - sorted-sets [set_id + sortable(value)] -> count {8 byte prefix (set_id)}
/// - metadata ["sequence" | "source_change_id"] -> the last change
/// ```
///
/// In the log of a graph the id of the component (16 bytes) comes before each key
/// and before each prefix.
pub struct RocksDbResultIndex {
    db: Arc<IndexDb>,
    session_state: IndexSession,
    // Retain the shared memory-budget/monitor lease for the index lifetime.
    _options: RocksIndexOptions,
}

const VALUES_CF: &str = "values";
const SETS_CF: &str = "sorted-sets";
const METADATA_CF: &str = "metadata";

impl RocksDbResultIndex {
    /// Creates a new RocksDbResultIndex from a shared database handle.
    ///
    /// The database must already have the required column families created.
    /// Use `open_unified_db()` to open a database with all required CFs.
    pub fn new(
        db: Arc<IndexDb>,
        session_state: Arc<RocksDbSessionState>,
        options: RocksIndexOptions,
    ) -> Self {
        Self::in_session(db, IndexSession::OwnDatabase(session_state), options)
    }

    /// Creates the index in the session of its component.
    pub(crate) fn in_session(
        db: Arc<IndexDb>,
        session_state: IndexSession,
        options: RocksIndexOptions,
    ) -> Self {
        RocksDbResultIndex {
            db,
            session_state,
            _options: options,
        }
    }
}

#[async_trait]
impl AccumulatorIndex for RocksDbResultIndex {
    #[tracing::instrument(name = "ari::get", skip_all)]
    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let set_id = drasi_state_store_common::result_set_id(owner, key);

        let task = task::spawn_blocking(move || {
            let values_cf = crate::column_family(&db, VALUES_CF)?;

            session_state.read(|txn| {
                let data = txn.get_cf(&values_cf, set_id.to_be_bytes());
                match data {
                    Ok(Some(v)) => {
                        let value = match StoredValueAccumulatorContainer::decode(v.as_slice()) {
                            Ok(container) => match container.value {
                                Some(value) => value,
                                None => return Err(IndexError::CorruptedData),
                            },
                            Err(e) => return Err(IndexError::other(e)),
                        };
                        let value = ValueAccumulator::try_from(value).map_err(IndexError::other)?;
                        Ok(Some(value))
                    }
                    Ok(None) => Ok(None),
                    Err(e) => Err(IndexError::other(e)),
                }
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(name = "ari::set", skip_all)]
    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let set_id = drasi_state_store_common::result_set_id(&owner, &key);

        let task = task::spawn_blocking(move || {
            let values_cf = crate::column_family(&db, VALUES_CF)?;

            session_state.change(|txn| match value {
                None => txn
                    .delete_cf(&values_cf, set_id.to_be_bytes())
                    .map_err(IndexError::other),
                Some(v) => {
                    let value = StoredValueAccumulator::try_from(v).map_err(IndexError::other)?;
                    let value = value.serialize();
                    txn.put_cf(&values_cf, set_id.to_be_bytes(), &value)
                        .map_err(IndexError::other)
                }
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    async fn clear(&self) -> Result<(), IndexError> {
        let session_state = self.session_state.clone();
        let require_session = session_state.clears_in_a_session()?;
        let task = task::spawn_blocking(move || {
            session_state.clear(&[VALUES_CF, SETS_CF], require_session)
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }
}

#[async_trait]
impl LazySortedSetStore for RocksDbResultIndex {
    #[tracing::instrument(name = "lss::get_next", skip_all)]
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();

        let task = task::spawn_blocking(move || {
            let set_cf = crate::column_family(&db, SETS_CF)?;
            let prefix = set_id.to_be_bytes();

            session_state.read(|txn| {
                match value {
                    Some(value) => {
                        let from_key = encode_next_set_value_key(set_id, value);
                        for item in txn.iterator_cf(&set_cf, &from_key, Direction::Forward) {
                            match item {
                                Ok((key, count)) => {
                                    if !key.starts_with(&prefix) {
                                        break;
                                    }
                                    let value = decode_set_value_key(&key)?;
                                    let count = decode_count(&count)?;
                                    if count == 0 {
                                        continue;
                                    }

                                    return Ok(Some((value, count)));
                                }
                                Err(e) => return Err(IndexError::other(e)),
                            }
                        }
                    }
                    None => {
                        for item in txn.prefix_iterator_cf(&set_cf, prefix) {
                            match item {
                                Ok((key, count)) => {
                                    if !key.starts_with(&prefix) {
                                        break;
                                    }
                                    let value = decode_set_value_key(&key)?;
                                    let count = decode_count(&count)?;
                                    if count == 0 {
                                        continue;
                                    }

                                    return Ok(Some((value, count)));
                                }
                                Err(e) => return Err(IndexError::other(e)),
                            }
                        }
                    }
                };
                Ok(None)
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(name = "lss::get_value_count", skip_all)]
    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let task = task::spawn_blocking(move || {
            let set_cf = crate::column_family(&db, SETS_CF)?;
            let key = encode_set_value_key(set_id, value);

            session_state.read(|txn| {
                let data = txn.get_cf(&set_cf, key);
                match data {
                    Ok(Some(v)) => decode_count(&v),
                    Ok(None) => Ok(0),
                    Err(e) => Err(IndexError::other(e)),
                }
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    #[tracing::instrument(name = "lss::increment_value_count", skip_all)]
    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();

        let task = task::spawn_blocking(move || {
            let set_cf = crate::column_family(&db, SETS_CF)?;
            let key = encode_set_value_key(set_id, value);

            session_state.change(|txn| {
                txn.merge_cf(&set_cf, key, encode_count(delta))
                    .map_err(IndexError::other)
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }
}

impl ResultIndex for RocksDbResultIndex {}

#[async_trait]
impl ResultSequenceCounter for RocksDbResultIndex {
    async fn apply_sequence(
        &self,
        sequence: u64,
        source_change_id: &str,
    ) -> Result<(), IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let source_change_id = source_change_id.to_string();
        let task = task::spawn_blocking(move || {
            let metadata_cf = crate::column_family(&db, METADATA_CF)?;

            session_state.change(|txn| {
                txn.put_cf(&metadata_cf, "sequence", sequence.to_be_bytes())
                    .map_err(IndexError::other)?;
                txn.put_cf(
                    &metadata_cf,
                    "source_change_id",
                    source_change_id.as_bytes(),
                )
                .map_err(IndexError::other)
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        let db = self.db.clone();
        let session_state = self.session_state.clone();
        let task = task::spawn_blocking(move || {
            let metadata_cf = crate::column_family(&db, METADATA_CF)?;

            session_state.read(|txn| {
                let sequence = match txn
                    .get_cf(&metadata_cf, "sequence")
                    .map_err(IndexError::other)?
                {
                    Some(v) => {
                        let mut buf = [0u8; 8];
                        buf.copy_from_slice(&v);
                        u64::from_be_bytes(buf)
                    }
                    None => 0,
                };

                let source_change_id = match txn
                    .get_cf(&metadata_cf, "source_change_id")
                    .map_err(IndexError::other)?
                {
                    Some(v) => Arc::from(String::from_utf8(v).map_err(IndexError::other)?.as_str()),
                    None => Arc::from(""),
                };

                Ok(ResultSequence {
                    sequence,
                    source_change_id,
                })
            })
        });

        match task.await {
            Ok(v) => v,
            Err(e) => Err(IndexError::other(e)),
        }
    }
}

pub(crate) fn get_lss_cf_options(block_cache: &Cache, component: usize) -> Options {
    let mut lss_opts = crate::cf_options::base_cf_options(block_cache);
    lss_opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(component + 8));
    lss_opts.set_merge_operator_associative("increment", increment_merge);
    lss_opts.set_compaction_filter("remove0", compact);
    lss_opts
}

pub(crate) fn get_value_cf_options(block_cache: &Cache) -> Options {
    crate::point_lookup::point_lookup_cf_options(block_cache)
}

pub(crate) fn get_metadata_cf_options(block_cache: &Cache) -> Options {
    crate::point_lookup::point_lookup_cf_options(block_cache)
}

/// Collects all column family descriptors needed by the result index. `component` is
/// the length of what comes before each key.
pub(crate) fn result_cf_descriptors(
    options: &crate::RocksIndexOptions,
    component: usize,
) -> Vec<rocksdb::ColumnFamilyDescriptor> {
    let block_cache = options.memory_budget().block_cache();
    vec![
        crate::sizing::descriptor(VALUES_CF, get_value_cf_options(block_cache), options),
        crate::sizing::descriptor(SETS_CF, get_lss_cf_options(block_cache, component), options),
        crate::sizing::descriptor(METADATA_CF, get_metadata_cf_options(block_cache), options),
    ]
}

fn encode_set_value_key(set_id: u64, value: OrderedFloat<f64>) -> [u8; 16] {
    set_value_key(set_id, encode_sortable_f64(value.0))
}

/// Where the values above `value` begin.
fn encode_next_set_value_key(set_id: u64, value: OrderedFloat<f64>) -> [u8; 16] {
    // The highest number, NaN, is far below the end of the range.
    set_value_key(set_id, encode_sortable_f64(value.0).saturating_add(1))
}

fn set_value_key(set_id: u64, value: u64) -> [u8; 16] {
    let mut key = [0; 16];
    key[0..8].copy_from_slice(&set_id.to_be_bytes());
    key[8..16].copy_from_slice(&value.to_be_bytes());
    key
}

fn decode_set_value_key(key: &[u8]) -> Result<OrderedFloat<f64>, IndexError> {
    let value = key.get(8..).and_then(|value| value.try_into().ok());
    let value = value.ok_or(IndexError::CorruptedData)?;
    Ok(OrderedFloat(decode_sortable_f64(u64::from_be_bytes(value))))
}

fn encode_count(count: isize) -> Bytes {
    let mut buf = BytesMut::with_capacity(8);
    match (count as i64).encode(&mut buf) {
        Ok(_) => (),
        Err(_) => return Bytes::new(),
    }
    buf.freeze()
}

fn decode_count(count: &[u8]) -> Result<isize, IndexError> {
    let val = match <i64 as Message>::decode(count) {
        Ok(v) => v,
        Err(_) => return Err(IndexError::CorruptedData),
    };
    Ok(val as isize)
}

fn increment_merge(
    _new_key: &[u8],
    existing_val: Option<&[u8]>,
    operands: &MergeOperands,
) -> Option<Vec<u8>> {
    let mut sum = match existing_val {
        Some(v) => match decode_count(v) {
            Ok(v) => v,
            Err(_) => return None,
        },
        None => 0,
    };

    for op in operands {
        sum += match decode_count(op) {
            Ok(v) => v,
            Err(_) => return None,
        };
    }

    Some(encode_count(sum).to_vec())
}

/// remove zero value keys from the sorted set column family
fn compact(_level: u32, key: &[u8], value: &[u8]) -> rocksdb::compaction_filter::Decision {
    let val = match decode_count(value) {
        Ok(v) => v,
        Err(_) => return rocksdb::compaction_filter::Decision::Keep,
    };

    if val == 0 {
        log::debug!("Compacting zero value key: {:?}", &key);
        return rocksdb::compaction_filter::Decision::Remove;
    }

    rocksdb::compaction_filter::Decision::Keep
}

/// The sign of an `f64`, its highest bit.
const SIGN: u64 = 1 << 63;

/// A number that sorts as `f` does among other numbers, in the order of
/// [`OrderedFloat`]: zero is one number whatever its sign, and NaN is one number above
/// all others. No precision is lost.
fn encode_sortable_f64(f: f64) -> u64 {
    let f = if f.is_nan() { f64::NAN.abs() } else { f + 0.0 };
    let bits = f.to_bits();
    // The bits of the positive numbers sort as they do, and those of the negative ones
    // the other way round.
    if bits & SIGN == 0 {
        bits | SIGN
    } else {
        !bits
    }
}

fn decode_sortable_f64(value: u64) -> f64 {
    f64::from_bits(if value & SIGN == 0 {
        !value
    } else {
        value & !SIGN
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of numbers sort as the numbers do, and give each number back.
    #[test]
    fn the_bytes_of_numbers_sort_as_the_numbers_do() {
        let smallest = f64::from_bits(1);
        let numbers = [
            f64::NEG_INFINITY,
            f64::MIN,
            -1e19,
            -2.5,
            -2.0,
            -1.75,
            -1.25,
            -1.0,
            -0.75,
            -0.25,
            -f64::MIN_POSITIVE,
            -smallest,
            0.0,
            smallest,
            f64::MIN_POSITIVE,
            0.25,
            0.3,
            0.1 + 0.2,
            0.75,
            1.0,
            1.25,
            1e19,
            f64::MAX,
            f64::INFINITY,
            f64::NAN,
        ]
        .map(OrderedFloat);
        for (index, number) in numbers.iter().enumerate() {
            let key = encode_set_value_key(7, *number);
            let next = encode_next_set_value_key(7, *number);
            assert_eq!(decode_set_value_key(&key).unwrap(), *number);
            assert!(key < next, "{number}");
            for higher in &numbers[index + 1..] {
                let higher_key = encode_set_value_key(7, *higher);
                assert!(next <= higher_key, "{number} and {higher}");
            }
            assert!(next < encode_set_value_key(8, numbers[0]));
        }
        for (one, other) in [(0.0, -0.0), (f64::NAN, -f64::NAN)] {
            let [one, other] = [one, other].map(|it| encode_set_value_key(7, OrderedFloat(it)));
            assert_eq!(one, other);
        }
    }
}
