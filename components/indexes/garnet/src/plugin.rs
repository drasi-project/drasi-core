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

//! The Garnet/Redis index backend.
//!
//! [`GarnetIndexProvider`] implements Drasi Core's `IndexBackendPlugin` for
//! Redis/Garnet-based distributed storage. A DrasiLib instance registers the
//! graph-scoped [`crate::provider::GarnetGraphIndexProvider`] instead (see
//! the crate documentation).

use async_trait::async_trait;
use drasi_core::interface::{CreatedIndexes, IndexBackendPlugin, IndexError, IndexSet};
use drasi_core::{interface::StorageScope, ComponentId};
use std::sync::Arc;

use crate::checkpoint::GarnetCheckpointStore;
use crate::element_index::GarnetElementIndex;
use crate::future_queue::GarnetFutureQueue;
use crate::live_results::GarnetLiveResultsWriter;
use crate::outbox::GarnetOutboxWriter;
use crate::result_index::GarnetResultIndex;
use crate::session_state::{GarnetSessionControl, GarnetSessionState};

/// Garnet/Redis index backend provider.
///
/// This provider creates Redis/Garnet-backed indexes for distributed storage.
/// All indexes for a query share a single `MultiplexedConnection`, reducing
/// connection overhead.
///
/// # Configuration
///
/// - `connection_string`: Redis connection URL (e.g., "redis://localhost:6379")
/// - `cache_size`: Optional local cache size for improved read performance
/// - `enable_archive`: Enable archive index for `past()` function support
///
/// # Key Structure
///
/// The provider uses Redis hash tags `{query_id}` so all keys for a query
/// hash to the same Redis Cluster slot:
/// ```text
/// ei:{my-query}:source1:elem1   - Element data
/// ari:{my-query}:42             - Accumulator/result data
/// fqi:{my-query}                - Future queue
/// ```
///
/// # Caching
///
/// When `cache_size` is specified, a local LRU cache is added in front of Redis
/// for frequently accessed elements and results. This improves read performance
/// but adds memory overhead.
pub struct GarnetIndexProvider {
    connection_string: String,
    cache_size: Option<usize>,
    enable_archive: bool,
}

impl GarnetIndexProvider {
    /// Creates a new Garnet/Redis index provider.
    ///
    /// # Arguments
    ///
    /// * `connection_string` - Redis connection URL (e.g., "redis://localhost:6379")
    /// * `cache_size` - Optional local cache size for improved read performance
    /// * `enable_archive` - Enable archive index for point-in-time queries
    ///
    /// # Example
    ///
    /// ```
    /// use drasi_index_garnet::GarnetIndexProvider;
    ///
    /// // Without caching
    /// let provider = GarnetIndexProvider::new("redis://localhost:6379", None, true);
    ///
    /// // With caching (1000 element cache)
    /// let provider = GarnetIndexProvider::new("redis://localhost:6379", Some(1000), false);
    /// ```
    pub fn new(
        connection_string: impl Into<String>,
        cache_size: Option<usize>,
        enable_archive: bool,
    ) -> Self {
        Self {
            connection_string: connection_string.into(),
            cache_size,
            enable_archive,
        }
    }

    /// Returns the configured connection string.
    pub fn connection_string(&self) -> &str {
        &self.connection_string
    }

    /// Returns the configured cache size.
    pub fn cache_size(&self) -> Option<usize> {
        self.cache_size
    }

    /// Checks if archive is enabled.
    pub fn is_archive_enabled(&self) -> bool {
        self.enable_archive
    }

    /// Creates indexes under a storage scope while binding output to a logical query.
    ///
    /// The primary query keeps the scope's existing output keys. Other output
    /// identities are isolated within that scope's Redis Cluster hash tag.
    pub async fn create_scoped_indexes(
        &self,
        storage_scope: &StorageScope,
        query_id: &ComponentId,
    ) -> Result<CreatedIndexes, IndexError> {
        let client = redis::Client::open(self.connection_string.as_str())
            .map_err(IndexError::connection_failed)?;
        let connection = client
            .get_multiplexed_async_connection()
            .await
            .map_err(IndexError::connection_failed)?;
        crate::storage_format::ensure_current(&connection).await?;

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = Arc::new(GarnetSessionControl::new(session_state.clone()));

        let element_index = Arc::new(GarnetElementIndex::new(
            storage_scope,
            query_id,
            connection.clone(),
            self.enable_archive,
            session_state.clone(),
        ));
        let result_index = Arc::new(GarnetResultIndex::new(
            storage_scope,
            query_id,
            connection.clone(),
            session_state.clone(),
        ));
        let future_queue = Arc::new(GarnetFutureQueue::new(
            storage_scope,
            query_id,
            connection.clone(),
            session_state.clone(),
        ));
        let checkpoint_store = Arc::new(GarnetCheckpointStore::new(
            storage_scope,
            query_id,
            connection.clone(),
            session_state.clone(),
        ));
        let outbox_writer = Arc::new(
            GarnetOutboxWriter::new(storage_scope, query_id, connection.clone())
                .with_session_state(session_state.clone()),
        );
        let live_results_writer = Arc::new(
            GarnetLiveResultsWriter::new(storage_scope, query_id, connection)
                .with_session_state(session_state),
        );

        Ok(CreatedIndexes {
            set: IndexSet {
                element_index: element_index.clone(),
                archive_index: element_index,
                result_index,
                future_queue,
                session_control,
            },
            checkpoint_store: Some(checkpoint_store),
            outbox_writer: Some(outbox_writer),
            live_results_writer: Some(live_results_writer),
        })
    }
}

#[async_trait]
impl IndexBackendPlugin for GarnetIndexProvider {
    async fn create_indexes(&self, query_id: &ComponentId) -> Result<CreatedIndexes, IndexError> {
        self.create_scoped_indexes(&StorageScope::default(), query_id)
            .await
    }

    async fn create_scoped_indexes(
        &self,
        storage_scope: &StorageScope,
        query_id: &ComponentId,
    ) -> Result<CreatedIndexes, IndexError> {
        GarnetIndexProvider::create_scoped_indexes(self, storage_scope, query_id).await
    }

    /// The server's persistence is its own configuration, which this
    /// backend does not know.
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::UNKNOWN
    }

    fn supports_atomic_query_output(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_garnet_index_provider_new() {
        let provider = GarnetIndexProvider::new("redis://localhost:6379", None, false); // DevSkim: ignore DS162092
        assert_eq!(provider.connection_string(), "redis://localhost:6379"); // DevSkim: ignore DS162092
        assert!(provider.cache_size().is_none());
        assert!(!provider.is_archive_enabled());
    }

    #[test]
    fn test_garnet_index_provider_new_with_cache() {
        let provider = GarnetIndexProvider::new("redis://localhost:6379", Some(1000), true); // DevSkim: ignore DS162092
        assert_eq!(provider.connection_string(), "redis://localhost:6379"); // DevSkim: ignore DS162092
        assert_eq!(provider.cache_size(), Some(1000));
        assert!(provider.is_archive_enabled());
    }

    #[test]
    fn test_garnet_index_provider_connection_string_from_string() {
        let provider = GarnetIndexProvider::new(String::from("redis://myhost:1234"), None, false); // DevSkim: ignore DS162092
        assert_eq!(provider.connection_string(), "redis://myhost:1234"); // DevSkim: ignore DS162092
    }

    #[test]
    fn test_garnet_index_provider_declares_no_durability() {
        let provider = GarnetIndexProvider::new("redis://localhost:6379", None, false); // DevSkim: ignore DS162092
                                                                                        // The server's persistence is its own configuration: undeclared, so
                                                                                        // the backend counts as volatile.
        assert_eq!(
            provider.durability(),
            drasi_core::interface::StorageDurability::UNKNOWN
        );
        assert!(provider.durability().is_volatile());
        assert!(provider.supports_atomic_query_output());
    }

    #[test]
    fn test_garnet_index_provider_large_cache_size() {
        let provider = GarnetIndexProvider::new("redis://localhost:6379", Some(1_000_000), false); // DevSkim: ignore DS162092
        assert_eq!(provider.cache_size(), Some(1_000_000));
    }

    #[test]
    fn test_garnet_index_provider_zero_cache_size() {
        // Zero cache size should be valid (effectively no caching)
        let provider = GarnetIndexProvider::new("redis://localhost:6379", Some(0), false); // DevSkim: ignore DS162092
        assert_eq!(provider.cache_size(), Some(0));
    }

    #[test]
    fn test_garnet_index_provider_connection_string_with_auth() {
        // Test connection string with authentication
        let provider = GarnetIndexProvider::new("redis://:password@localhost:6379/0", None, false); // DevSkim: ignore DS137138 DS162092
        assert_eq!(
            provider.connection_string(),
            "redis://:password@localhost:6379/0" // DevSkim: ignore DS137138 DS162092
        );
    }

    #[test]
    fn test_garnet_index_provider_connection_string_with_tls() {
        // Test connection string with TLS
        let provider = GarnetIndexProvider::new("rediss://localhost:6379", None, false); // DevSkim: ignore DS162092
        assert_eq!(provider.connection_string(), "rediss://localhost:6379"); // DevSkim: ignore DS162092
    }
}
