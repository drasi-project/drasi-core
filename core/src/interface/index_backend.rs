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

//! Index Backend Plugin Trait
//!
//! This module defines the `IndexBackendPlugin` trait that external index backends
//! (like RocksDB, Garnet/Redis) must implement to integrate with Drasi.
//!
//! # Architecture
//!
//! The index plugin system follows pure dependency inversion:
//! - **Core** provides index traits (`ElementIndex`, `ResultIndex`, etc.) and a default
//!   in-memory implementation
//! - **Lib** uses this plugin trait but has no knowledge of specific implementations
//! - **External plugins** (in `components/state-stores/`) implement this trait
//! - **Applications** optionally inject plugins; if none provided, the in-memory default is used

use async_trait::async_trait;
use std::fmt;
use std::sync::Arc;

use super::{CheckpointStore, IndexError, IndexSet, LiveResultsWriter, OutboxWriter, StorageScope};
use crate::ComponentId;

/// Result of [`IndexBackendPlugin::create_indexes`].
///
/// Bundles the [`IndexSet`] together with an optional [`CheckpointStore`]
/// that shares the same underlying session state. Persistent backends return
/// `Some(store)`; volatile (in-memory) backends return `None`.
///
/// The store's `stage_checkpoint` calls land in the same database transaction
/// as index updates because both are derived from the same `SessionControl` /
/// session state instance — that is why the plugin returns them together
/// rather than via two separate calls.
pub struct CreatedIndexes {
    /// The set of indexes for the query.
    pub set: IndexSet,
    /// Atomic checkpoint store paired with the set's session state.
    /// `None` for volatile backends (no persistent storage to checkpoint into).
    pub checkpoint_store: Option<Arc<dyn CheckpointStore>>,
    /// Outbox writer for persisting query results for reaction replay.
    /// `None` for volatile backends or when outbox persistence is not needed.
    pub outbox_writer: Option<Arc<dyn OutboxWriter>>,
    /// Live results writer for persisting the current result snapshot.
    /// `None` for volatile backends or when live result persistence is not needed.
    pub live_results_writer: Option<Arc<dyn LiveResultsWriter>>,
}

impl fmt::Debug for CreatedIndexes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedIndexes")
            .field("set", &self.set)
            .field(
                "checkpoint_store",
                &self.checkpoint_store.as_ref().map(|_| "<trait object>"),
            )
            .field(
                "outbox_writer",
                &self.outbox_writer.as_ref().map(|_| "<trait object>"),
            )
            .field(
                "live_results_writer",
                &self.live_results_writer.as_ref().map(|_| "<trait object>"),
            )
            .finish()
    }
}

/// Plugin trait for external index storage backends.
///
/// Each storage backend (RocksDB, Garnet, etc.) implements this trait to provide
/// all index types needed for query evaluation from a single shared backend instance.
///
/// # Thread Safety
///
/// Implementations must be `Send + Sync` to allow use across async tasks.
///
/// # Example
///
/// ```no_run
/// use async_trait::async_trait;
/// use drasi_core::interface::{
///     CreatedIndexes, IndexBackendPlugin, IndexError, StorageDurability, StorageScope,
/// };
/// use drasi_core::ComponentId;
///
/// pub struct MyStateStore {
///     // configuration fields
/// }
///
/// #[async_trait]
/// impl IndexBackendPlugin for MyStateStore {
///     async fn create_indexes(
///         &self,
///         component_id: &ComponentId,
///     ) -> Result<CreatedIndexes, IndexError> {
///         self.create_scoped_indexes(&StorageScope::default(), component_id)
///             .await
///     }
///
///     async fn create_scoped_indexes(
///         &self,
///         storage_scope: &StorageScope,
///         component_id: &ComponentId,
///     ) -> Result<CreatedIndexes, IndexError> {
///         // Create all indexes (and an optional checkpoint store) for the
///         // component in `storage_scope` from a shared backend instance.
///         let _ = (storage_scope, component_id);
///         Err(IndexError::NotSupported)
///     }
///
///     fn durability(&self) -> StorageDurability {
///         StorageDurability::LOCAL_PROCESS_RESTART
///     }
/// }
/// ```
#[async_trait]
pub trait IndexBackendPlugin: Send + Sync {
    /// Create all indexes (and an optional checkpoint store) for a query
    /// from a single shared backend instance.
    ///
    /// This method creates the element index, archive index, result index,
    /// future queue, and session control backed by a shared storage resource
    /// (e.g., a single RocksDB database or Redis connection). This reduces
    /// resource overhead and enables cross-index atomic transactions.
    ///
    /// Persistent backends additionally return a [`CheckpointStore`] that
    /// shares the same session state as the returned `SessionControl`, so
    /// `stage_checkpoint` writes land in the same database transaction as
    /// index updates. Volatile backends return `checkpoint_store: None`.
    async fn create_indexes(
        &self,
        component_id: &ComponentId,
    ) -> Result<CreatedIndexes, IndexError>;

    /// Create an isolated storage partition for a logical query.
    ///
    /// The physical namespace is not a component identity. Providers must
    /// implement isolation explicitly rather than passing it as an owner ID.
    async fn create_scoped_indexes(
        &self,
        storage_scope: &StorageScope,
        component_id: &ComponentId,
    ) -> Result<CreatedIndexes, IndexError>;

    /// Returns which failures data survives once a commit succeeds. Every
    /// backend states it; [`super::StorageDurability::is_volatile`] derives
    /// from it whether data is lost on restart, which selects bootstrap and
    /// replay behavior.
    fn durability(&self) -> super::StorageDurability;

    /// Whether query output writers participate in the returned index session.
    ///
    /// Opting in guarantees that outbox appends/retention, live-result mutations,
    /// source checkpoints, and staged result sequences commit or roll back with
    /// index changes. Undeclared providers retain independent output semantics.
    fn supports_atomic_query_output(&self) -> bool {
        false
    }
}
