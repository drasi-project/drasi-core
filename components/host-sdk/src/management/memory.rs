// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `memoryIndexes` entry's provider.

use std::sync::Arc;

use async_trait::async_trait;
use drasi_core::graph::{InMemoryIndexProvider, IndexBundle, IndexProvider};
use drasi_core::interface::{IndexError, IndexSet, NoOpSessionControl, StorageDurability};

/// The provider of a memory store: volatile in-process indexes, keeping each
/// element's history when `enable_archive` is set.
pub(super) fn provider(enable_archive: bool) -> Arc<dyn IndexProvider> {
    if enable_archive {
        Arc::new(ArchivedMemoryIndexProvider)
    } else {
        Arc::new(InMemoryIndexProvider)
    }
}

/// Volatile in-process indexes whose element index keeps history for
/// past-value functions.
struct ArchivedMemoryIndexProvider;

#[async_trait]
impl IndexProvider for ArchivedMemoryIndexProvider {
    async fn create_indexes(
        &self,
        _graph_id: &str,
        _component_id: &drasi_lib::ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        use drasi_core::in_memory_index::{
            in_memory_element_index::InMemoryElementIndex,
            in_memory_future_queue::InMemoryFutureQueue,
            in_memory_result_index::InMemoryResultIndex,
        };
        let mut elements = InMemoryElementIndex::new();
        elements.enable_archive();
        let elements = Arc::new(elements);
        IndexBundle::try_new(
            IndexSet {
                element_index: elements.clone(),
                archive_index: elements,
                result_index: Arc::new(InMemoryResultIndex::new()),
                future_queue: Arc::new(InMemoryFutureQueue::new()),
                session_control: Arc::new(NoOpSessionControl),
            },
            None,
            None,
            None,
            None,
        )
        .map(|indexes| indexes.with_durability(StorageDurability::VOLATILE))
        .map_err(IndexError::other)
    }

    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::VOLATILE
    }
}
