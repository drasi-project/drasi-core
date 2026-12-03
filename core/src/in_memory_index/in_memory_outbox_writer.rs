// Copyright 2025 The Drasi Authors.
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

//! In-memory implementation of [`OutboxWriter`].
//!
//! Uses a `BTreeMap<u64, Vec<u8>>` per query to store outbox entries in order.
//! Suitable for testing and volatile backends.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::interface::{IndexError, OutboxPageLimits, OutboxWriter, OutputPartition};

/// In-memory outbox writer for testing and volatile use.
///
/// Entries are stored in a `BTreeMap` keyed by sequence number, giving
/// efficient ordered access for `read_from` and `trim_to_capacity`.
pub struct InMemoryOutboxWriter {
    data: RwLock<HashMap<OutputPartition, BTreeMap<u64, Vec<u8>>>>,
}

impl Default for InMemoryOutboxWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryOutboxWriter {
    pub fn new() -> Self {
        Self {
            data: RwLock::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl OutboxWriter for InMemoryOutboxWriter {
    async fn append(
        &self,
        query_id: &OutputPartition,
        sequence: u64,
        data: &[u8],
    ) -> Result<(), IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        store
            .entry(query_id.clone())
            .or_default()
            .insert(sequence, data.to_vec());
        Ok(())
    }

    async fn read_from(
        &self,
        query_id: &OutputPartition,
        after_sequence: u64,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        query_id.validate()?;
        let store = self.data.read().await;
        let entries = match store.get(query_id) {
            Some(map) => map
                .range((
                    std::ops::Bound::Excluded(after_sequence),
                    std::ops::Bound::Unbounded,
                ))
                .map(|(seq, data)| (*seq, data.clone()))
                .collect(),
            None => Vec::new(),
        };
        Ok(entries)
    }

    async fn read_latest_sequence(
        &self,
        query_id: &OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        query_id.validate()?;
        let store = self.data.read().await;
        Ok(store
            .get(query_id)
            .and_then(|map| map.keys().next_back().copied()))
    }

    async fn read_page(
        &self,
        query_id: &OutputPartition,
        after_sequence: u64,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        query_id.validate()?;
        let store = self.data.read().await;
        let mut entries = Vec::new();
        let mut bytes = 0;
        if let Some(map) = store.get(query_id) {
            for (sequence, data) in map.range((
                std::ops::Bound::Excluded(after_sequence),
                std::ops::Bound::Unbounded,
            )) {
                if !limits.admits(entries.len(), bytes, data.len()) {
                    break;
                }
                bytes += data.len();
                entries.push((*sequence, data.clone()));
            }
        }
        Ok(entries)
    }

    async fn clear(&self, query_id: &OutputPartition) -> Result<(), IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        store.remove(query_id);
        Ok(())
    }

    async fn trim_before(
        &self,
        query_id: &OutputPartition,
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        let map = match store.get_mut(query_id) {
            Some(map) => map,
            None => return Ok(0),
        };
        let keys_to_remove: Vec<u64> = map.range(..retain_from).map(|(key, _)| *key).collect();
        let removed = keys_to_remove.len();
        for key in keys_to_remove {
            map.remove(&key);
        }
        Ok(removed)
    }

    async fn trim_to_capacity(
        &self,
        query_id: &OutputPartition,
        capacity: usize,
    ) -> Result<usize, IndexError> {
        query_id.validate()?;
        let mut store = self.data.write().await;
        let map = match store.get_mut(query_id) {
            Some(map) => map,
            None => return Ok(0),
        };
        let len = map.len();
        if len <= capacity {
            return Ok(0);
        }
        let to_remove = len - capacity;
        let keys_to_remove: Vec<u64> = map.keys().take(to_remove).copied().collect();
        for key in &keys_to_remove {
            map.remove(key);
        }
        Ok(to_remove)
    }
}

#[cfg(test)]
mod tests;
