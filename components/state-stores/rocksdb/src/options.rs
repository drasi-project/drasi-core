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

use crate::RocksDbMemoryBudget;

/// Options for opening and maintaining a query's RocksDB indexes: archive,
/// direct I/O, the shared memory budget and synced writes.
#[derive(Clone)]
pub struct RocksIndexOptions {
    archive_enabled: bool,
    direct_io: bool,
    memory_budget: RocksDbMemoryBudget,
    sync_writes: bool,
    pub(crate) large_write_buffer_size: usize,
    pub(crate) small_write_buffer_size: usize,
}

impl RocksIndexOptions {
    /// Creates options with the memory resources used to open and maintain the index.
    ///
    /// Per-column-family write-buffer sizes are computed once from the shared
    /// manager's budget when `new` is called. They remain fixed for the
    /// lifetime of these options, even if the manager's budget changes later.
    pub fn new(archive_enabled: bool, direct_io: bool, memory_budget: RocksDbMemoryBudget) -> Self {
        let (large_write_buffer_size, small_write_buffer_size) =
            crate::sizing::write_buffer_sizes_for_budget(
                memory_budget.write_buffer_manager().get_buffer_size(),
            );

        Self {
            archive_enabled,
            direct_io,
            memory_budget,
            sync_writes: false,
            large_write_buffer_size,
            small_write_buffer_size,
        }
    }

    /// Returns whether historical element versions are retained.
    pub fn archive_enabled(&self) -> bool {
        self.archive_enabled
    }

    /// Returns whether RocksDB uses direct I/O.
    pub fn direct_io(&self) -> bool {
        self.direct_io
    }

    /// Returns the memory resources shared by the query databases opened with
    /// these options.
    pub fn memory_budget(&self) -> &RocksDbMemoryBudget {
        &self.memory_budget
    }

    /// Sets whether the write-ahead log is synced before a graph commit or
    /// standalone write returns, so acknowledged data survives an
    /// operating-system crash or power loss (assuming the device honours sync
    /// requests). The declared durability stays the one `persistence`:
    /// surviving a process restart. For the log of a graph
    /// ([`GraphLogStore`](drasi_core::interface::GraphLogStore)) each write is
    /// stored when it returns.
    pub fn with_sync_writes(mut self, sync_writes: bool) -> Self {
        self.sync_writes = sync_writes;
        self
    }

    /// Returns whether graph commits and standalone writes sync the write-ahead
    /// log.
    pub fn sync_writes(&self) -> bool {
        self.sync_writes
    }

    pub(crate) fn write_options(sync: bool) -> rocksdb::WriteOptions {
        let mut options = rocksdb::WriteOptions::default();
        options.set_sync(sync);
        options
    }
}
