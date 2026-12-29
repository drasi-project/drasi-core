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
use rocksdb::{Cache, Direction, IteratorMode, MergeOperands, Options, SliceTransform};
use tokio::task;

use crate::storage_models::{StoredValueAccumulator, StoredValueAccumulatorContainer};
use crate::{RocksDbSessionState, RocksIndexOptions};

/// RocksDB accumulator index store.
///
/// Column families:
///
/// ```text
/// - values [set_id] -> ValueAccumulator
/// - sorted-sets [set_id + value] -> count {8 byte prefix (set_id)}
/// ```
pub struct RocksDbResultIndex {
    db: Arc<IndexDb>,
    session_state: Arc<RocksDbSessionState>,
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

            session_state.with_txn(|txn| {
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

            session_state.with_txn(|txn| match value {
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
        let require_session = session_state.has_active_session()?;
        let task = task::spawn_blocking(move || {
            session_state.clear_column_families(&[VALUES_CF, SETS_CF], require_session)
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

            session_state.with_txn(|txn| {
                match value {
                    Some(value) => {
                        let from_key = encode_next_set_value_key(set_id, value);
                        for item in txn
                            .iterator_cf(&set_cf, IteratorMode::From(&from_key, Direction::Forward))
                        {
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

            session_state.with_txn(|txn| {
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

            session_state.with_txn(|txn| {
                if delta == 0 {
                    return Ok(());
                }
                // Store the current count so MIN/MAX scans need neither a merge
                // chain nor a compaction pass to discard inactive values.
                let current = txn
                    .get_for_update_cf(&set_cf, key, true)
                    .map_err(IndexError::other)?
                    .as_deref()
                    .map(decode_count)
                    .transpose()?
                    .unwrap_or(0);
                let count = current
                    .checked_add(delta)
                    .filter(|count| *count >= 0)
                    .ok_or(IndexError::CorruptedData)?;
                if count == 0 {
                    txn.delete_cf(&set_cf, key)
                } else {
                    txn.put_cf(&set_cf, key, encode_count(count))
                }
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

            session_state.with_txn(|txn| {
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

            session_state.with_txn(|txn| {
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

pub(crate) fn get_lss_cf_options(block_cache: &Cache) -> Options {
    let mut lss_opts = crate::cf_options::base_cf_options(block_cache);
    lss_opts.set_prefix_extractor(SliceTransform::create_fixed_prefix(8));
    // Existing databases can still contain merge operands and zero counts.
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

/// Collects all column family descriptors needed by the result index.
pub(crate) fn result_cf_descriptors(
    options: &crate::RocksIndexOptions,
) -> Vec<rocksdb::ColumnFamilyDescriptor> {
    let block_cache = options.memory_budget().block_cache();
    vec![
        crate::sizing::descriptor(VALUES_CF, get_value_cf_options(block_cache), options),
        crate::sizing::descriptor(SETS_CF, get_lss_cf_options(block_cache), options),
        crate::sizing::descriptor(METADATA_CF, get_metadata_cf_options(block_cache), options),
    ]
}

fn encode_set_value_key(set_id: u64, value: OrderedFloat<f64>) -> [u8; 20] {
    let mut key = [0; 20];
    let set_id_bytes = set_id.to_be_bytes();
    let value_bytes = encode_sortable_f64(value.into_inner());
    key[0..8].clone_from_slice(&set_id_bytes);
    key[8..20].clone_from_slice(&value_bytes);
    key
}

fn encode_next_set_value_key(set_id: u64, value: OrderedFloat<f64>) -> [u8; 20] {
    let mut key = [0; 20];
    let set_id_bytes = set_id.to_be_bytes();
    let value_bytes = increment_sortable_f64(value.0);
    key[0..8].clone_from_slice(&set_id_bytes);
    key[8..20].clone_from_slice(&value_bytes);
    key
}

fn decode_set_value_key(key: &[u8]) -> Result<OrderedFloat<f64>, IndexError> {
    if key.len() != 20 {
        return Err(IndexError::CorruptedData);
    }
    let value_bytes: [u8; 12] = match key[8..20].try_into() {
        Ok(v) => v,
        Err(_) => return Err(IndexError::CorruptedData),
    };
    let val = decode_sortable_f64(&value_bytes);

    Ok(OrderedFloat(val))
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

fn encode_sortable_f64(f: f64) -> [u8; 12] {
    let mut key = [0; 12];

    let int = {
        let i = f.trunc() as i128;
        (i + i64::MAX as i128) as u64
    };

    let frac = (f.abs().fract() * 1000000000.0).trunc() as u32;
    key[0..8].copy_from_slice(&int.to_be_bytes());
    key[8..12].copy_from_slice(&frac.to_be_bytes());
    key
}

fn decode_sortable_f64(key: &[u8; 12]) -> f64 {
    let int = {
        let mut buf = [0; 8];
        buf.copy_from_slice(&key[0..8]);
        let i = u64::from_be_bytes(buf);
        (i as i128 - i64::MAX as i128) as f64
    };

    let frac = {
        let mut buf = [0; 4];
        buf.copy_from_slice(&key[8..12]);
        let i = u32::from_be_bytes(buf);
        i as f64 / 1000000000.0
    };

    if int < 0.0 {
        int - frac
    } else {
        int + frac
    }
}

fn increment_sortable_f64(value: f64) -> [u8; 12] {
    let mut buf = [0; 16];
    let val_bytes = encode_sortable_f64(value);
    buf[4..16].copy_from_slice(&val_bytes);
    let mut i = u128::from_be_bytes(buf);
    i += 1;
    let mut result = [0; 12];
    result.copy_from_slice(&i.to_be_bytes()[4..16]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_core_types::{ComponentId, StorageScope};

    fn open(dir: &tempfile::TempDir) -> RocksDbResultIndex {
        let options = crate::testing::options();
        let db = crate::open_unified_db(
            dir.path().to_str().unwrap(),
            &StorageScope::default(),
            &ComponentId::try_new("00000000-0000-0000-0000-000000000095").unwrap(),
            &options,
        )
        .unwrap();
        let session = Arc::new(RocksDbSessionState::new(db.clone()));
        RocksDbResultIndex::new(db, session, options)
    }

    #[tokio::test]
    async fn sorted_set_removes_only_the_last_occurrence_in_the_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let index = open(&dir);
        let value = OrderedFloat(-7.0);
        let next = OrderedFloat(4.0);
        let key = encode_set_value_key(1, value);
        let cf = crate::column_family(&index.db, SETS_CF).unwrap();
        // Seed counts written by the merge-based writer.
        index.db.merge_cf(&cf, key, encode_count(1)).unwrap();
        index.db.merge_cf(&cf, key, encode_count(1)).unwrap();
        index.session_state.begin().unwrap();
        index.increment_value_count(1, next, 1).await.unwrap();
        index.increment_value_count(1, value, -1).await.unwrap();
        assert_eq!(index.get_next(1, None).await.unwrap(), Some((value, 1)));
        index.increment_value_count(1, value, -1).await.unwrap();
        assert_eq!(index.get_next(1, None).await.unwrap(), Some((next, 1)));
        index.session_state.rollback().unwrap();
        index.session_state.begin().unwrap();
        assert_eq!(index.get_next(1, None).await.unwrap(), Some((value, 2)));
        index.increment_value_count(1, value, -2).await.unwrap();
        index.increment_value_count(2, value, 1).await.unwrap();
        index.session_state.commit().unwrap();
        assert_eq!(
            index.db.get_cf(&cf, key).unwrap(),
            None,
            "zero-count key remains visible to scans"
        );
        drop(cf);
        drop(index);

        let index = open(&dir);
        index.session_state.begin().unwrap();
        assert_eq!(index.get_next(1, None).await.unwrap(), None);
        assert_eq!(index.get_next(2, None).await.unwrap(), Some((value, 1)));
        index.increment_value_count(1, value, 1).await.unwrap();
        assert_eq!(index.get_next(1, None).await.unwrap(), Some((value, 1)));
        index.session_state.commit().unwrap();
    }

    #[tokio::test]
    async fn sorted_set_scans_do_not_replay_count_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let index = open(&dir);
        let value = OrderedFloat(7.0);
        for delta in [2, 3, -1] {
            index.session_state.begin().unwrap();
            index.increment_value_count(1, value, delta).await.unwrap();
            index.session_state.commit().unwrap();
        }
        let cf = crate::column_family(&index.db, SETS_CF).unwrap();
        // RocksDB performance counters belong to the thread doing the scan.
        rocksdb::perf::set_perf_stats(rocksdb::PerfStatsLevel::EnableCount);
        let mut stats = rocksdb::PerfContext::default();
        stats.reset();
        let (_, count) = index
            .db
            .iterator_cf(&cf, IteratorMode::Start)
            .next()
            .unwrap()
            .unwrap();
        let merges = stats.metric(rocksdb::PerfMetric::InternalMergeCount);
        rocksdb::perf::set_perf_stats(rocksdb::PerfStatsLevel::Disable);
        assert_eq!(decode_count(&count).unwrap(), 4);
        assert_eq!(merges, 0, "lookup replayed earlier count changes");
    }

    #[tokio::test]
    async fn sorted_set_rejects_invalid_deltas_without_changing_the_count() {
        let dir = tempfile::tempdir().unwrap();
        let index = open(&dir);
        let value = OrderedFloat(2.0);
        index.session_state.begin().unwrap();
        index.increment_value_count(1, value, 1).await.unwrap();
        for delta in [-2, isize::MAX] {
            assert!(matches!(
                index.increment_value_count(1, value, delta).await,
                Err(IndexError::CorruptedData)
            ));
            assert_eq!(index.get_value_count(1, value).await.unwrap(), 1);
        }
        index.session_state.commit().unwrap();
    }
}
