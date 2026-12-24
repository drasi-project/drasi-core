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

//! Azure Cosmos DB Index Backend Plugin (`CosmosDbIndexProvider`).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use azure_core::credentials::TokenCredential;
use azure_data_cosmos::clients::ContainerClient;
use azure_data_cosmos::models::{
    CompositeIndex, CompositeIndexOrder, CompositeIndexProperty, IndexingMode, IndexingPolicy,
};
use drasi_core::interface::{
    CreatedIndexes, ElementIndex, IndexBackendPlugin, IndexError, IndexSet, ResultIndex,
};
pub use drasi_cosmosdb_common::CosmosDbAuth;
use drasi_cosmosdb_common::{CosmosConnectionConfig, CosmosContainerHandle};

use crate::checkpoint::CosmosCheckpointStore;
use crate::element_index::CosmosElementIndex;
use crate::future_queue::CosmosFutureQueue;
use crate::live_results::CosmosLiveResultsWriter;
use crate::outbox::CosmosOutboxWriter;
use crate::result_index::CosmosResultIndex;
use crate::session_state::{CosmosSessionControl, CosmosSessionState, DEFAULT_CACHE_CAPACITY};

/// Azure Cosmos DB (NoSQL API) index backend provider.
///
/// All index structures for a query share a single Cosmos DB container and
/// logical partition key (`/pk` = `query_id`, optionally prefixed via
/// [`with_partition_key_prefix`](Self::with_partition_key_prefix)), enabling
/// single-partition queries and atomic `TransactionalBatch` commits across
/// elements, archive, results, future queue, checkpoints, outbox, and live results.
///
/// The underlying [`ContainerClient`] is initialized lazily on first use and
/// shared across all queries created by this provider.
pub struct CosmosDbIndexProvider {
    handle: CosmosContainerHandle,
    enable_archive: bool,
    allow_chunked_commits: bool,
    cache_size: Option<usize>,
}

impl fmt::Debug for CosmosDbIndexProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CosmosDbIndexProvider")
            .field("handle", &self.handle)
            .field("enable_archive", &self.enable_archive)
            .field("allow_chunked_commits", &self.allow_chunked_commits)
            .field("cache_size", &self.cache_size)
            .finish()
    }
}

impl CosmosDbIndexProvider {
    /// Create a provider authenticated with an endpoint URL and shared account key.
    pub fn with_account_key(
        endpoint: impl Into<String>,
        key: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_account_key(
            endpoint, key, database, container,
        ))
    }

    /// Create a provider authenticated with a Cosmos DB connection string
    /// (`AccountEndpoint=...;AccountKey=...`).
    pub fn with_connection_string(
        connection_string: impl Into<String>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_connection_string(
            connection_string,
            database,
            container,
        ))
    }

    /// Create a provider authenticated with Microsoft Entra ID (`TokenCredential`).
    pub fn with_credential(
        endpoint: impl Into<String>,
        credential: Arc<dyn TokenCredential>,
        database: impl Into<String>,
        container: impl Into<String>,
    ) -> Self {
        Self::from_config(CosmosConnectionConfig::with_credential(
            endpoint, credential, database, container,
        ))
    }

    /// Create a provider from an explicit [`CosmosConnectionConfig`].
    pub fn from_config(config: CosmosConnectionConfig) -> Self {
        Self {
            handle: CosmosContainerHandle::new(config, default_indexing_policy()),
            enable_archive: false,
            allow_chunked_commits: false,
            cache_size: Some(DEFAULT_CACHE_CAPACITY),
        }
    }

    /// Configure the per-query rollback-safe committed-document LRU cache capacity.
    ///
    /// Defaults to `Some(4096)`. Pass `None` or `Some(0)` to disable in-process read caching.
    pub fn with_cache_size(mut self, cache_size: Option<usize>) -> Self {
        self.cache_size = cache_size.filter(|&c| c > 0);
        self
    }

    /// Enable or disable the archive index for `past()` temporal queries (default: `false`).
    pub fn with_enable_archive(mut self, enable_archive: bool) -> Self {
        self.enable_archive = enable_archive;
        self
    }

    /// Opt in to sequential chunked commits when a single session exceeds Cosmos DB's
    /// 100-operation / ~1.8 MB `TransactionalBatch` limit (default: `false`).
    ///
    /// When `false` (default), oversized commits fail fast before issuing any writes
    /// so partial state is never persisted. When `true`, writes split across sequential
    /// batches (with checkpoints/metadata ordered last) and log a warning.
    pub fn with_allow_chunked_commits(mut self, allow: bool) -> Self {
        self.allow_chunked_commits = allow;
        self
    }

    /// Optional prefix prepended to every logical partition key (`{prefix}{query_id}`).
    /// Useful when sharing a single Cosmos DB container across indexes, state store, and WAL.
    pub fn with_partition_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.handle.config_mut().partition_key_prefix = if prefix.is_empty() {
            None
        } else {
            Some(prefix)
        };
        self
    }

    /// Opt in to automatically creating the database and container (`/pk` + recommended
    /// composite indexing policy) if they do not exist (default: `false`).
    pub fn with_auto_create_resources(mut self, auto_create_resources: bool) -> Self {
        self.handle.config_mut().auto_create_resources = auto_create_resources;
        self
    }

    /// Enable or disable Cosmos binary JSON wire encoding (default: `true`).
    ///
    /// Must be set to `false` when connecting to the Azure Cosmos DB Linux vNext emulator.
    pub fn with_binary_encoding(mut self, enabled: bool) -> Self {
        self.handle.config_mut().binary_encoding = enabled;
        self
    }

    /// Configure client transport options for the local Azure Cosmos DB Linux vNext emulator.
    pub fn with_emulator_mode(mut self, enabled: bool) -> Self {
        self.handle.config_mut().emulator_mode = enabled;
        if enabled {
            self.handle.config_mut().binary_encoding = false;
        }
        self
    }

    /// Specify the preferred Azure region for proximity routing (e.g. `"East US"`).
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.handle.config_mut().region = Some(region.into());
        self
    }

    pub fn database(&self) -> &str {
        &self.handle.config().database
    }

    pub fn container(&self) -> &str {
        &self.handle.config().container
    }

    pub fn partition_key_prefix(&self) -> Option<&str> {
        self.handle.config().partition_key_prefix.as_deref()
    }

    pub fn is_archive_enabled(&self) -> bool {
        self.enable_archive
    }

    pub fn is_chunked_commits_allowed(&self) -> bool {
        self.allow_chunked_commits
    }

    pub fn cache_size(&self) -> Option<usize> {
        self.cache_size
    }

    pub fn is_auto_create_enabled(&self) -> bool {
        self.handle.config().auto_create_resources
    }

    pub fn is_binary_encoding_enabled(&self) -> bool {
        self.handle.config().binary_encoding
    }

    pub fn is_emulator_mode(&self) -> bool {
        self.handle.config().emulator_mode
    }

    pub fn region(&self) -> Option<&str> {
        self.handle.config().region.as_deref()
    }

    /// Return (and lazily initialize) the shared [`ContainerClient`].
    pub async fn container_client(&self) -> Result<ContainerClient, IndexError> {
        self.handle
            .container_client()
            .await
            .map_err(|e| IndexError::connection_failed(std::io::Error::other(e)))
    }
}

#[async_trait]
impl IndexBackendPlugin for CosmosDbIndexProvider {
    async fn create_indexes(&self, query_id: &str) -> Result<CreatedIndexes, IndexError> {
        let container = self.container_client().await?;
        let pk = self.handle.config().format_partition_key(query_id);

        let session_state = Arc::new(
            CosmosSessionState::new(&pk, container.clone())
                .with_allow_chunked_commits(self.allow_chunked_commits)
                .with_cache_capacity(self.cache_size.unwrap_or(0)),
        );
        let session_control = Arc::new(CosmosSessionControl::new(session_state.clone()));

        let raw_element_index = Arc::new(CosmosElementIndex::new(
            &pk,
            self.enable_archive,
            session_state.clone(),
        ));
        let raw_result_index = Arc::new(CosmosResultIndex::new(&pk, session_state.clone()));
        let future_queue = Arc::new(CosmosFutureQueue::new(&pk, session_state.clone()));
        let checkpoint_store = Arc::new(CosmosCheckpointStore::new(&pk, session_state.clone()));
        let outbox_writer = Arc::new(
            CosmosOutboxWriter::new(&pk, container.clone())
                .with_session_state(session_state.clone()),
        );
        let live_results_writer = Arc::new(
            CosmosLiveResultsWriter::new(&pk, container).with_session_state(session_state),
        );

        let element_index: Arc<dyn ElementIndex> = raw_element_index.clone();
        let result_index: Arc<dyn ResultIndex> = raw_result_index;

        Ok(CreatedIndexes {
            set: IndexSet {
                element_index,
                archive_index: raw_element_index,
                result_index,
                future_queue,
                session_control,
            },
            checkpoint_store: Some(checkpoint_store),
            outbox_writer: Some(outbox_writer),
            live_results_writer: Some(live_results_writer),
        })
    }

    fn is_volatile(&self) -> bool {
        false
    }
}

/// Recommended Cosmos DB container indexing policy for Drasi index storage.
///
/// Excludes opaque base64 payload fields (`/data/?`, `/slots/?`, `/sourcePosition/?`)
/// to reduce write RU cost and defines composite indexes for ordered queries
/// across archive versions, lazy sorted sets, future queue items, and outbox sequences.
pub fn default_indexing_policy() -> IndexingPolicy {
    let mut policy = IndexingPolicy::default()
        .with_indexing_mode(IndexingMode::Consistent)
        .with_included_path("/*")
        .with_excluded_path("/data/?")
        .with_excluded_path("/slots/?")
        .with_excluded_path("/sourcePosition/?")
        .with_excluded_path("/entries/?")
        .with_excluded_path("/counts/?")
        .with_excluded_path("/checkpoints/?")
        .with_excluded_path("/\"_etag\"/?");
    policy.automatic = true;

    // Archive queries: (docType, elementKey, effectiveFromKey ASC/DESC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/elementKey",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/effectiveFromKey",
                CompositeIndexOrder::Ascending,
            )),
    );
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/elementKey",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/effectiveFromKey",
                CompositeIndexOrder::Descending,
            )),
    );

    // Lazy sorted set queries: (docType, setId, sortKey ASC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/setId",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/sortKey",
                CompositeIndexOrder::Ascending,
            )),
    );

    // Future queue queries: (docType, dueTimeKey ASC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/dueTimeKey",
                CompositeIndexOrder::Ascending,
            )),
    );

    // Outbox queries: (docType, seqKey ASC/DESC)
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/seqKey",
                CompositeIndexOrder::Ascending,
            )),
    );
    policy = policy.with_composite_index(
        CompositeIndex::default()
            .with_property(CompositeIndexProperty::new(
                "/docType",
                CompositeIndexOrder::Ascending,
            ))
            .with_property(CompositeIndexProperty::new(
                "/seqKey",
                CompositeIndexOrder::Descending,
            )),
    );

    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_builders_and_accessors() {
        let p = CosmosDbIndexProvider::with_account_key(
            "https://acct.documents.azure.com:443/",
            "key==",
            "drasi",
            "indexes",
        )
        .with_enable_archive(true)
        .with_partition_key_prefix("idx:")
        .with_auto_create_resources(true)
        .with_region("East US");

        assert_eq!(p.database(), "drasi");
        assert_eq!(p.container(), "indexes");
        assert_eq!(p.partition_key_prefix(), Some("idx:"));
        assert!(p.is_archive_enabled());
        assert!(p.is_auto_create_enabled());
        assert!(p.is_binary_encoding_enabled());
        assert!(!p.is_emulator_mode());
        assert_eq!(p.region(), Some("East US"));
        assert!(!p.is_volatile());
    }

    #[test]
    fn emulator_mode_disables_binary_encoding() {
        let p = CosmosDbIndexProvider::with_account_key(
            "http://127.0.0.1:8081/", // DevSkim: ignore DS137138 DS162092
            "key==",
            "drasi",
            "indexes",
        )
        .with_emulator_mode(true);
        assert!(p.is_emulator_mode());
        assert!(!p.is_binary_encoding_enabled());
    }

    #[test]
    fn default_indexing_policy_excludes_payloads_and_includes_composites() {
        let policy = default_indexing_policy();
        assert!(policy.automatic);
        assert_eq!(policy.indexing_mode, Some(IndexingMode::Consistent));
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/data/?"));
        assert!(policy.excluded_paths.iter().any(|p| p.path == "/slots/?"));
        assert_eq!(policy.composite_indexes.len(), 6);
    }
}
