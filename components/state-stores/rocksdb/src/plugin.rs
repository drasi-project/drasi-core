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

//! The RocksDB state store.
//!
//! [`RocksDbStateStore`] implements Drasi Core's `IndexBackendPlugin` for
//! RocksDB-based persistent storage. A DrasiLib instance registers the
//! graph-scoped [`crate::provider::RocksDbGraphStateStore`] instead (see
//! the crate documentation).

use crate::IndexDb;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_core::interface::{CreatedIndexes, IndexBackendPlugin, IndexError, IndexSet};
use drasi_core_types::{ComponentId, StorageScope};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, Weak};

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

/// What this process holds of one database directory.
enum Directory {
    /// Open, shared by every user; a handle that no longer upgrades is
    /// closing.
    Open(Weak<IndexDb>),
    /// Being opened or erased by one caller.
    Busy,
}

/// The database directories this process holds, by path: one owner per
/// directory, so an opening never races another opening, a close or an
/// erase of the same directory.
#[derive(Default)]
struct Directories {
    held: Mutex<HashMap<String, Directory>>,
    changed: Condvar,
}

fn directories() -> &'static Directories {
    static DIRECTORIES: OnceLock<Directories> = OnceLock::new();
    DIRECTORIES.get_or_init(Directories::default)
}

/// The directory at `key`: its open database, else the directory itself,
/// held exclusively. Waits while another caller opens or erases it, or while
/// its database closes.
fn acquire(key: &str) -> Held {
    let directories = directories();
    let mut held = directories.held.lock_recover();
    loop {
        match held.get(key) {
            Some(Directory::Open(open)) => {
                if let Some(db) = open.upgrade() {
                    return Held::Open(db);
                }
            }
            Some(Directory::Busy) => {}
            None => {
                held.insert(key.to_owned(), Directory::Busy);
                return Held::Exclusive(Exclusive {
                    key: key.to_owned(),
                });
            }
        }
        held = directories
            .changed
            .wait(held)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// The directory at `key`, held exclusively, or `None` while its database is
/// open. Waits as [`acquire`] does, and never shares the database.
pub(crate) fn acquire_closed(key: &str) -> Option<Exclusive> {
    let directories = directories();
    let mut held = directories.held.lock_recover();
    loop {
        match held.get(key) {
            Some(Directory::Open(open)) if open.strong_count() > 0 => return None,
            Some(_) => {}
            None => {
                held.insert(key.to_owned(), Directory::Busy);
                return Some(Exclusive {
                    key: key.to_owned(),
                });
            }
        }
        held = directories
            .changed
            .wait(held)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

enum Held {
    Open(Arc<IndexDb>),
    Exclusive(Exclusive),
}

/// A directory held exclusively, released when dropped unless it was
/// opened.
pub(crate) struct Exclusive {
    key: String,
}

impl Exclusive {
    /// The directory opened as `db`: dropping it releases the directory.
    pub(crate) fn open(&self, db: rocksdb::TransactionDB) -> IndexDb {
        IndexDb {
            db,
            _opening: Opening {
                key: self.key.clone(),
            },
        }
    }

    /// Shares `db`, opened by [`Self::open`], with later openings.
    pub(crate) fn publish(self, db: &Arc<IndexDb>) {
        directories()
            .held
            .lock_recover()
            .insert(self.key.clone(), Directory::Open(Arc::downgrade(db)));
        // Dropped now, `self` finds the directory open and leaves it.
    }
}

impl Drop for Exclusive {
    fn drop(&mut self) {
        let directories = directories();
        let mut held = directories.held.lock_recover();
        if matches!(held.get(&self.key), Some(Directory::Busy)) {
            held.remove(&self.key);
        }
        drop(held);
        directories.changed.notify_all();
    }
}

/// The opening of one directory, dropped after its database has closed:
/// it releases the directory.
pub(crate) struct Opening {
    key: String,
}

impl Drop for Opening {
    fn drop(&mut self) {
        let directories = directories();
        let mut held = directories.held.lock_recover();
        // While its database closes, nobody else can hold the directory.
        if matches!(held.get(&self.key), Some(Directory::Open(open)) if open.strong_count() == 0) {
            held.remove(&self.key);
        }
        drop(held);
        directories.changed.notify_all();
    }
}

/// Deletes the database of `query_id` in `scope` under `path`: its directory
/// and, for a hashed directory, its manifest entry. Idempotent. A database
/// open in this process is refused; one closing is erased once it closed.
pub(crate) fn erase_database(
    path: &Path,
    scope: &StorageScope,
    query_id: &ComponentId,
) -> Result<(), IndexError> {
    let storage_key = scope.component_key(query_id);
    let directory = storage_directory(path, &storage_key);
    let key = directory.to_string_lossy().into_owned();
    let _exclusive = match acquire(&key) {
        Held::Open(_) => {
            return Err(IndexError::other(std::io::Error::new(
                std::io::ErrorKind::ResourceBusy,
                format!("RocksDB database {key} is open in this process"),
            )))
        }
        Held::Exclusive(exclusive) => exclusive,
    };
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

/// The options of every database, apart from those of its column families.
pub(crate) fn database_options(options: &RocksIndexOptions) -> rocksdb::Options {
    let mut db_opts = rocksdb::Options::default();
    db_opts.create_if_missing(true);
    db_opts.create_missing_column_families(true);
    db_opts.set_write_buffer_manager(options.memory_budget().write_buffer_manager());
    db_opts.set_use_direct_reads(options.direct_io());
    db_opts.set_use_direct_io_for_flush_and_compaction(options.direct_io());
    db_opts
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
    let db_opts = database_options(options);

    let directory = storage_directory(Path::new(path), &storage_key);
    let Some(db_path) = directory.to_str() else {
        return Err(IndexError::NotSupported);
    };
    let exclusive = match acquire(db_path) {
        Held::Open(db) => return Ok(db),
        Held::Exclusive(exclusive) => exclusive,
    };
    if let Some(hashed) = hashed_directory(&storage_key) {
        crate::owners::record(Path::new(path), &hashed, scope, query_id)?;
    }

    let mut cfs = element_index::element_cf_descriptors(options, 0);
    cfs.extend(result_index::result_cf_descriptors(options, 0));
    cfs.extend(future_queue::future_queue_cf_descriptors(options, 0));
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
    let db = exclusive.open(
        rocksdb::TransactionDB::open_cf_descriptors(&db_opts, &txn_db_opts, db_path, cfs)
            .map_err(IndexError::other)?,
    );
    crate::storage_format::verify_database(&db, scope, query_id, &columns)?;
    let db = Arc::new(db);
    exclusive.publish(&db);
    Ok(db)
}

/// RocksDB state store provider.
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
pub struct RocksDbStateStore {
    path: PathBuf,
    enable_archive: bool,
    direct_io: bool,
    memory_budget: RocksDbMemoryBudget,
}

impl RocksDbStateStore {
    /// Creates a new RocksDB state store.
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
    /// use drasi_state_store_rocksdb::RocksDbStateStore;
    ///
    /// let provider = RocksDbStateStore::new("/data/drasi", true, false);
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
impl IndexBackendPlugin for RocksDbStateStore {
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

        let db = open_unified_db(&path, scope, query_id, &options)?;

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
    fn test_rocksdb_state_store_new() {
        let provider = RocksDbStateStore::new("/data/drasi", true, false);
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
    fn test_rocksdb_state_store_new_from_pathbuf() {
        let path = PathBuf::from("/var/lib/drasi");
        let provider = RocksDbStateStore::new(path, false, true);
        assert_eq!(provider.path(), &PathBuf::from("/var/lib/drasi"));
        assert!(!provider.is_archive_enabled());
        assert!(provider.is_direct_io_enabled());
    }

    #[test]
    fn test_rocksdb_state_store_total_memory_budget() {
        let provider = RocksDbStateStore::new("/data/drasi", false, false)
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
    fn test_rocksdb_state_store_rejects_invalid_total_memory_budget() {
        assert!(matches!(
            RocksDbStateStore::new("/data/drasi", false, false).with_memory_budget_bytes(1),
            Err(RocksDbMemoryBudgetError::ZeroWriteBufferBudget)
        ));
    }

    #[test]
    fn test_rocksdb_state_store_custom_memory_budget() {
        let budget = RocksDbMemoryBudget::new(32 * 1024 * 1024, 8 * 1024 * 1024, false)
            .expect("valid budget");
        let provider =
            RocksDbStateStore::new("/data/drasi", false, false).with_memory_budget(budget);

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
    fn test_rocksdb_state_store_survives_a_process_restart() {
        let provider = RocksDbStateStore::new("/tmp/test", false, false);
        assert!(!provider.durability().is_volatile());
        assert!(provider.supports_atomic_query_output());
    }

    #[test]
    fn test_rocksdb_state_store_all_options_enabled() {
        let provider = RocksDbStateStore::new("/data/drasi", true, true);
        assert!(provider.is_archive_enabled());
        assert!(provider.is_direct_io_enabled());
    }

    #[test]
    fn test_rocksdb_state_store_all_options_disabled() {
        let provider = RocksDbStateStore::new("/data/drasi", false, false);
        assert!(!provider.is_archive_enabled());
        assert!(!provider.is_direct_io_enabled());
    }

    #[tokio::test]
    async fn test_rocksdb_create_index_set() {
        let temp_dir = TempDir::new().expect("Failed to create temp dir");
        let provider = RocksDbStateStore::new(temp_dir.path(), true, false);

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
        let provider = RocksDbStateStore::new(temp_dir.path(), false, false);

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

    /// Threads open, write and drop one directory's database at once, so
    /// openings race each other and the closes of other threads' last
    /// handles: each opening shares the open database or waits for the
    /// close, never finding the directory still locked.
    #[test]
    fn concurrent_openings_and_closings_of_one_directory_never_find_it_locked() {
        let directory = TempDir::new().expect("directory");
        let path = directory.path().to_string_lossy().into_owned();
        let owner = ComponentId::generate();
        let barrier = std::sync::Barrier::new(8);
        let failures = Mutex::new(Vec::new());
        std::thread::scope(|threads| {
            for thread in 0..8u8 {
                let (path, owner, barrier, failures) = (&path, &owner, &barrier, &failures);
                threads.spawn(move || {
                    for round in 0..25u8 {
                        barrier.wait();
                        let db = match open_unified_db(
                            path,
                            &StorageScope::default(),
                            owner,
                            &crate::testing::options(),
                        ) {
                            Ok(db) => db,
                            Err(error) => {
                                failures
                                    .lock_recover()
                                    .push(format!("round {round}: {error}"));
                                continue;
                            }
                        };
                        db.put([thread], [round]).expect("write");
                        // Half the handles are dropped by another thread.
                        if thread % 2 == 0 {
                            std::thread::spawn(move || drop(db)).join().expect("drop");
                        }
                    }
                });
            }
        });
        assert_eq!(failures.into_inner_recover(), Vec::<String>::new());
        let db = open_unified_db(
            &path,
            &StorageScope::default(),
            &owner,
            &crate::testing::options(),
        )
        .expect("reopen");
        for thread in 0..8u8 {
            assert_eq!(
                db.get([thread]).expect("read").as_deref(),
                Some(&[24u8][..])
            );
        }
    }

    /// Marks the database of `owner` under `path` as closing, as a dropped
    /// last handle does until its close finishes, and returns what finishes
    /// the close.
    fn closing(path: &Path, owner: &ComponentId) -> Opening {
        let key = storage_directory(path, &StorageScope::default().component_key(owner))
            .to_string_lossy()
            .into_owned();
        directories()
            .held
            .lock_recover()
            .insert(key.clone(), Directory::Open(Weak::new()));
        Opening { key }
    }

    /// Runs `work` on another thread and checks that it waits until `close`
    /// is dropped.
    fn waits_for_the_close<T: Send>(close: Opening, work: impl FnOnce() -> T + Send) -> T {
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|threads| {
            let waiting = threads.spawn(|| {
                let result = work();
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                result
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(
                !done.load(std::sync::atomic::Ordering::SeqCst),
                "it did not wait for the close"
            );
            drop(close);
            waiting.join().expect("finished")
        })
    }

    /// An opening that finds the directory's database closing waits for
    /// the close, then opens the directory.
    #[test]
    fn an_opening_waits_for_a_closing_database() {
        let directory = TempDir::new().expect("directory");
        let path = directory.path().to_string_lossy().into_owned();
        let owner = ComponentId::generate();
        let close = closing(directory.path(), &owner);
        let db = waits_for_the_close(close, || {
            open_unified_db(
                &path,
                &StorageScope::default(),
                &owner,
                &crate::testing::options(),
            )
        })
        .expect("opened once closed");
        db.put(b"key", b"value").expect("write");
    }

    /// An erase refuses a database open in this process, and erases one
    /// that is closing once it closed.
    #[test]
    fn an_erase_refuses_an_open_database_and_waits_for_a_closing_one() {
        let directory = TempDir::new().expect("directory");
        let path = directory.path().to_string_lossy().into_owned();
        let owner = ComponentId::generate();
        let scope = StorageScope::default();
        let db = open_unified_db(&path, &scope, &owner, &crate::testing::options()).expect("open");
        db.put(b"key", b"value").expect("write");
        let error = erase_database(directory.path(), &scope, &owner)
            .expect_err("an open database is not erased");
        assert!(
            error.to_string().contains("is open in this process"),
            "{error}"
        );
        drop(db);
        let close = closing(directory.path(), &owner);
        waits_for_the_close(close, || erase_database(directory.path(), &scope, &owner))
            .expect("erased once closed");
        assert!(!storage_directory(directory.path(), &scope.component_key(&owner)).exists());
        let db = open_unified_db(&path, &scope, &owner, &crate::testing::options()).expect("open");
        assert_eq!(db.get(b"key").expect("read"), None);
    }
}
