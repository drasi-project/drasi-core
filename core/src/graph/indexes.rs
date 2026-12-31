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

use crate::interface::{
    CheckpointStore, GraphLogStore, IndexError, IndexSet, LiveResultsWriter, OutboxWriter,
};

use super::{
    AtomicResultTransaction, QueryExecutionError, Result, StorageDurability, TransactionDomain,
};

/// A constructed resource and its explicit, optional transaction participation.
///
/// It does not extend the index backend traits of [`crate::interface`].
pub struct BundleResource<T: ?Sized> {
    resource: Arc<T>,
    domain: Option<TransactionDomain>,
}

impl<T: ?Sized> BundleResource<T> {
    pub fn independent(resource: Arc<T>) -> Self {
        Self {
            resource,
            domain: None,
        }
    }

    /// The provider asserts that this resource stages mutations in this domain.
    pub fn participating(resource: Arc<T>, domain: &TransactionDomain) -> Self {
        Self {
            resource,
            domain: Some(domain.clone()),
        }
    }

    pub fn resource(&self) -> &Arc<T> {
        &self.resource
    }

    fn participates_in(&self, domain: &TransactionDomain) -> bool {
        self.domain.as_ref() == Some(domain)
    }
}

/// One graph-owned stateful component's indexes and explicit output resources.
///
/// A query or [`super::Transaction`] consumes the bundle. Its index
/// fields cannot subsequently be replaced behind an already validated transaction.
pub struct IndexBundle {
    set: IndexSet,
    domain: Option<TransactionDomain>,
    checkpoint: Option<BundleResource<dyn CheckpointStore>>,
    outbox: Option<BundleResource<dyn OutboxWriter>>,
    live_results: Option<BundleResource<dyn LiveResultsWriter>>,
    identity: Arc<()>,
    cleanup: Option<Arc<dyn BundleCleanup>>,
    durability: StorageDurability,
    pub(super) group_session: Option<Arc<super::transaction_group::GroupSession>>,
}

impl IndexBundle {
    pub fn try_new(
        set: IndexSet,
        domain: Option<TransactionDomain>,
        checkpoint: Option<BundleResource<dyn CheckpointStore>>,
        outbox: Option<BundleResource<dyn OutboxWriter>>,
        live_results: Option<BundleResource<dyn LiveResultsWriter>>,
    ) -> Result<Self> {
        if domain
            .as_ref()
            .is_some_and(|domain| !domain.belongs_to(&set.session_control))
        {
            return Err(QueryExecutionError::TransactionMismatch);
        }
        Ok(Self {
            set,
            domain,
            checkpoint,
            outbox,
            live_results,
            identity: Arc::new(()),
            cleanup: None,
            durability: StorageDurability::UNKNOWN,
            group_session: None,
        })
    }

    /// Declare the commit boundary of this constructed bundle. This does not
    /// establish atomic participation; `atomic_result_transaction` checks that.
    pub fn with_durability(mut self, durability: StorageDurability) -> Self {
        self.durability = durability;
        self
    }

    pub fn durability(&self) -> StorageDurability {
        self.durability
    }

    // INVARIANT: atomic checkpoint; atomic outbox; atomic projection
    #[allow(clippy::expect_used)]
    pub(super) fn for_group_member(
        &self,
        session: Arc<super::transaction_group::GroupSession>,
        journal: Option<&str>,
    ) -> Result<Self> {
        self.atomic_result_transaction()?;
        let control: Arc<dyn crate::interface::SessionControl> = session.clone();
        let domain = TransactionDomain::new(control.clone());
        let mut resources = Self::try_new(
            IndexSet {
                element_index: self.set.element_index.clone(),
                archive_index: self.set.archive_index.clone(),
                result_index: self.set.result_index.clone(),
                future_queue: self.set.future_queue.clone(),
                session_control: control,
            },
            Some(domain.clone()),
            Some(BundleResource::participating(
                self.checkpoint_store().expect("atomic checkpoint").clone(),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(super::group_outbox::GroupOutbox::new(
                    self.outbox_writer().expect("atomic outbox").clone(),
                    journal,
                )),
                &domain,
            )),
            Some(BundleResource::participating(
                self.live_results_writer()
                    .expect("atomic projection")
                    .clone(),
                &domain,
            )),
        )?
        .with_cleanup(session.clone())
        .with_durability(self.durability);
        resources.group_session = Some(session);
        Ok(resources)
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

    pub fn checkpoint_store(&self) -> Option<&Arc<dyn CheckpointStore>> {
        self.checkpoint.as_ref().map(BundleResource::resource)
    }
    pub fn outbox_writer(&self) -> Option<&Arc<dyn OutboxWriter>> {
        self.outbox.as_ref().map(BundleResource::resource)
    }

    pub fn live_results_writer(&self) -> Option<&Arc<dyn LiveResultsWriter>> {
        self.live_results.as_ref().map(BundleResource::resource)
    }

    /// Validate all output resources and the actual core session as one scope.
    /// No partial bundle or independent writer is upgraded to atomic output.
    pub fn atomic_result_transaction(&self) -> Result<AtomicResultTransaction> {
        let Some(domain) = &self.domain else {
            return Err(QueryExecutionError::AtomicOutputUnsupported);
        };
        let complete = self
            .checkpoint
            .as_ref()
            .is_some_and(|resource| resource.participates_in(domain))
            && self
                .outbox
                .as_ref()
                .is_some_and(|resource| resource.participates_in(domain))
            && self
                .live_results
                .as_ref()
                .is_some_and(|resource| resource.participates_in(domain));
        if !complete {
            return Err(QueryExecutionError::AtomicOutputUnsupported);
        }
        Ok(AtomicResultTransaction {
            domain: domain.clone(),
            bundle: self.identity.clone(),
        })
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
/// inferred to implement this interface or to support atomic query output.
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

    /// The actual prerequisite of a namespace-only wrapper. This is a declared
    /// ownership link, never a matching path or a shared transaction guarantee.
    fn state_store_dependency(&self) -> Option<&Arc<dyn StateStore>> {
        None
    }

    /// Actual shared-session owner, when the provider exposes grouped resources.
    fn transaction_group(&self) -> Option<&super::TransactionGroup> {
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
        IndexBundle::try_new(
            IndexSet {
                element_index: elements.clone(),
                archive_index: elements,
                result_index: Arc::new(InMemoryResultIndex::new()),
                future_queue: Arc::new(InMemoryFutureQueue::new()),
                session_control: Arc::new(crate::interface::NoOpSessionControl),
            },
            None,
            None,
            None,
            None,
        )
        .map(|indexes| indexes.with_durability(StorageDurability::VOLATILE))
        .map_err(IndexError::other)
    }
    fn durability(&self) -> StorageDurability {
        StorageDurability::VOLATILE
    }
}
