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
    hash::{Hash, Hasher},
    sync::Arc,
};

use async_trait::async_trait;
use ordered_float::OrderedFloat;
use std::hash::DefaultHasher;
use tokio::sync::RwLock;

use super::lru::SafeLru;

use crate::{
    evaluation::functions::aggregation::ValueAccumulator,
    interface::{
        AccumulatorIndex, IndexError, LazySortedSetStore, ResultIndex, ResultKey, ResultOwner,
        ResultSequence, ResultSequenceCounter,
    },
};

pub struct CachedResultIndex {
    inner: Arc<dyn ResultIndex>,

    value_cache: Arc<RwLock<SafeLru<u64, ValueAccumulator>>>,
    set_count_cache: Arc<RwLock<SafeLru<(u64, OrderedFloat<f64>), isize>>>,
}

impl CachedResultIndex {
    pub fn new(inner: Arc<dyn ResultIndex>, cache_size: usize) -> Self {
        log::info!("using cached result index with cache size {cache_size}");

        CachedResultIndex {
            inner,
            value_cache: Arc::new(RwLock::new(SafeLru::new(cache_size))),
            set_count_cache: Arc::new(RwLock::new(SafeLru::new(cache_size))),
        }
    }
}

#[async_trait]
impl AccumulatorIndex for CachedResultIndex {
    async fn clear(&self) -> Result<(), IndexError> {
        self.inner.clear().await?;

        let mut value_cache = self.value_cache.write().await;
        value_cache.purge();

        let mut set_count_cache = self.set_count_cache.write().await;
        set_count_cache.purge();

        Ok(())
    }

    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        // This cache has no commit/rollback hook; deletion frontiers must not outlive rollback.
        if matches!(owner, ResultOwner::ElementTombstone) {
            return self.inner.get(key, owner).await;
        }
        let cache_key = get_hash_key(owner, key);

        {
            let mut cache = self.value_cache.write().await;
            if let Some(v) = cache.get(&cache_key) {
                return Ok(Some(v.clone()));
            }
        }

        let value = self.inner.get(key, owner).await?;
        if let Some(v) = &value {
            let mut cache = self.value_cache.write().await;
            cache.put(cache_key, v.clone());
        }
        Ok(value)
    }

    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        if matches!(owner, ResultOwner::ElementTombstone) {
            return self.inner.set(key, owner, value).await;
        }
        let cache_key = get_hash_key(&owner, &key);

        self.inner.set(key, owner, value.clone()).await?;

        let mut cache = self.value_cache.write().await;
        match value {
            None => {
                cache.remove(&cache_key);
            }
            Some(v) => cache.put(cache_key, v),
        };

        Ok(())
    }
}

#[async_trait]
impl LazySortedSetStore for CachedResultIndex {
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        self.inner.get_next(set_id, value).await
    }

    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        let cache_key = (set_id, value);

        {
            let mut cache = self.set_count_cache.write().await;
            if let Some(v) = cache.get(&cache_key) {
                return Ok(*v);
            }
        }

        let count = self.inner.get_value_count(set_id, value).await?;
        let mut cache = self.set_count_cache.write().await;
        cache.put(cache_key, count);
        Ok(count)
    }

    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        self.inner
            .increment_value_count(set_id, value, delta)
            .await?;

        let cache_key = (set_id, value);
        let mut cache = self.set_count_cache.write().await;

        // On a miss the stored count is unknown here, so nothing is cached.
        if let Some(count) = cache.get_mut(&cache_key) {
            *count += delta;
        }

        Ok(())
    }
}

impl ResultIndex for CachedResultIndex {}

#[async_trait]
impl ResultSequenceCounter for CachedResultIndex {
    async fn apply_sequence(
        &self,
        sequence: u64,
        source_change_id: &str,
    ) -> Result<(), IndexError> {
        self.inner.apply_sequence(sequence, source_change_id).await
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        self.inner.sequence().await
    }
}

fn get_hash_key(owner: &ResultOwner, key: &ResultKey) -> u64 {
    let mut hasher = DefaultHasher::new();
    owner.hash(&mut hasher);
    key.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::in_memory_index::in_memory_result_index::InMemoryResultIndex;

    #[tokio::test]
    async fn increment_on_a_cache_miss_keeps_the_stored_count() {
        let inner = Arc::new(InMemoryResultIndex::new());
        let set_id = 7;
        let value = OrderedFloat(1.5);
        inner.increment_value_count(set_id, value, 5).await.unwrap();

        let cached = CachedResultIndex::new(inner, 3);
        cached
            .increment_value_count(set_id, value, 2)
            .await
            .unwrap();
        assert_eq!(cached.get_value_count(set_id, value).await.unwrap(), 7);

        // A cached count follows later increments.
        cached
            .increment_value_count(set_id, value, -3)
            .await
            .unwrap();
        assert_eq!(cached.get_value_count(set_id, value).await.unwrap(), 4);
    }
}
