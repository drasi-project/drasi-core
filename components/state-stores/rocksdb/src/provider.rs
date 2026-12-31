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

//! The graph-scoped RocksDB state store and its static-only provider
//! plugin, separate from the [`crate::RocksDbStateStore`] state store.
//! Graph and component ownership use separate typed storage scopes. Output
//! staging requires this bundle's active session. Bootstrap checkpoint
//! clearing preserves committed output heads and generations.

mod checkpoint;
mod config;
mod factory;
mod output;
mod session;

pub use factory::{
    plugin, plugin_with, RocksDbStateStoreFactory, CONFIGURATION_VERSION, ROCKSDB_KIND,
};

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use drasi_core::{
    graph::{BundleResource, IndexBundle, StateStore, TransactionDomain},
    interface::{GraphLogStore, IndexError, IndexSet, SessionControl},
};
use drasi_core_types::{ComponentId, StorageScope};

use crate::{
    element_index::RocksDbElementIndex, future_queue::RocksDbFutureQueue, open_unified_db,
    result_index::RocksDbResultIndex, RocksDbSessionState, RocksIndexOptions,
};

use checkpoint::ScopedCheckpointStore;
use drasi_core::graph::{BlockingScope, ScopedIndex};
use output::{ScopedLiveResultsWriter, ScopedOutboxWriter};
use session::ScopedSession;

/// The graph-scoped RocksDB state store: each query gets its own
/// database under `path`, scoped by instance, graph and query. A logged graph has
/// one database for all of it
/// ([`GraphLogStore`](drasi_core::interface::GraphLogStore)).
pub struct RocksDbGraphStateStore {
    pub(crate) path: PathBuf,
    pub(crate) options: RocksIndexOptions,
}

impl RocksDbGraphStateStore {
    /// Creates a provider storing its databases under `path`; nothing is
    /// opened until a query's indexes are created.
    pub fn new(path: impl Into<PathBuf>, options: RocksIndexOptions) -> Self {
        Self {
            path: path.into(),
            options,
        }
    }
}

/// The namespace of this provider's databases within a root.
const NAMESPACE: &str = "computation";

pub(crate) fn validate_graph_scope(id: &str) -> Result<(), IndexError> {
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
    Ok(())
}

#[async_trait]
impl StateStore for RocksDbGraphStateStore {
    async fn create_indexes(
        &self,
        graph_id: &str,
        query_id: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        validate_graph_scope(graph_id)?;
        let scope = StorageScope::new(NAMESPACE).nested(&StorageScope::new(graph_id));
        let path = self.path.to_str().ok_or_else(|| {
            IndexError::other(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "index path must be valid UTF-8",
            ))
        })?;
        let db = open_unified_db(path, &scope, query_id, &self.options)?;
        let session = Arc::new(RocksDbSessionState::with_sync(
            db.clone(),
            self.options.sync_writes(),
        ));
        let work = Arc::new(BlockingScope::default());
        let owner = Arc::new(ScopedSession {
            state: session.clone(),
            work: work.clone(),
        });
        let control: Arc<dyn SessionControl> = owner.clone();
        let domain = TransactionDomain::new(control.clone());
        let elements = Arc::new(ScopedIndex::new(
            RocksDbElementIndex::new(db.clone(), self.options.clone(), session.clone()),
            work.clone(),
        ));
        let results = Arc::new(ScopedIndex::new(
            RocksDbResultIndex::new(db.clone(), session.clone(), self.options.clone()),
            work.clone(),
        ));
        let futures = Arc::new(ScopedIndex::new(
            RocksDbFutureQueue::new(db.clone(), session.clone(), self.options.clone()),
            work.clone(),
        ));
        let resources = IndexBundle::try_new(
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
                    db.clone(),
                    session.clone(),
                    work.clone(),
                )),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(ScopedOutboxWriter::new(
                    db.clone(),
                    session.clone(),
                    work.clone(),
                )),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(ScopedLiveResultsWriter::new(db, session, work)),
                &domain,
            )),
        )
        .map_err(IndexError::other)?;
        Ok(resources
            .with_cleanup(owner)
            .with_durability(self.durability()))
    }

    /// Every database under the root in this provider's `computation`
    /// namespace, by graph scope and owner; directories it cannot map back
    /// (a hashed one the manifest does not know) are unmapped.
    async fn inventory(&self) -> Result<drasi_core::graph::StoreInventory, IndexError> {
        let root = self.path.clone();
        let (owners, mut unmapped) =
            tokio::task::spawn_blocking(move || crate::owners::list(&root))
                .await
                .map_err(IndexError::other)?
                .map_err(IndexError::other)?;
        let mut listed = Vec::new();
        for (scope, owner) in owners {
            match scope.segments() {
                [namespace, graph] if namespace == NAMESPACE => {
                    listed.push(drasi_core::graph::StorageOwner {
                        scope: graph.clone(),
                        owner,
                    })
                }
                // Another provider's namespace sharing this root.
                [namespace, ..] if namespace != NAMESPACE => {}
                _ => unmapped.push(scope.component_key(&owner)),
            }
        }
        Ok(drasi_core::graph::StoreInventory::Listed {
            owners: listed,
            unmapped,
        })
    }

    /// Deletes the owner's database directory; refused while it is open.
    async fn erase_owner(&self, owner: &drasi_core::graph::StorageOwner) -> Result<(), IndexError> {
        validate_graph_scope(&owner.scope)?;
        let root = self.path.clone();
        let scope = StorageScope::new(NAMESPACE).nested(&StorageScope::new(owner.scope.clone()));
        let component = owner.owner.clone();
        tokio::task::spawn_blocking(move || {
            crate::plugin::erase_database(&root, &scope, &component)
        })
        .await
        .map_err(IndexError::other)?
    }

    fn has_archive(&self) -> bool {
        self.options.archive_enabled()
    }

    fn graph_log_store(&self) -> Option<&dyn GraphLogStore> {
        Some(self)
    }

    /// Survives a process restart, with or without synced writes.
    fn durability(&self) -> drasi_core::graph::StorageDurability {
        drasi_core::graph::StorageDurability::LOCAL_PROCESS_RESTART
    }
}

#[cfg(test)]
mod tests {
    use super::{validate_graph_scope, RocksDbGraphStateStore, StorageScope};
    use drasi_core::graph::{StateStore, StorageOwner, StoreInventory};
    use drasi_core_types::ComponentId;

    fn owner(value: u128) -> ComponentId {
        ComponentId::from_uuid(uuid::Uuid::from_u128(value))
    }

    fn listed(inventory: StoreInventory) -> (Vec<StorageOwner>, Vec<String>) {
        match inventory {
            StoreInventory::Listed {
                mut owners,
                unmapped,
            } => {
                owners.sort();
                (owners, unmapped)
            }
            StoreInventory::Unlisted => panic!("RocksDB lists its owners"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn inventory_lists_plain_and_hashed_owners_and_erase_removes_only_one() {
        let root = tempfile::tempdir().unwrap();
        let provider = RocksDbGraphStateStore::new(
            root.path(),
            crate::RocksIndexOptions::new(false, false, crate::RocksDbMemoryBudget::default()),
        );
        assert_eq!(
            listed(provider.inventory().await.unwrap()),
            (Vec::new(), Vec::new()),
            "an empty root holds nothing"
        );
        let long = "g".repeat(300);
        let plain = StorageOwner {
            scope: "graph".into(),
            owner: owner(1),
        };
        let hashed = StorageOwner {
            scope: long.clone(),
            owner: owner(2),
        };
        let kept = StorageOwner {
            scope: "graph".into(),
            owner: owner(3),
        };
        for entry in [&plain, &hashed, &kept] {
            drop(
                provider
                    .create_indexes(&entry.scope, &entry.owner)
                    .await
                    .unwrap(),
            );
        }
        // Another namespace in the same root is another provider's.
        drop(
            crate::open_unified_db(
                root.path().to_str().unwrap(),
                &StorageScope::new("elsewhere"),
                &owner(4),
                &crate::RocksIndexOptions::new(false, false, crate::RocksDbMemoryBudget::default()),
            )
            .unwrap(),
        );
        let (owners, unmapped) = listed(provider.inventory().await.unwrap());
        let mut expected = vec![plain.clone(), hashed.clone(), kept.clone()];
        expected.sort();
        assert_eq!(owners, expected);
        assert!(unmapped.is_empty());

        let open = provider
            .create_indexes(&plain.scope, &plain.owner)
            .await
            .unwrap();
        assert!(
            provider.erase_owner(&plain).await.is_err(),
            "a database open in this process is not erased"
        );
        drop(open);
        provider.erase_owner(&plain).await.unwrap();
        provider.erase_owner(&plain).await.unwrap();
        provider.erase_owner(&hashed).await.unwrap();
        provider.erase_owner(&hashed).await.unwrap();
        let (owners, unmapped) = listed(provider.inventory().await.unwrap());
        assert_eq!(
            owners,
            std::slice::from_ref(&kept),
            "the live owner is untouched"
        );
        assert!(unmapped.is_empty());
        assert!(crate::owners::read(root.path()).unwrap().is_empty());

        // A reopened owner starts empty.
        drop(
            provider
                .create_indexes(&plain.scope, &plain.owner)
                .await
                .unwrap(),
        );
        assert_eq!(listed(provider.inventory().await.unwrap()).0, [plain, kept]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_owner_in_two_graphs_has_two_partitions() {
        use drasi_core::models::{Element, ElementMetadata, ElementPropertyMap, ElementReference};
        let root = tempfile::tempdir().unwrap();
        let provider = RocksDbGraphStateStore::new(
            root.path(),
            crate::RocksIndexOptions::new(false, false, crate::RocksDbMemoryBudget::default()),
        );
        let reference = ElementReference::new("source", "node");
        let first = provider.create_indexes("first", &owner(6)).await.unwrap();
        let second = provider.create_indexes("second", &owner(6)).await.unwrap();
        let written = first.indexes();
        written.session_control.begin().await.unwrap();
        written
            .element_index
            .set_element(
                &Element::Node {
                    metadata: ElementMetadata {
                        reference: reference.clone(),
                        labels: std::sync::Arc::from([std::sync::Arc::from("Node")]),
                        effective_from: 1,
                    },
                    properties: ElementPropertyMap::default(),
                },
                &vec![0],
            )
            .await
            .unwrap();
        written.session_control.commit().await.unwrap();
        for (bundle, present) in [(&first, true), (&second, false)] {
            let indexes = bundle.indexes();
            indexes.session_control.begin().await.unwrap();
            let found = indexes.element_index.get_element(&reference).await.unwrap();
            indexes.session_control.rollback().unwrap();
            assert_eq!(
                found.is_some(),
                present,
                "the other graph's partition of the same owner is empty"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn directories_without_an_owner_are_reported_unmapped() {
        let root = tempfile::tempdir().unwrap();
        let provider = RocksDbGraphStateStore::new(
            root.path(),
            crate::RocksIndexOptions::new(false, false, crate::RocksDbMemoryBudget::default()),
        );
        drop(
            provider
                .create_indexes(&"h".repeat(300), &owner(5))
                .await
                .unwrap(),
        );
        std::fs::remove_file(root.path().join(crate::owners::MANIFEST)).unwrap();
        std::fs::create_dir(root.path().join("stray")).unwrap();
        let (owners, unmapped) = listed(provider.inventory().await.unwrap());
        assert!(owners.is_empty());
        assert_eq!(unmapped.len(), 2);
        assert!(unmapped.contains(&"stray".to_owned()));
        assert!(unmapped
            .iter()
            .any(|entry| entry.starts_with(crate::owners::LONG_IDENTIFIERS)));
    }

    #[test]
    fn scope_segments_are_unambiguous_and_cannot_escape_the_graph_directory() {
        assert_ne!(
            StorageScope::new("a/b").storage_key(),
            StorageScope::new("a-b").storage_key()
        );
        let traversal = StorageScope::new("../query").storage_key();
        assert!(!traversal.contains('/'));
        assert!(!traversal.contains(".."));
        assert!(traversal.ends_with("2e2e2f7175657279"));
        for invalid in ["", "a b", "a\0b", "a\nb"] {
            assert!(validate_graph_scope(invalid).is_err());
        }
    }
}
