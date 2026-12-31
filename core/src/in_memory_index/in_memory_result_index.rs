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

use std::{
    collections::{BTreeMap, HashMap},
    hash::{Hash, Hasher},
    ops::Bound,
    sync::Arc,
};

use crate::interface::{
    ResultIndex, ResultKey, ResultOwner, ResultSequence, ResultSequenceCounter,
};
use async_trait::async_trait;
use ordered_float::OrderedFloat;
use std::hash::DefaultHasher;
use tokio::sync::{RwLock, RwLockWriteGuard};

use super::in_memory_session::UndoNotes;
use crate::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{AccumulatorIndex, IndexError, LazySortedSetStore},
};

type Values = HashMap<u64, ValueAccumulator>;
type SortedSets = HashMap<u64, BTreeMap<OrderedFloat<f64>, isize>>;

pub struct InMemoryResultIndex {
    values: Arc<RwLock<Values>>,
    sorted_sets: Arc<RwLock<SortedSets>>,
    sequence: Arc<RwLock<ResultSequence>>,
    undo_notes: UndoNotes<ResultNote>,
}

/// What a write to the result index replaced.
pub(super) enum ResultNote {
    Value(u64, Option<ValueAccumulator>),
    /// The count of a value in a sorted set, with the key as it was stored.
    Count(u64, OrderedFloat<f64>, Option<(OrderedFloat<f64>, isize)>),
    Sequence(ResultSequence),
    Cleared(Values, SortedSets),
}

/// Every map of the index, locked in the order in which all of its methods
/// lock them.
struct ResultGuards<'a> {
    values: RwLockWriteGuard<'a, Values>,
    sorted_sets: RwLockWriteGuard<'a, SortedSets>,
    sequence: RwLockWriteGuard<'a, ResultSequence>,
}

impl ResultGuards<'_> {
    fn undo(&mut self, note: ResultNote) {
        match note {
            ResultNote::Value(key, Some(value)) => {
                self.values.insert(key, value);
            }
            ResultNote::Value(key, None) => {
                self.values.remove(&key);
            }
            ResultNote::Count(set_id, value, count) => {
                let set = self.sorted_sets.entry(set_id).or_default();
                set.remove(&value);
                if let Some((value, count)) = count {
                    set.insert(value, count);
                }
                if set.is_empty() {
                    self.sorted_sets.remove(&set_id);
                }
            }
            ResultNote::Sequence(sequence) => *self.sequence = sequence,
            ResultNote::Cleared(values, sorted_sets) => {
                *self.values = values;
                *self.sorted_sets = sorted_sets;
            }
        }
    }
}

impl Default for InMemoryResultIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryResultIndex {
    pub fn new() -> Self {
        InMemoryResultIndex {
            values: Arc::new(RwLock::new(HashMap::new())),
            sorted_sets: Arc::new(RwLock::new(HashMap::new())),
            sequence: Arc::new(RwLock::new(ResultSequence::default())),
            undo_notes: UndoNotes::new(),
        }
    }

    pub(super) fn undo_notes(&self) -> &UndoNotes<ResultNote> {
        &self.undo_notes
    }

    /// Every map, in a form that two moments can be compared by.
    #[cfg(test)]
    pub(super) async fn dump(&self) -> String {
        use super::in_memory_session::tests::sorted;
        format!(
            "values {:#?}\nsets {:#?}\nsequence {:?}",
            sorted(self.values.read().await.iter()),
            sorted(self.sorted_sets.read().await.iter()),
            self.sequence.read().await,
        )
    }

    /// Holds a lock of the index as a reader of another task would.
    #[cfg(test)]
    pub(super) async fn hold(&self) -> impl Sized + '_ {
        self.sorted_sets.read().await
    }

    /// Undoes the writes of the open session, now or before the next call.
    pub(super) fn undo_session(&self) {
        self.undo_notes.request_undo();
        if let (Ok(values), Ok(sorted_sets), Ok(sequence)) = (
            self.values.try_write(),
            self.sorted_sets.try_write(),
            self.sequence.try_write(),
        ) {
            self.apply_undo(ResultGuards {
                values,
                sorted_sets,
                sequence,
            });
        }
    }

    /// Completes an undo that had to wait for a reader.
    pub(super) async fn finish_undo(&self) {
        if self.undo_notes.undo_is_pending() {
            // Boxed, so that the locks take no room in the future of each call.
            Box::pin(self.wait_and_undo()).await;
        }
    }

    async fn wait_and_undo(&self) {
        self.apply_undo(ResultGuards {
            values: self.values.write().await,
            sorted_sets: self.sorted_sets.write().await,
            sequence: self.sequence.write().await,
        });
    }

    fn apply_undo(&self, mut guards: ResultGuards<'_>) {
        for note in self.undo_notes.take_pending() {
            guards.undo(note);
        }
    }
}

#[async_trait]
impl AccumulatorIndex for InMemoryResultIndex {
    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        self.finish_undo().await;
        let data = self.values.read().await;
        let hash_key = get_hash_key(owner, key);
        match data.get(&hash_key) {
            None => return Ok(None),
            Some(f) => return Ok(Some(f.clone())),
        }
    }

    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let hash_key = get_hash_key(&owner, &key);
        let mut data = self.values.write().await;
        let replaced = match value {
            None => data.remove(&hash_key),
            Some(v) => data.insert(hash_key, v),
        };
        self.undo_notes
            .record(|| ResultNote::Value(hash_key, replaced));
        Ok(())
    }

    async fn clear(&self) -> Result<(), IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut values = self.values.write().await;
        let mut sorted_sets = self.sorted_sets.write().await;
        self.undo_notes.record(|| {
            ResultNote::Cleared(
                std::mem::take(&mut *values),
                std::mem::take(&mut *sorted_sets),
            )
        });
        values.clear();
        sorted_sets.clear();

        Ok(())
    }
}

fn get_hash_key(owner: &ResultOwner, key: &ResultKey) -> u64 {
    let mut hasher = DefaultHasher::new();
    owner.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}

#[async_trait]
impl LazySortedSetStore for InMemoryResultIndex {
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<ordered_float::OrderedFloat<f64>>,
    ) -> Result<Option<(ordered_float::OrderedFloat<f64>, isize)>, crate::interface::IndexError>
    {
        self.finish_undo().await;
        let data = self.sorted_sets.read().await;
        match data.get(&set_id) {
            None => Ok(None),
            Some(set) => match value {
                None => match set.iter().next() {
                    None => Ok(None),
                    Some((k, v)) => Ok(Some((*k, *v))),
                },
                Some(v) => match set.range((Bound::Excluded(v), Bound::Unbounded)).next() {
                    None => Ok(None),
                    Some((k, v)) => Ok(Some((*k, *v))),
                },
            },
        }
    }

    async fn get_value_count(
        &self,
        set_id: u64,
        value: ordered_float::OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        self.finish_undo().await;
        let data = self.sorted_sets.read().await;
        match data.get(&set_id) {
            None => Ok(0),
            Some(set) => match set.get(&value) {
                None => Ok(0),
                Some(count) => Ok(*count),
            },
        }
    }

    async fn increment_value_count(
        &self,
        set_id: u64,
        value: ordered_float::OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        if delta == 0 {
            return Ok(());
        }

        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut data = self.sorted_sets.write().await;
        self.undo_notes.record(|| {
            let count = data
                .get(&set_id)
                .and_then(|set| set.get_key_value(&value))
                .map(|(value, count)| (*value, *count));
            ResultNote::Count(set_id, value, count)
        });
        let set = data.entry(set_id).or_insert(BTreeMap::new());

        let entry = set
            .entry(value)
            .and_modify(|v| *v += delta)
            .or_insert(delta);

        if entry.is_negative() {
            return Err(IndexError::CorruptedData);
        }

        if *entry == 0 {
            set.remove(&value);
        }

        if set.is_empty() {
            data.remove(&set_id);
        }

        Ok(())
    }
}

impl ResultIndex for InMemoryResultIndex {}

#[async_trait]
impl ResultSequenceCounter for InMemoryResultIndex {
    async fn apply_sequence(
        &self,
        sequence: u64,
        source_change_id: &str,
    ) -> Result<(), IndexError> {
        self.finish_undo().await;
        self.undo_notes.may_write()?;
        let mut data = self.sequence.write().await;
        self.undo_notes
            .record(|| ResultNote::Sequence(data.clone()));
        data.sequence = sequence;
        data.source_change_id = Arc::from(source_change_id);
        Ok(())
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        self.finish_undo().await;
        let data = self.sequence.read().await;
        Ok(data.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ordered_float::OrderedFloat;

    #[tokio::test]
    async fn increment_value_count_prunes_emptied_set_id() {
        let index = InMemoryResultIndex::new();
        let set_id = 42u64;
        let value = OrderedFloat(1.5f64);

        // Add a value, then drive its count back to zero.
        index.increment_value_count(set_id, value, 1).await.unwrap();
        index
            .increment_value_count(set_id, value, -1)
            .await
            .unwrap();

        // The value is gone...
        assert_eq!(index.get_value_count(set_id, value).await.unwrap(), 0);
        assert_eq!(index.get_next(set_id, None).await.unwrap(), None);

        // ...and the now-empty inner BTreeMap must not be retained.
        let data = index.sorted_sets.read().await;
        assert!(
            !data.contains_key(&set_id),
            "emptied set_id should be pruned from sorted_sets"
        );
        assert!(data.is_empty());
    }

    #[tokio::test]
    async fn increment_value_count_retains_nonempty_set_id() {
        let index = InMemoryResultIndex::new();
        let set_id = 7u64;
        let a = OrderedFloat(1.0f64);
        let b = OrderedFloat(2.0f64);

        index.increment_value_count(set_id, a, 1).await.unwrap();
        index.increment_value_count(set_id, b, 1).await.unwrap();

        // Remove only one value; the set_id must remain because b still has a count.
        index.increment_value_count(set_id, a, -1).await.unwrap();

        assert_eq!(index.get_value_count(set_id, a).await.unwrap(), 0);
        assert_eq!(index.get_value_count(set_id, b).await.unwrap(), 1);

        let data = index.sorted_sets.read().await;
        assert!(data.contains_key(&set_id));
    }

    #[tokio::test]
    async fn increment_value_count_prunes_only_the_drained_set_id() {
        let index = InMemoryResultIndex::new();
        let set_id_a = 100u64;
        let set_id_b = 200u64;
        let value = OrderedFloat(3.0f64);

        // Two active groups (high-cardinality scenario from the bug report).
        index
            .increment_value_count(set_id_a, value, 1)
            .await
            .unwrap();
        index
            .increment_value_count(set_id_b, value, 1)
            .await
            .unwrap();

        // Fully drain only set_id_a.
        index
            .increment_value_count(set_id_a, value, -1)
            .await
            .unwrap();

        // set_id_a is pruned; set_id_b survives intact with its count.
        let data = index.sorted_sets.read().await;
        assert!(
            !data.contains_key(&set_id_a),
            "drained set_id_a should be pruned"
        );
        assert!(
            data.contains_key(&set_id_b),
            "untouched set_id_b must be retained"
        );
        assert_eq!(data.len(), 1);
        drop(data);

        assert_eq!(index.get_value_count(set_id_b, value).await.unwrap(), 1);
    }
}
