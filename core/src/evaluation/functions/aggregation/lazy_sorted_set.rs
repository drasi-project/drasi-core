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
    collections::{btree_map::Entry, BTreeMap},
    hash::{Hash, Hasher},
    sync::Arc,
};

use ordered_float::OrderedFloat;

use crate::hashing::FxHasher;
use crate::interface::IndexError;
use crate::{evaluation::variable_value::VariableValue, interface::LazySortedSetStore};

#[derive(Clone)]
pub struct SortedSetEntryCount {
    pub snapshot: isize,
    pub delta: isize,
}

pub type SortedSetChangeLog = BTreeMap<OrderedFloat<f64>, SortedSetEntryCount>;

/// A counted sorted set of numbers in a [`LazySortedSetStore`], with the
/// changes made through it kept until [`LazySortedSet::commit`].
///
/// Beside the values it keeps a second counted set, its tags (for `min` and
/// `max`, the kinds of the values), so a reader with no value of its own
/// knows what the values are.
#[derive(Clone)]
pub struct LazySortedSet {
    set_id: u64,
    change_log: SortedSetChangeLog,
    tag_set_id: u64,
    tag_changes: BTreeMap<OrderedFloat<f64>, isize>,
    store: Arc<dyn LazySortedSetStore>,
}

impl LazySortedSet {
    pub fn new(
        position_in_query: usize,
        grouping_values: &Vec<VariableValue>,
        store: Arc<dyn LazySortedSetStore>,
    ) -> LazySortedSet {
        let mut hasher = FxHasher::default();
        position_in_query.hash(&mut hasher);
        for value in grouping_values {
            value.hash_for_groupby(&mut hasher);
        }
        let set_id = hasher.finish();
        // The tag set's key is the same group's hash with a marker after it.
        "tags".hash(&mut hasher);

        LazySortedSet {
            set_id,
            change_log: SortedSetChangeLog::new(),
            tag_set_id: hasher.finish(),
            tag_changes: BTreeMap::new(),
            store,
        }
    }

    pub async fn head(&self) -> Result<Option<f64>, IndexError> {
        let mut storage_cursor = self.store.get_next(self.set_id, None).await?;

        for (val, entry) in &self.change_log {
            if let Some(sc) = storage_cursor {
                if val > &sc.0 {
                    return Ok(Some(sc.0.into()));
                }
                storage_cursor = self.store.get_next(self.set_id, Some(sc.0)).await?;
            }

            if entry.snapshot + entry.delta > 0 {
                return Ok(Some(val.0));
            }
        }

        match storage_cursor {
            Some(sc) => Ok(Some(sc.0.into())),
            None => Ok(None),
        }
    }

    /// Adds one occurrence of `value`. Fails when the stored count of `value` cannot
    /// be read.
    pub async fn insert(&mut self, value: f64) -> Result<(), IndexError> {
        match self.change_log.entry(value.into()) {
            Entry::Occupied(mut entry) => {
                entry.get_mut().delta += 1;
            }
            Entry::Vacant(entry) => {
                let stored_count = self
                    .store
                    .get_value_count(self.set_id, value.into())
                    .await?;
                entry.insert(SortedSetEntryCount {
                    snapshot: stored_count,
                    delta: 1,
                });
            }
        };
        Ok(())
    }

    /// Removes one occurrence of `value`. Fails when the stored count of `value` cannot
    /// be read.
    pub async fn remove(&mut self, value: f64) -> Result<(), IndexError> {
        match self.change_log.entry(value.into()) {
            Entry::Occupied(mut entry) => {
                entry.get_mut().delta -= 1;
            }
            Entry::Vacant(entry) => {
                let stored_count = self
                    .store
                    .get_value_count(self.set_id, value.into())
                    .await?;
                entry.insert(SortedSetEntryCount {
                    snapshot: stored_count,
                    delta: -1,
                });
            }
        };
        Ok(())
    }

    /// Adds `delta` to the count of `tag` in the tag set.
    pub fn change_tag(&mut self, tag: f64, delta: isize) {
        *self.tag_changes.entry(tag.into()).or_insert(0) += delta;
    }

    /// The smallest tag with a positive count, uncommitted changes included.
    pub async fn first_tag(&self) -> Result<Option<f64>, IndexError> {
        let mut stored = self.store.get_next(self.tag_set_id, None).await?;
        let mut pending = self.tag_changes.iter().peekable();
        loop {
            let (tag, count) = match (stored, pending.peek()) {
                (None, None) => return Ok(None),
                (Some((tag, count)), None) => (tag, count),
                (Some((tag, count)), Some((pending_tag, _))) if tag < **pending_tag => (tag, count),
                (Some((tag, count)), Some((pending_tag, delta))) if tag == **pending_tag => {
                    (tag, count + **delta)
                }
                (_, Some((pending_tag, delta))) => (**pending_tag, **delta),
            };
            if count > 0 {
                return Ok(Some(tag.0));
            }
            if pending
                .peek()
                .is_some_and(|(pending_tag, _)| **pending_tag == tag)
            {
                pending.next();
            }
            if stored.is_some_and(|(stored_tag, _)| stored_tag == tag) {
                stored = self.store.get_next(self.tag_set_id, Some(tag)).await?;
            }
        }
    }

    pub async fn commit(&mut self) -> Result<(), IndexError> {
        for (value, entry) in &self.change_log {
            self.store
                .increment_value_count(self.set_id, *value, entry.delta)
                .await?;
        }
        self.change_log.clear();
        for (tag, delta) in &self.tag_changes {
            if *delta != 0 {
                self.store
                    .increment_value_count(self.tag_set_id, *tag, *delta)
                    .await?;
            }
        }
        self.tag_changes.clear();
        Ok(())
    }
}
