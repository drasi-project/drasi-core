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

use std::sync::Arc;

use crate::ComponentId;
use async_trait::async_trait;

use crate::interface::{GraphLogStore, IndexError, IndexSet};

use super::StorageDurability;

/// The indexes of one graph-owned stateful component.
///
/// A query or [`super::Transaction`] consumes the bundle. Its index
/// fields cannot subsequently be replaced behind it.
pub struct IndexBundle {
    set: IndexSet,
    is_atomic: bool,
    cleanup: Option<Arc<dyn BundleCleanup>>,
    durability: StorageDurability,
}

impl IndexBundle {
    /// The indexes of a store that cannot undo a session: what a step wrote before it failed
    /// stays.
    pub fn new(set: IndexSet) -> Self {
        Self {
            set,
            is_atomic: false,
            cleanup: None,
            durability: StorageDurability::UNKNOWN,
        }
    }

    /// The indexes of a store that commits or undoes a session as one transaction. The store
    /// says so for every index of the set.
    pub fn atomic(set: IndexSet) -> Self {
        Self {
            is_atomic: true,
            ..Self::new(set)
        }
    }

    /// Whether a session is one transaction, so that a step that fails leaves nothing behind.
    pub fn is_atomic(&self) -> bool {
        self.is_atomic
    }

    /// Declare the commit boundary of this constructed bundle. This does not make a session
    /// one transaction; [`Self::atomic`] does.
    pub fn with_durability(mut self, durability: StorageDurability) -> Self {
        self.durability = durability;
        self
    }

    pub fn durability(&self) -> StorageDurability {
        self.durability
    }

    pub fn with_cleanup(mut self, cleanup: Arc<dyn BundleCleanup>) -> Self {
        self.cleanup = Some(cleanup);
        self
    }

    pub fn cleanup(&self) -> Option<&Arc<dyn BundleCleanup>> {
        self.cleanup.as_ref()
    }

    pub fn indexes(&self) -> &IndexSet {
        &self.set
    }
}

/// One owner's data in a store: the graph scope it was created in (the
/// `graph_id` given to [`StateStore::create_indexes`]) and its owner.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StorageOwner {
    pub scope: String,
    pub owner: ComponentId,
}

/// What a store holds, by owner, as far as it can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreInventory {
    /// The owners of every partition the store holds. `unmapped` names
    /// partitions whose owner the store cannot determine; they are never
    /// pruned.
    Listed {
        owners: Vec<StorageOwner>,
        unmapped: Vec<String>,
    },
    /// The store cannot list the owners it holds data for.
    Unlisted,
}

/// A state store for graph hosts: it constructs a component's isolated
/// index bundle in a graph scope.
///
/// An [`IndexBackendPlugin`](crate::interface::IndexBackendPlugin) is never
/// inferred to implement this interface.
#[async_trait]
pub trait StateStore: Send + Sync {
    /// Construct isolated resources for one component in the supplied graph scope.
    /// The component exclusively owns the returned bundle.
    async fn create_indexes(
        &self,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError>;

    /// Which failures committed data survives. Every provider states it;
    /// [`StorageDurability::is_volatile`] derives from it whether data is
    /// lost on restart, which selects bootstrap and replay behavior.
    fn durability(&self) -> StorageDurability;

    /// Whether the archive of its bundles keeps the earlier versions of the elements.
    /// A store that does not say it has none.
    fn has_archive(&self) -> bool {
        false
    }

    /// This store as one that keeps the log of a logged graph: all of the data of the
    /// graph, in one line of writes. The indexes of a component in that log have an
    /// archive when [`has_archive`](Self::has_archive) says so. A store that does not say
    /// it cannot keep one.
    fn graph_log_store(&self) -> Option<&dyn GraphLogStore> {
        None
    }

    /// The owners this provider holds data for. A provider that cannot list
    /// them returns [`StoreInventory::Unlisted`], and nothing in it is
    /// pruned.
    async fn inventory(&self) -> std::result::Result<StoreInventory, IndexError> {
        Ok(StoreInventory::Unlisted)
    }

    /// Erases everything `owner` holds in this provider. Idempotent: an
    /// absent owner is already erased. A provider refuses an owner whose
    /// data is open in this process.
    async fn erase_owner(&self, _owner: &StorageOwner) -> std::result::Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }
}

/// Explicit ownership of provider work that can outlive a cancelled await.
/// Cancellation stops new submissions; shutdown must await registered work and
/// preserve cleanup responsibility if its own future is dropped.
#[async_trait]
pub trait BundleCleanup: Send + Sync {
    fn cancel(&self);
    async fn shutdown(&self) -> std::result::Result<(), IndexError>;
    /// Await already submitted work without sealing a healthy resource scope.
    async fn quiesce(&self) -> std::result::Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }
}

/// Explicit volatile provider for the parallel graph; no durable/atomic claim.
#[derive(Default)]
pub struct InMemoryStateStore;

#[async_trait]
impl StateStore for InMemoryStateStore {
    async fn create_indexes(
        &self,
        _graph_id: &str,
        _component_id: &ComponentId,
    ) -> std::result::Result<IndexBundle, IndexError> {
        use crate::in_memory_index::{
            in_memory_element_index::InMemoryElementIndex,
            in_memory_future_queue::InMemoryFutureQueue,
            in_memory_result_index::InMemoryResultIndex,
        };
        let elements = Arc::new(InMemoryElementIndex::new());
        let set = IndexSet {
            element_index: elements.clone(),
            archive_index: elements,
            result_index: Arc::new(InMemoryResultIndex::new()),
            future_queue: Arc::new(InMemoryFutureQueue::new()),
            session_control: Arc::new(crate::interface::NoOpSessionControl),
        };
        Ok(IndexBundle::new(set).with_durability(StorageDurability::VOLATILE))
    }
    fn durability(&self) -> StorageDurability {
        StorageDurability::VOLATILE
    }
}
