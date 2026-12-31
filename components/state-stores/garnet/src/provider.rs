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
//! identities are isolated within the same Redis Cluster hash tag. Every
//! operation of a bundle runs in its `BlockingScope`, which owns a command
//! whose caller stopped waiting until the server has answered it.

mod checkpoint;
mod config;
mod factory;
mod session;

pub use factory::{plugin, GarnetStateStoreFactory, CONFIGURATION_VERSION, GARNET_KIND};

use std::sync::Arc;

use async_trait::async_trait;
use drasi_core::{
    graph::{
        BlockingScope, BundleResource, IndexBundle, ScopedIndex, StateStore, StorageOwner,
        StoreInventory, TransactionDomain,
    },
    interface::{IndexError, IndexSet, SessionControl, StorageDurability},
};
use drasi_core::{interface::StorageScope, ComponentId};
use redis::IntoConnectionInfo;

use crate::{
    element_index::GarnetElementIndex, future_queue::GarnetFutureQueue,
    result_index::GarnetResultIndex, GarnetLiveResultsWriter, GarnetOutboxWriter,
    GarnetSessionControl, GarnetSessionState,
};

use checkpoint::ScopedCheckpointStore;
use session::SessionCleanup;

/// The graph-scoped Garnet/Redis state store: each component's keys carry its
/// own hash tag, the storage key of its graph scope and component ID.
pub struct GarnetGraphStateStore {
    connection_string: String,
    username: Option<String>,
    password: Option<String>,
    enable_archive: bool,
    durability: StorageDurability,
}

impl GarnetGraphStateStore {
    /// Creates a provider that declares no storage durability: the server's
    /// persistence is not visible to it, so persistent queries refuse it
    /// until [`Self::with_durability`] declares what the server guarantees.
    pub fn new(connection_string: impl Into<String>, enable_archive: bool) -> Self {
        Self {
            connection_string: connection_string.into(),
            username: None,
            password: None,
            enable_archive,
            durability: StorageDurability::UNKNOWN,
        }
    }

    /// Authenticates as `username` (the server's default user when `None`)
    /// with `password`, in place of any credentials in the connection URL.
    pub fn with_credentials(mut self, username: Option<String>, password: String) -> Self {
        self.username = username;
        self.password = Some(password);
        self
    }

    /// Declares the failures committed data survives, as the Redis or Garnet
    /// server's persistence and eviction configuration guarantees them.
    pub fn with_durability(mut self, durability: StorageDurability) -> Self {
        self.durability = durability;
        self
    }

    async fn connect(&self) -> Result<redis::aio::MultiplexedConnection, IndexError> {
        let mut connection = self
            .connection_string
            .as_str()
            .into_connection_info()
            .map_err(crate::failure::redis)?;
        if self.password.is_some() {
            connection.redis.username.clone_from(&self.username);
            connection.redis.password.clone_from(&self.password);
        }
        redis::Client::open(connection)
            .map_err(crate::failure::redis)?
            .get_multiplexed_async_connection()
            .await
            .map_err(crate::failure::redis)
    }
}

/// The namespace of this provider's partitions within a database.
const NAMESPACE: &str = "computation";

fn partition(graph_id: &str) -> Result<StorageScope, IndexError> {
    if graph_id.is_empty()
        || graph_id
            .chars()
            .any(|value| value.is_control() || value.is_whitespace())
    {
        return Err(crate::failure::permanent(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "index storage scope identifiers must be nonempty without whitespace or controls",
        )));
    }
    Ok(StorageScope::new(NAMESPACE).nested(&StorageScope::new(graph_id)))
}

#[async_trait]
impl StateStore for GarnetGraphStateStore {
    async fn create_indexes(
        &self,
        graph_id: &str,
        query_id: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let partition = partition(graph_id)?;
        let connection = self.connect().await?;
        crate::storage_format::ensure_current(&connection).await?;
        let session = Arc::new(GarnetSessionState::holding(
            connection.clone(),
            crate::owners::Open::hold(&partition, query_id)?,
        ));
        let work = Arc::new(BlockingScope::default());
        let control: Arc<dyn SessionControl> = Arc::new(ScopedIndex::new(
            GarnetSessionControl::new(session.clone()),
            work.clone(),
        ));
        let domain = TransactionDomain::new(control.clone());
        let elements = Arc::new(ScopedIndex::new(
            GarnetElementIndex::new(
                &partition,
                query_id,
                connection.clone(),
                self.enable_archive,
                session.clone(),
            ),
            work.clone(),
        ));
        let results = Arc::new(ScopedIndex::new(
            GarnetResultIndex::new(&partition, query_id, connection.clone(), session.clone()),
            work.clone(),
        ));
        let futures = Arc::new(ScopedIndex::new(
            GarnetFutureQueue::new(&partition, query_id, connection.clone(), session.clone()),
            work.clone(),
        ));
        let cleanup = Arc::new(SessionCleanup::new(session.clone(), work.clone()));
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
                Arc::new(ScopedIndex::new(
                    ScopedCheckpointStore::new(
                        &partition,
                        query_id,
                        connection.clone(),
                        session.clone(),
                    ),
                    work.clone(),
                )),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(ScopedIndex::new(
                    GarnetOutboxWriter::new(&partition, query_id, connection.clone())
                        .with_session_state(session.clone()),
                    work.clone(),
                )),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(ScopedIndex::new(
                    GarnetLiveResultsWriter::new(&partition, query_id, connection)
                        .with_session_state(session),
                    work,
                )),
                &domain,
            )),
        )
        .map(|indexes| {
            indexes
                .with_cleanup(cleanup)
                .with_durability(self.durability)
        })
        .map_err(crate::failure::permanent)
    }

    /// Every partition of the database in this provider's `computation`
    /// namespace, by graph scope and owner; a hash tag that names no owner
    /// is unmapped. Partitions of another namespace in the same database are
    /// another provider's and are not listed.
    async fn inventory(&self) -> Result<StoreInventory, IndexError> {
        let connection = self.connect().await?;
        let (owners, mut unmapped) = crate::owners::list(&connection).await?;
        let mut listed = Vec::new();
        for (scope, owner) in owners {
            match scope.segments() {
                [namespace, graph] if namespace == NAMESPACE => listed.push(StorageOwner {
                    scope: graph.clone(),
                    owner,
                }),
                [namespace, ..] if namespace != NAMESPACE => {}
                _ => unmapped.push(scope.component_key(&owner)),
            }
        }
        unmapped.sort();
        Ok(StoreInventory::Listed {
            owners: listed,
            unmapped,
        })
    }

    /// Deletes every key of the owner's partition; refused while a bundle of
    /// this process holds it.
    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        let partition = partition(&owner.scope)?;
        let connection = self.connect().await?;
        crate::owners::erase(&connection, &partition, &owner.owner).await
    }

    fn has_archive(&self) -> bool {
        self.enable_archive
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
        let provider = GarnetGraphStateStore::new("not-a-redis-url", false);
        let query = ComponentId::try_new("70a753ff-f396-5582-91b3-1c2f5948550c").unwrap();
        let error = provider.create_indexes("", &query).await.err().unwrap();
        assert!(error.to_string().contains("scope identifiers"));
    }
}
