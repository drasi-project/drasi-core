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

//! The RocksDB index backend.
//!
//! [`RocksDbIndexProvider`] implements Drasi Core's `IndexBackendPlugin` for
//! RocksDB-based persistent storage. A DrasiLib instance registers the
//! graph-scoped [`crate::provider::RocksDbGraphIndexProvider`] instead (see
//! the crate documentation).

use crate::IndexDb;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_core::interface::{CreatedIndexes, IndexBackendPlugin, IndexError, IndexSet};
use drasi_core_types::{ComponentId, StorageScope};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::checkpoint::{self, RocksDbCheckpointStore};
use crate::element_index::{self, RocksDbElementIndex};
use crate::future_queue::{self, RocksDbFutureQueue};
use crate::live_results::{self, RocksDbLiveResultsWriter};
use crate::outbox::{self, RocksDbOutboxWriter};
use crate::result_index::{self, RocksDbResultIndex};
use crate::{
    RocksDbMemoryBudget, RocksDbMemoryBudgetError, RocksDbSessionControl, RocksDbSessionState,
    RocksIndexOptions,
};

const MAX_STORAGE_SEGMENT_BYTES: usize = 255;

pub(crate) fn storage_directory(base: &Path, identifier: &str) -> PathBuf {
    match hashed_directory(identifier) {
        // The extra level cannot collide with a valid single-segment identifier.
        Some(hashed) => base.join(crate::owners::LONG_IDENTIFIERS).join(hashed),
        None => base.join(identifier),
    }
}

/// The hashed directory name of an identifier too long for one segment.
fn hashed_directory(identifier: &str) -> Option<String> {
    (identifier.len() > MAX_STORAGE_SEGMENT_BYTES)
        .then(|| format!("{:x}", Sha256::digest(identifier.as_bytes())))
}

type OpenDatabases = Mutex<HashMap<String, Weak<IndexDb>>>;

/// The databases open in this process, by directory, so every user of one
/// shares one handle.
fn open_databases() -> &'static OpenDatabases {
    static OPEN_DATABASES: OnceLock<OpenDatabases> = OnceLock::new();
    OPEN_DATABASES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Deletes the database of `query_id` in `scope` under `path`: its directory
/// and, for a hashed directory, its manifest entry. Idempotent. A database
/// open in this process is refused.
pub(crate) fn erase_database(
    path: &Path,
    scope: &StorageScope,
    query_id: &ComponentId,
) -> Result<(), IndexError> {
    let storage_key = scope.component_key(query_id);
    let directory = storage_directory(path, &storage_key);
    let key = directory.to_string_lossy().into_owned();
    let open = open_databases()
        .lock_checked("RocksDB cache")
        .map_err(IndexError::other)?;
    if open.get(&key).and_then(Weak::upgrade).is_some() {
        return Err(IndexError::other(std::io::Error::new(
            std::io::ErrorKind::ResourceBusy,
            format!("RocksDB database {key} is open in this process"),
        )));
    }
    if directory.exists() {
        rocksdb::DB::destroy(&rocksdb::Options::default(), &directory)
            .map_err(IndexError::other)?;
        match std::fs::remove_dir_all(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(IndexError::other(error)),
        }
    }
    if let Some(hashed) = hashed_directory(&storage_key) {
        crate::owners::forget(path, &hashed)?;
    }
    Ok(())
}

/// Opens a unified RocksDB database with all column families needed for a query.
///
/// This creates a single `IndexDb` instance containing all
/// column families for element index, result index, and future queue.
///
/// # Arguments
///
/// * `path` - Base directory for RocksDB data files
/// * `scope` - Storage namespace, separate from the component owner
/// * `query_id` - Typed component owner
/// * `options` - RocksDB index options and shared memory budget
///
/// # Directory Structure
///
/// The scope and owner encode a path-safe storage key. Keys longer than 255
/// bytes use a SHA-256 directory below `.drasi-long-identifiers-v1/`, whose
/// owner the root's manifest records before the database is created; the
/// database verifies its full scope and owner. Unversioned nonempty storage
/// is rejected before use, not treated as an empty namespace.
pub fn open_unified_db(
    path: &str,
    scope: &StorageScope,
    query_id: &ComponentId,
    options: &RocksIndexOptions,
) -> Result<Arc<IndexDb>, IndexError> {
    crate::storage_format::prepare_root(Path::new(path))?;
    let storage_key = scope.component_key(query_id);

    let block_cache = options.memory_budget().block_cache();
    let mut db_opts = rocksdb::Options::default();
    db_opts.create_if_missing(true);
    db_opts.create_missing_column_families(true);
    db_opts.set_write_buffer_manager(options.memory_budget().write_buffer_manager());
    db_opts.set_use_direct_reads(options.direct_io());
    db_opts.set_use_direct_io_for_flush_and_compaction(options.direct_io());

    let db_path = storage_directory(Path::new(path), &storage_key);
    let db_path = match db_path.to_str() {
        Some(p) => p.to_string(),
        None => return Err(IndexError::NotSupported),
    };
    let open_databases = open_databases();
    if let Some(db) = open_databases
        .lock_checked("RocksDB cache")
        .map_err(IndexError::other)?
        .get(&db_path)
        .and_then(Weak::upgrade)
    {
        return Ok(db);
    }
    if let Some(hashed) = hashed_directory(&storage_key) {
        crate::owners::record(Path::new(path), &hashed, scope, query_id)?;
    }

    let mut cfs = element_index::element_cf_descriptors(options);
    cfs.extend(result_index::result_cf_descriptors(options));
    cfs.extend(future_queue::future_queue_cf_descriptors(options));
    cfs.push(checkpoint::stream_state_cf_descriptor(options));
    cfs.push(outbox::outbox_cf_descriptor(options));
    cfs.push(live_results::live_results_cf_descriptor(options));

    // The default CF is not covered by db_opts: rust-rocksdb opens it with
    // fresh Options unless a descriptor is supplied, so it goes through the
    // same shared-cache, sizing, and history policies as every other CF.
    let default_cf_opts = crate::cf_options::base_cf_options(block_cache);
    cfs.push(crate::sizing::descriptor(
        rocksdb::DEFAULT_COLUMN_FAMILY_NAME,
        default_cf_opts,
        options,
    ));

    let txn_db_opts = rocksdb::TransactionDBOptions::default();
    let columns = cfs
        .iter()
        .map(|column| column.name().to_owned())
        .collect::<Vec<_>>();
    let db = IndexDb::open_cf_descriptors(&db_opts, &txn_db_opts, db_path, cfs)
        .map_err(IndexError::other)?;
    crate::storage_format::verify_database(&db, scope, query_id, &columns)?;
    let db = Arc::new(db);
    open_databases
        .lock_checked("RocksDB cache")
        .map_err(IndexError::other)?
        .insert(
            storage_directory(Path::new(path), &storage_key)
                .to_string_lossy()
                .into_owned(),
            Arc::downgrade(&db),
        );
    Ok(db)
}

/// RocksDB index backend provider.
///
/// This provider creates RocksDB-backed indexes for persistent storage.
/// All indexes for a query share a single `IndexDb` instance,
/// reducing resource overhead and enabling cross-index atomic transactions.
///
/// # Configuration
///
/// - `path`: Base directory for RocksDB data files
/// - `enable_archive`: Enable archive index for `past()` function support
/// - `direct_io`: Use direct I/O for better performance on SSDs
/// - `memory_budget`: Shared block cache and write-buffer manager
///
/// # Directory Structure
///
/// RocksDB creates the following directory structure:
/// ```text
/// {path}/
///   {query_id}/   - Single unified database with all column families
/// ```
///
/// Overlong scoped identifiers use the bounded directory mapping described by
/// [`open_unified_db`]. Existing short-identifier paths are not moved.
pub struct RocksDbIndexProvider {
    path: PathBuf,
    enable_archive: bool,
    direct_io: bool,
    memory_budget: RocksDbMemoryBudget,
}

impl RocksDbIndexProvider {
    /// Creates a new RocksDB index provider.
    ///
    /// # Arguments
    ///
    /// * `path` - Base directory for RocksDB data files
    /// * `enable_archive` - Enable archive index for point-in-time queries
    /// * `direct_io` - Use direct I/O (recommended for SSDs)
    ///
    /// # Example
    ///
    /// ```
    /// use drasi_index_rocksdb::RocksDbIndexProvider;
    ///
    /// let provider = RocksDbIndexProvider::new("/data/drasi", true, false);
    /// assert!(provider.is_archive_enabled());
    /// ```
    pub fn new<P: Into<PathBuf>>(path: P, enable_archive: bool, direct_io: bool) -> Self {
        Self {
            path: path.into(),
            enable_archive,
            direct_io,
            memory_budget: RocksDbMemoryBudget::default(),
        }
    }

    /// Sets the provider-wide combined memory budget using the standard policy.
    ///
    /// Half of the capacity is available to memtables. Memtable reservations
    /// are charged to the same cache, so the two capacities are not additive.
    /// Per-CF flush thresholds are derived from the memtable budget when each
    /// query DB opens. They are not reservations: aggregate pressure across
    /// query DBs can make the shared manager flush before those thresholds.
    pub fn with_memory_budget_bytes(
        mut self,
        total_budget_bytes: usize,
    ) -> Result<Self, RocksDbMemoryBudgetError> {
        self.memory_budget = RocksDbMemoryBudget::from_total_budget_bytes(total_budget_bytes)?;
        Ok(self)
    }

    /// Inject provider-wide memory resources using a custom policy.
    ///
    /// This expert API supports custom cache/write-buffer splits, stall
    /// behavior, and sharing one budget across multiple providers. Prefer
    /// [`Self::with_memory_budget_bytes`] for standard configuration.
    pub fn with_memory_budget(mut self, memory_budget: RocksDbMemoryBudget) -> Self {
        self.memory_budget = memory_budget;
        self
    }

    /// Shared memory resources used by this provider's query databases.
    pub fn memory_budget(&self) -> &RocksDbMemoryBudget {
        &self.memory_budget
    }

    /// Returns the configured path.
    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// Checks if archive is enabled.
    pub fn is_archive_enabled(&self) -> bool {
        self.enable_archive
    }

    /// Checks if direct I/O is enabled.
    pub fn is_direct_io_enabled(&self) -> bool {
        self.direct_io
    }
}

#[async_trait]
impl IndexBackendPlugin for RocksDbIndexProvider {
    async fn create_indexes(&self, query_id: &ComponentId) -> Result<CreatedIndexes, IndexError> {
        self.create_scoped_indexes(&StorageScope::default(), query_id)
            .await
    }

    async fn create_scoped_indexes(
        &self,
        scope: &StorageScope,
        query_id: &ComponentId,
    ) -> Result<CreatedIndexes, IndexError> {
        let path = self.path.to_string_lossy().to_string();
        let options = RocksIndexOptions::new(
            self.enable_archive,
            self.direct_io,
            self.memory_budget.clone(),
        );

        let db = open_unified_db(&path, scope, query_id, &options).map_err(|e| {
            log::error!(
                "Failed to open unified RocksDB for query '{query_id}' at path '{path}': {e}"
            );
            e
        })?;

        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));

        let element_index = Arc::new(RocksDbElementIndex::new(
            db.clone(),
            options.clone(),
            session_state.clone(),
        ));
        let result_index = Arc::new(RocksDbResultIndex::new(
            db.clone(),
            session_state.clone(),
            options.clone(),
        ));
        let future_queue = Arc::new(RocksDbFutureQueue::new(
            db.clone(),
            session_state.clone(),
            options,
        ));
        let checkpoint_store = Arc::new(RocksDbCheckpointStore::new(
            db.clone(),
            session_state.clone(),
        ));
        let outbox_writer = Arc::new(RocksDbOutboxWriter::new(db.clone(), session_state.clone()));
        let live_results_writer = Arc::new(RocksDbLiveResultsWriter::new(db, session_state));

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

    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART
    }

    fn supports_atomic_query_output(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_rocksdb_index_provider_new() {
        let provider = RocksDbIndexProvider::new("/data/drasi", true, false);
        assert_eq!(provider.path(), &PathBuf::from("/data/drasi"));
        assert!(provider.is_archive_enabled());
        assert!(!provider.is_direct_io_enabled());
        assert_eq!(
            provider
                .memory_budget()
                .write_buffer_manager()
                .get_buffer_size(),
            crate::DEFAULT_WRITE_BUFFER_BUDGET_BYTES
        );
    }

    #[test]
    fn test_rocksdb_index_provider_new_from_pathbuf() {
        let path = PathBuf::from("/var/lib/drasi");
        let provider = RocksDbIndexProvider::new(path, false, true);
        assert_eq!(provider.path(), &PathBuf::from("/var/lib/drasi"));
        assert!(!provider.is_archive_enabled());
        assert!(provider.is_direct_io_enabled());
    }

    #[test]
    fn test_rocksdb_index_provider_total_memory_budget() {
        let provider = RocksDbIndexProvider::new("/data/drasi", false, false)
            .with_memory_budget_bytes(64 * 1024 * 1024)
            .expect("valid total budget");

        assert_eq!(
            provider.memory_budget().block_cache_capacity_bytes(),
            64 * 1024 * 1024
        );
        assert_eq!(
            provider
                .memory_budget()
                .write_buffer_manager()
                .get_buffer_size(),
            32 * 1024 * 1024
        );
    }

    #[test]
    fn test_rocksdb_index_provider_rejects_invalid_total_memory_budget() {
        assert!(matches!(
            RocksDbIndexProvider::new("/data/drasi", false, false).with_memory_budget_bytes(1),
            Err(RocksDbMemoryBudgetError::ZeroWriteBufferBudget)
        ));
    }

    #[test]
    fn test_rocksdb_index_provider_custom_memory_budget() {
        let budget = RocksDbMemoryBudget::new(32 * 1024 * 1024, 8 * 1024 * 1024, false)
            .expect("valid budget");
        let provider =
            RocksDbIndexProvider::new("/data/drasi", false, false).with_memory_budget(budget);

        assert_eq!(
            provider.memory_budget().block_cache_capacity_bytes(),
            32 * 1024 * 1024
        );
        assert_eq!(
            provider
                .memory_budget()
                .write_buffer_manager()
                .get_buffer_size(),
            8 * 1024 * 1024
        );
    }

    #[test]
    fn test_rocksdb_index_provider_survives_a_process_restart() {
        let provider = RocksDbIndexProvider::new("/tmp/test", false, false);
        assert!(!provider.durability().is_volatile());
        assert!(provider.supports_atomic_query_output());
    }

    #[test]
    fn test_rocksdb_index_provider_all_options_enabled() {
        let provider = RocksDbIndexProvider::new("/data/drasi", true, true);
        assert!(provider.is_archive_enabled());
        assert!(provider.is_direct_io_enabled());
    }

    #[test]
    fn test_rocksdb_index_provider_all_options_disabled() {
        let provider = RocksDbIndexProvider::new("/data/drasi", false, false);
        assert!(!provider.is_archive_enabled());
        assert!(!provider.is_direct_io_enabled());
    }

    #[tokio::test]
    async fn test_rocksdb_create_index_set() {
        let temp_dir = TempDir::new().expect("Failed to create temp dir");
        let provider = RocksDbIndexProvider::new(temp_dir.path(), true, false);

        let result = provider
            .create_indexes(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000000e4")
                    .expect("fixture UUID"),
            )
            .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_rocksdb_create_index_set_multiple_queries() {
        let temp_dir = TempDir::new().expect("Failed to create temp dir");
        let provider = RocksDbIndexProvider::new(temp_dir.path(), false, false);

        let result1 = provider
            .create_indexes(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000052")
                    .expect("fixture UUID"),
            )
            .await;
        let result2 = provider
            .create_indexes(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000000e5")
                    .expect("fixture UUID"),
            )
            .await;
        let result3 = provider
            .create_indexes(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000000e6")
                    .expect("fixture UUID"),
            )
            .await;

        assert!(result1.is_ok());
        assert!(result2.is_ok());
        assert!(result3.is_ok());
    }

    #[test]
    fn test_open_unified_db() {
        let temp_dir = TempDir::new().expect("Failed to create temp dir");
        let options = RocksIndexOptions::new(true, false, RocksDbMemoryBudget::default());

        let path = temp_dir.path().to_string_lossy().to_string();
        let result = open_unified_db(
            &path,
            &drasi_core_types::StorageScope::default(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000000e4")
                .expect("fixture UUID"),
            &options,
        );
        assert!(result.is_ok());
    }
}
