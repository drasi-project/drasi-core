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

use super::{IndexError, IndexSet, StorageScope};
use crate::ComponentId;

/// Result of [`IndexBackendPlugin::create_indexes`].
#[derive(Debug)]
pub struct CreatedIndexes {
    /// The set of indexes for the query.
    pub set: IndexSet,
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
///         // Create all indexes for the component in `storage_scope` from a
///         // shared backend instance.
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
    /// Create all indexes for a query from a single shared backend instance.
    ///
    /// This method creates the element index, archive index, result index,
    /// future queue, and session control backed by a shared storage resource
    /// (e.g., a single RocksDB database or Redis connection). This reduces
    /// resource overhead and enables cross-index atomic transactions.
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
}
