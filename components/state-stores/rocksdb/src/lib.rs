// Copyright 2024 The Drasi Authors.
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

//! RocksDB state store for Drasi queries (`drasi.state-store/rocksdb`).
//!
//! The crate stores a query's element, result and future indexes, its
//! checkpoints, outbox and live result rows in RocksDB on local disk. The
//! graph-scoped provider is [`provider::RocksDbGraphStateStore`]; its
//! static-only provider plugin is [`provider::plugin`] (state stores are
//! never loaded dynamically). Writes of one commit go through one RocksDB
//! transaction; committed data survives a process restart, and with synced
//! writes ([`RocksIndexOptions::with_sync_writes`]) the write-ahead log is
//! synced before a commit returns.
//!
//! The provider also keeps the log of a logged graph
//! ([`GraphLogStore`](drasi_core::interface::GraphLogStore)), in one database for
//! the graph. The indexes of its components are in that database too.
//!
//! Index clearing deletes data within the active transaction (or a standalone
//! atomic write batch), preserving column families and their configured options.
//! It does not drop/recreate schema or bypass rollback.
//!
//! # Storage upgrades
//!
//! This backend uses RocksDB 10.4.2 through the `rocksdb` 0.24 bindings.
//! Stop all database users and back up query directories before upgrading.
//! Compatibility with databases written by the previous engine (8.10.0) is not
//! covered by cross-version regression tests. Downgrading a database after the
//! new engine has opened or written it is not supported; restore the pre-upgrade
//! backup instead.
//!
//! # Usage
//!
//! Not compiled here, because this crate does not depend on `drasi-lib`:
//!
//! ```ignore
//! use drasi_state_store_rocksdb::{
//!     provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
//! };
//! use drasi_lib::DrasiLib;
//! use std::sync::Arc;
//!
//! let budget = RocksDbMemoryBudget::from_total_budget_bytes(512 << 20)?;
//! let provider = RocksDbGraphStateStore::new(
//!     "/data/drasi",
//!     RocksIndexOptions::new(false, false, budget),
//! );
//! let drasi = DrasiLib::builder()
//!     .with_state_store("rocksdb", Arc::new(provider))
//!     .build()
//!     .await?;
//! ```
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
/// The transactional RocksDB database type used for all query indexes.
///
/// Pessimistic `TransactionDB` rather than `OptimisticTransactionDB`, for two
/// reasons. First, every optimistic DB eagerly allocates its lock-bucket table
/// at open (`occ_lock_buckets = 1 << 20` bucketed mutexes per DB), a fixed
/// per-query cost paid before any data; pessimistic row locks are sized by the
/// locks actually held, near zero for our single-writer sessions. Second,
/// optimistic commit-time validation reads retained write-buffer history, so
/// history must stay large; pessimistic mode never validates against history,
/// which is what makes the small explicit `WRITE_BUFFER_HISTORY_BYTES` bound
/// safe.
///
/// One opening of a database directory in this process
/// ([`open_unified_db`]), shared by every user; it dereferences to the
/// database. The last handle's drop closes the database and only then
/// releases the directory, so an opening that finds the database closing
/// waits for the close instead of finding the directory still locked.
pub struct IndexDb {
    db: rocksdb::TransactionDB,
    // Declared after `db`, so it is dropped once the database has closed.
    _opening: plugin::Opening,
}

impl std::ops::Deref for IndexDb {
    type Target = rocksdb::TransactionDB;

    fn deref(&self) -> &Self::Target {
        &self.db
    }
}

/// Looks up a column family that the index database was opened with. A
/// missing one means the database was not opened by this crate.
pub(crate) fn column_family<'a>(
    db: &'a IndexDb,
    name: &str,
) -> Result<std::sync::Arc<rocksdb::BoundColumnFamily<'a>>, drasi_core::interface::IndexError> {
    db.cf_handle(name).ok_or_else(|| {
        drasi_core::interface::IndexError::other(std::io::Error::other(format!(
            "RocksDB column family `{name}` is missing"
        )))
    })
}

/// Flushed-memtable history retained per column family, in bytes.
///
/// Set explicitly on every column family: leaving
/// `max_write_buffer_size_to_maintain` at zero is not neutral, RocksDB sanitizes
/// it back to a large default (128 MiB per CF observed), and the retained
/// memtables count against process memory after every flush. A 1 MiB bound is
/// safe only because pessimistic transactions never validate against history;
/// do not carry it back to an optimistic DB.
pub(crate) const WRITE_BUFFER_HISTORY_BYTES: usize = 1024 * 1024;

/// Applies the explicit flushed-memtable history bound to a set of options.
pub(crate) fn bound_write_buffer_history(opts: &mut rocksdb::Options) {
    opts.set_max_write_buffer_size_to_maintain(WRITE_BUFFER_HISTORY_BYTES as i64);
}

mod budget_monitor;
mod cf_options;
pub mod checkpoint;
/// The element index: elements, slots, inbound and outbound relations and
/// partial-join indexes.
pub mod element_index;
/// The future queue of time-scheduled re-evaluations.
pub mod future_queue;
mod graph_log;
mod index_session;
pub mod live_results;
mod memory;
mod options;
pub mod outbox;
mod owners;
mod plugin;
mod point_lookup;
/// The accumulator (result) index of aggregations.
pub mod result_index;
mod session_state;
mod sizing;
mod storage_format;
mod storage_models;

pub mod provider;
#[cfg(feature = "test-support")]
pub mod testing;

// Re-export the plugin provider and unified DB opener for easy access
pub use checkpoint::RocksDbCheckpointStore;
pub use live_results::RocksDbLiveResultsWriter;
pub use memory::{
    RocksDbMemoryBudget, RocksDbMemoryBudgetError, DEFAULT_BLOCK_CACHE_CAPACITY_BYTES,
    DEFAULT_WRITE_BUFFER_BUDGET_BYTES,
};
pub use options::RocksIndexOptions;
pub use outbox::RocksDbOutboxWriter;
pub use plugin::open_unified_db;
pub use plugin::RocksDbStateStore;

// Re-export session types
pub use session_state::RocksDbSessionControl;
pub use session_state::RocksDbSessionState;
