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

//! In-memory implementation of [`LiveResultsWriter`].
//!
//! Keeps each query's live result rows in a `BTreeMap<u64, Vec<u8>>` ordered by
//! row signature. Suitable for testing and volatile backends.

use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::interface::{IndexError, LiveResultsWriter, OutboxPageLimits, RowMutation};
use crate::ComponentId;

/// In-memory live results writer for testing and volatile use.
///
/// Stores rows keyed by `(query_id, row_signature)`. Mutations apply
/// immediately (no transactional batching).
pub struct InMemoryLiveResultsWriter {
    data: RwLock<HashMap<ComponentId, BTreeMap<u64, Vec<u8>>>>,
}

impl Default for InMemoryLiveResultsWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryLiveResultsWriter {
    pub fn new() -> Self {
        Self {
            data: RwLock::new(HashMap::new()),
        }
    }
}

#[async_trait]
impl LiveResultsWriter for InMemoryLiveResultsWriter {
    async fn apply_mutations(
        &self,
        query_id: &ComponentId,
        mutations: &[RowMutation<'_>],
    ) -> Result<(), IndexError> {
        let mut store = self.data.write().await;
        let rows = store.entry(query_id.clone()).or_default();
        for m in mutations {
            match m.data {
                Some(data) => {
                    rows.insert(m.row_signature, data.to_vec());
                }
                None => {
                    rows.remove(&m.row_signature);
                }
            }
        }
        Ok(())
    }

    async fn read_snapshot(
        &self,
        query_id: &ComponentId,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        let store = self.data.read().await;
        let entries = match store.get(query_id) {
            Some(map) => map.iter().map(|(sig, data)| (*sig, data.clone())).collect(),
            None => Vec::new(),
        };
        Ok(entries)
    }

    async fn read_page(
        &self,
        query_id: &ComponentId,
        after_signature: Option<u64>,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        let store = self.data.read().await;
        let mut entries = Vec::new();
        let mut bytes = 0;
        if let Some(rows) = store.get(query_id) {
            let start = match after_signature {
                Some(after) => Bound::Excluded(after),
                None => Bound::Unbounded,
            };
            for (signature, data) in rows.range((start, Bound::Unbounded)) {
                if !limits.admits(entries.len(), bytes, data.len()) {
                    break;
                }
                bytes += data.len();
                entries.push((*signature, data.clone()));
            }
        }
        Ok(entries)
    }

    async fn clear(&self, query_id: &ComponentId) -> Result<(), IndexError> {
        let mut store = self.data.write().await;
        store.remove(query_id);
        Ok(())
    }

    async fn row_count(&self, query_id: &ComponentId) -> Result<usize, IndexError> {
        let store = self.data.read().await;
        Ok(store.get(query_id).map_or(0, |m| m.len()))
    }
}
