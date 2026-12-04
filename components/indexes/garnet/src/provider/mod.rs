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

//! Graph-scoped Garnet resources. Indexes, checkpoints, outbox retention, and
//! live rows share one session buffer and commit through one MULTI/EXEC.
//! Primary output keeps the existing graph partition keys; auxiliary output
//! identities are isolated within the same Redis Cluster hash tag.

mod checkpoint;
mod factory;

pub use factory::{plugin, GarnetIndexesFactory, CONFIGURATION_VERSION, GARNET_INDEXES};

use std::sync::Arc;

use async_trait::async_trait;
use drasi_core::{
    graph::{BundleResource, IndexBundle, IndexProvider, TransactionDomain},
    interface::{IndexError, IndexSet, SessionControl, StorageDurability},
};
use drasi_core::{interface::StorageScope, ComponentId};

use crate::{
    element_index::GarnetElementIndex, future_queue::GarnetFutureQueue,
    result_index::GarnetResultIndex, GarnetLiveResultsWriter, GarnetOutboxWriter,
    GarnetSessionControl, GarnetSessionState,
};

use checkpoint::ScopedCheckpointStore;

/// The graph-scoped Garnet/Redis index provider: each query's indexes live
/// under its own key prefix, scoped by instance, graph and query.
pub struct GarnetGraphIndexProvider {
    connection_string: String,
    enable_archive: bool,
    durability: StorageDurability,
}

impl GarnetGraphIndexProvider {
    /// Creates a provider that declares no storage durability: the server's
    /// persistence is not visible to it, so persistent queries refuse it
    /// until [`Self::with_durability`] declares what the server guarantees.
    pub fn new(connection_string: impl Into<String>, enable_archive: bool) -> Self {
        Self {
            connection_string: connection_string.into(),
            enable_archive,
            durability: StorageDurability::UNKNOWN,
        }
    }

    /// Declares the failures committed data survives, as the Redis or Garnet
    /// server's persistence and eviction configuration guarantees them.
    pub fn with_durability(mut self, durability: StorageDurability) -> Self {
        self.durability = durability;
        self
    }
}

fn partition(graph_id: &str) -> Result<StorageScope, IndexError> {
    for id in [graph_id] {
        if id.is_empty()
            || id
                .chars()
                .any(|value| value.is_control() || value.is_whitespace())
        {
            return Err(IndexError::other(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "index storage scope identifiers must be nonempty without whitespace or controls",
            )));
        }
    }
    Ok(StorageScope::new("computation").nested(&StorageScope::new(graph_id)))
}

#[async_trait]
impl IndexProvider for GarnetGraphIndexProvider {
    async fn create_indexes(
        &self,
        graph_id: &str,
        query_id: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let partition = partition(graph_id)?;
        let connection = redis::Client::open(self.connection_string.as_str())
            .map_err(IndexError::connection_failed)?
            .get_multiplexed_async_connection()
            .await
            .map_err(IndexError::connection_failed)?;
        crate::storage_format::ensure_current(&connection).await?;
        let session = Arc::new(GarnetSessionState::new(connection.clone()));
        let control: Arc<dyn SessionControl> = Arc::new(GarnetSessionControl::new(session.clone()));
        let domain = TransactionDomain::new(control.clone());
        let elements = Arc::new(GarnetElementIndex::new(
            &partition,
            query_id,
            connection.clone(),
            self.enable_archive,
            session.clone(),
        ));
        let results = Arc::new(GarnetResultIndex::new(
            &partition,
            query_id,
            connection.clone(),
            session.clone(),
        ));
        let futures = Arc::new(GarnetFutureQueue::new(
            &partition,
            query_id,
            connection.clone(),
            session.clone(),
        ));
        IndexBundle::try_new(
            IndexSet {
                element_index: elements.clone(),
                archive_index: elements,
                result_index: results,
                future_queue: futures,
                session_control: control,
            },
            Some(domain.clone()),
            Some(BundleResource::participating(
                Arc::new(ScopedCheckpointStore::new(
                    &partition,
                    query_id,
                    connection.clone(),
                    session.clone(),
                )),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(
                    GarnetOutboxWriter::new(&partition, query_id, connection.clone())
                        .with_session_state(session.clone()),
                ),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(
                    GarnetLiveResultsWriter::new(&partition, query_id, connection)
                        .with_session_state(session),
                ),
                &domain,
            )),
        )
        .map(|indexes| indexes.with_durability(self.durability))
        .map_err(IndexError::other)
    }

    fn is_volatile(&self) -> bool {
        false
    }

    fn durability(&self) -> StorageDurability {
        self.durability
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_partitions_are_distinct_per_graph() {
        assert_ne!(partition("ab").unwrap(), partition("a").unwrap());
        assert!(partition("a b").is_err());
    }

    #[tokio::test]
    async fn invalid_graph_scope_is_rejected_before_connecting() {
        let provider = GarnetGraphIndexProvider::new("not-a-redis-url", false);
        let query = ComponentId::try_new("70a753ff-f396-5582-91b3-1c2f5948550c").unwrap();
        let error = provider.create_indexes("", &query).await.err().unwrap();
        assert!(error.to_string().contains("scope identifiers"));
    }
}
