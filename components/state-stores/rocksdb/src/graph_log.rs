// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The log of a logged graph ([`GraphLogStore`]): one database for the whole
//! graph, one transaction for each write.
//!
//! # The database
//!
//! It is in `.drasi-graph-logs-v1/<storage key of the graph>` under the path of
//! the store, beside the databases of single components. It has these column
//! families, and those of the indexes:
//!
//! - `default`: the identity of the database, and the number of the last write.
//! - `graph_log`: the values of every part. A key is the part, then the key that
//!   the caller gave. The flow is the byte 0. A component is the byte 1, the
//!   length of its id in four bytes, and its id.
//! - The column families of the element index, the archive, the result index and the
//!   future queue. A key is the id of the component, which has 16 bytes, and then the
//!   key that the index has in a database of its own.
//!
//! The components share the column families. A graph can have hundreds of components,
//! and they come and go while it runs. A column family for each would cost memory for
//! each, and RocksDB creates and drops one outside every transaction, so an erasure
//! would be no part of its write.
//!
//! # One step, one transaction
//!
//! `begin` of a session begins a transaction. The indexes of the component change
//! their rows in it, and read them with these changes. [`GraphLog::write`] adds its
//! changes and its number, and commits it. A transaction locks the keys that it
//! changes. Only a write changes keys outside its own component, and there is one
//! write at a time. So open sessions never wait for each other, and no session sees
//! what another one has not written.
//!
//! # When the store has a write
//!
//! A commit hands its write to the operating system, so the write survives the end
//! of the process as soon as it is applied. [`GraphLog::stored`] syncs the
//! write-ahead log, and then every write that was applied before the sync also
//! survives a loss of power. With
//! [synced writes](crate::RocksIndexOptions::with_sync_writes) each write does that
//! sync before it returns. All of this holds as far as the disk does what a sync
//! asks of it.

use std::{
    collections::HashMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_core::interface::{
    GraphLog, GraphLogError, GraphLogStore, GraphWrite, IndexError, IndexSet, LogChange, LogPart,
    StorageDurability,
};
use drasi_core_types::{ComponentId, StorageScope};
use rocksdb::{
    BoundColumnFamily, Direction, IteratorMode, Transaction, TransactionDB, TransactionDBOptions,
};
use tokio::{
    sync::{Mutex, RwLock},
    task::{spawn_blocking, JoinError},
};

use crate::{
    element_index, future_queue, index_session::up_to_the_end_of, plugin,
    provider::RocksDbGraphStateStore, result_index, session_state::delete_transaction_prefix,
    storage_format, IndexDb, RocksIndexOptions,
};

mod session;
#[cfg(test)]
mod tests;

use session::ComponentIndexes;
pub(crate) use session::LogSession;

/// The folder of the logs under the path of a store.
pub(crate) const GRAPH_LOGS: &str = ".drasi-graph-logs-v1";

const LOG_CF: &str = "graph_log";
/// The length of the id of a component before each key of an index.
const COMPONENT_BYTES: usize = 16;
/// The key of the number of the last write, in the default column family.
const LAST_WRITE: &[u8] = b"last-write";

/// The bytes that every key of a component begins with. The length comes before the
/// id, so no component has the keys of another one whose id begins with its own.
fn component_prefix(id: &[u8]) -> Vec<u8> {
    let length = (id.len() as u32).to_be_bytes();
    [&[1][..], &length, id].concat()
}

/// What every key of a component begins with in the column families of the indexes. All
/// ids have the same length, so no component has the keys of another one.
fn component_rows(id: &ComponentId) -> [u8; COMPONENT_BYTES] {
    *id.as_uuid().as_bytes()
}

/// A key of the log, or the beginning of keys.
fn key_of(part: &LogPart, key: &[u8]) -> Vec<u8> {
    let mut bytes = match part {
        LogPart::Flow => vec![0],
        LogPart::Component(id) => component_prefix(id.as_uuid().as_bytes()),
    };
    bytes.extend_from_slice(key);
    bytes
}

/// Syncs the files of the write-ahead log in `directory`, from file number `from`
/// on, and returns the number of the last one: the only file that can still grow.
///
/// RocksDB can sync them too, but its Rust interface for a database with
/// transactions offers that only as a part of a write, and every other write waits
/// for that one. A sync of the files lets the writes go on. It covers the same
/// bytes: a commit has given them to the operating system before it returns. On
/// macOS it also does more: it empties the cache of the disk, and RocksDB as it is
/// built here does not.
///
/// A file that is gone is no loss: RocksDB removes it when its writes are in synced
/// tables.
fn sync_log_files(directory: &Path, from: u64) -> std::io::Result<u64> {
    let mut last = from;
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        let is_log = path.extension().is_some_and(|extension| extension == "log");
        let number = path
            .file_stem()
            .and_then(|stem| stem.to_str()?.parse().ok());
        let Some(number) = number.filter(|number| is_log && *number >= from) else {
            continue;
        };
        match std::fs::File::open(&path) {
            Ok(file) => file.sync_data()?,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        last = last.max(number);
    }
    if last > from {
        std::fs::File::open(directory)?.sync_all()?;
    }
    Ok(last)
}

/// RocksDB has no error of its own for a database that another process has open.
fn is_open_elsewhere(error: &rocksdb::Error) -> bool {
    error.kind() == rocksdb::ErrorKind::IOError && error.to_string().contains("While lock file")
}

#[async_trait]
impl GraphLogStore for RocksDbGraphStateStore {
    /// Opens the database of the graph, and creates it for a graph that the store
    /// does not know. An id has the same form as for
    /// [`create_indexes`](drasi_core::graph::StateStore::create_indexes).
    ///
    /// RocksDB locks the database, so another process gets
    /// [`GraphLogError::AlreadyOpen`] too.
    async fn open_log(&self, graph_id: &str) -> Result<Arc<dyn GraphLog>, GraphLogError> {
        crate::provider::validate_graph_scope(graph_id)?;
        let (root, options) = (self.path.clone(), self.options.clone());
        let graph = graph_id.to_owned();
        let opened = spawn_blocking(move || RocksDbGraphLog::open(&root, graph, options)).await;
        Ok(Arc::new(opened.map_err(IndexError::other)??))
    }
}

/// The database of one graph and how far it is. Its functions block.
struct Database {
    db: Arc<IndexDb>,
    directory: PathBuf,
    /// The column families of the indexes.
    index_columns: Vec<String>,
    sync_writes: bool,
    applied: AtomicU64,
    stored: AtomicU64,
    /// Why the log takes nothing more.
    closed: std::sync::Mutex<Option<String>>,
}

impl Database {
    /// Opens it, with everything in it stored. Also returns the number of the file
    /// of the write-ahead log that it writes to.
    fn open(
        root: &Path,
        graph: String,
        options: &RocksIndexOptions,
    ) -> Result<(Self, u64), GraphLogError> {
        storage_format::prepare_root(root)?;
        // RocksDB does not know a database that this process has open under
        // another path, and the two would destroy it. So there is one path.
        let root = &root.canonicalize().map_err(IndexError::other)?;
        let key = StorageScope::new(graph.as_str()).storage_key();
        let directory = plugin::storage_directory(&root.join(GRAPH_LOGS), &key);
        let path = directory.to_str().ok_or(IndexError::NotSupported)?;
        let Some(exclusive) = plugin::acquire_closed(path) else {
            return Err(GraphLogError::AlreadyOpen(graph));
        };
        let mut columns = element_index::element_cf_descriptors(options, COMPONENT_BYTES);
        columns.extend(result_index::result_cf_descriptors(
            options,
            COMPONENT_BYTES,
        ));
        columns.extend(future_queue::future_queue_cf_descriptors(
            options,
            COMPONENT_BYTES,
        ));
        let names = columns.iter().map(|column| column.name().to_owned());
        let index_columns: Vec<_> = names.collect();
        columns.extend([rocksdb::DEFAULT_COLUMN_FAMILY_NAME, LOG_CF].map(|name| {
            let base = crate::cf_options::base_cf_options(options.memory_budget().block_cache());
            crate::sizing::descriptor(name, base, options)
        }));
        let opened = TransactionDB::open_cf_descriptors(
            &plugin::database_options(options),
            &TransactionDBOptions::default(),
            path,
            columns,
        );
        let db = match opened {
            Ok(db) => exclusive.open(db),
            Err(error) if is_open_elsewhere(&error) => {
                return Err(GraphLogError::AlreadyOpen(graph))
            }
            Err(error) => return Err(IndexError::other(error).into()),
        };
        let with_data = [&index_columns[..], &[LOG_CF.to_owned()]].concat();
        storage_format::verify_graph_log(&db, &graph, &with_data)?;
        let db = Arc::new(db);
        exclusive.publish(&db);

        let last = match db.get(LAST_WRITE).map_err(IndexError::other)? {
            Some(bytes) => {
                u64::from_be_bytes(bytes.try_into().map_err(|_| IndexError::CorruptedData)?)
            }
            None => 0,
        };
        // The process before this one can have ended before a sync.
        let log_file = sync_log_files(&directory, 0).map_err(IndexError::other)?;
        if log_file == 0 {
            let missing = "RocksDB has no write-ahead log beside its tables";
            return Err(IndexError::other(std::io::Error::other(missing)).into());
        }
        for folder in directory.ancestors().skip(1) {
            if !folder.starts_with(root) {
                break;
            }
            let synced = std::fs::File::open(folder).and_then(|folder| folder.sync_all());
            synced.map_err(IndexError::other)?;
        }
        let database = Self {
            db,
            directory,
            index_columns,
            sync_writes: options.sync_writes(),
            applied: last.into(),
            stored: last.into(),
            closed: std::sync::Mutex::default(),
        };
        Ok((database, log_file))
    }

    fn log(&self) -> Result<Arc<BoundColumnFamily<'_>>, IndexError> {
        crate::column_family(&self.db, LOG_CF)
    }

    fn applied(&self) -> u64 {
        self.applied.load(Ordering::Acquire)
    }

    fn stored(&self) -> u64 {
        self.stored.load(Ordering::Acquire)
    }

    fn is_in_use(&self) -> Result<(), GraphLogError> {
        match &*self.closed.lock_recover() {
            Some(why) => Err(GraphLogError::Closed(why.clone())),
            None => Ok(()),
        }
    }

    fn close(&self, why: String) {
        self.closed.lock_recover().get_or_insert(why);
    }

    fn failed(&self, error: GraphLogError) -> GraphLogError {
        self.close(error.to_string());
        error
    }

    /// The work has no end that anybody knows.
    fn lost(&self, error: JoinError) -> GraphLogError {
        self.failed(GraphLogError::Unknown(IndexError::other(error)))
    }

    /// Adds the changes and the number of a write to the transaction of its step,
    /// and commits it.
    fn commit(
        &self,
        transaction: Transaction<'_, TransactionDB>,
        number: u64,
        changes: Vec<LogChange>,
    ) -> Result<(), GraphLogError> {
        let staged = self.stage(&transaction, number, changes);
        // The drop of the transaction rolls it back.
        staged.map_err(|error| self.failed(GraphLogError::NotApplied(error)))?;
        let committed = transaction.commit().map_err(IndexError::other);
        committed.map_err(|error| self.failed(GraphLogError::Unknown(error)))?;
        self.applied.store(number, Ordering::Release);
        Ok(())
    }

    fn stage(
        &self,
        transaction: &Transaction<'_, TransactionDB>,
        number: u64,
        changes: Vec<LogChange>,
    ) -> Result<(), IndexError> {
        let log = self.log()?;
        for change in changes {
            match change {
                LogChange::Put { part, key, value } => transaction
                    .put_cf(&log, key_of(&part, &key), value)
                    .map_err(IndexError::other)?,
                LogChange::Delete { part, key } => transaction
                    .delete_cf(&log, key_of(&part, &key))
                    .map_err(IndexError::other)?,
                LogChange::DeletePrefix { part, prefix } => {
                    delete_transaction_prefix(transaction, &log, &key_of(&part, &prefix))?
                }
                LogChange::Erase(component) => {
                    let rows = component_rows(&component);
                    for column in &self.index_columns {
                        let column = crate::column_family(&self.db, column)?;
                        delete_transaction_prefix(transaction, &column, &rows)?;
                    }
                    let part = LogPart::Component(component);
                    delete_transaction_prefix(transaction, &log, &key_of(&part, b""))?
                }
            }
        }
        let number = number.to_be_bytes();
        transaction
            .put(LAST_WRITE, number)
            .map_err(IndexError::other)
    }

    /// Syncs everything that is applied. `log_file` is the first file of the
    /// write-ahead log that a sync has not covered to its end.
    fn sync(&self, log_file: &mut u64) -> Result<u64, GraphLogError> {
        let applied = self.applied();
        let synced = sync_log_files(&self.directory, *log_file).map_err(IndexError::other);
        // A sync that RocksDB did itself can have failed. The system tells that
        // once, so the sync here does not hear of it.
        let synced = synced.and_then(|last| {
            let errors = self.db.property_int_value("rocksdb.background-errors");
            match errors.map_err(IndexError::other)? {
                None | Some(0) => Ok(last),
                Some(_) => Err(IndexError::other(std::io::Error::other(
                    "RocksDB failed to write its tables",
                ))),
            }
        });
        *log_file = synced.map_err(|error| self.failed(GraphLogError::Unknown(error)))?;
        self.stored.fetch_max(applied, Ordering::AcqRel);
        Ok(self.stored())
    }
}

struct RocksDbGraphLog {
    database: Arc<Database>,
    /// A write has it alone and the reads share it. The work in the database holds
    /// it, so a call that comes later waits also for work whose caller is gone.
    turn: Arc<RwLock<()>>,
    /// One sync at a time. The value is the one that [`Database::sync`] keeps.
    log_file: Arc<Mutex<u64>>,
    options: RocksIndexOptions,
    /// The components whose indexes somebody asked for.
    components: std::sync::Mutex<HashMap<ComponentId, ComponentIndexes>>,
}

/// The session of a write, and the sessions of the other components that it erases.
type SessionsOfAWrite = (Option<(ComponentId, Arc<LogSession>)>, Vec<Arc<LogSession>>);

impl RocksDbGraphLog {
    /// Opens the log. It blocks.
    fn open(root: &Path, graph: String, options: RocksIndexOptions) -> Result<Self, GraphLogError> {
        let (database, log_file) = Database::open(root, graph, &options)?;
        Ok(Self {
            database: Arc::new(database),
            turn: Arc::default(),
            log_file: Arc::new(Mutex::new(log_file)),
            options,
            components: std::sync::Mutex::default(),
        })
    }

    /// Refuses a write whose component has no open session, and one that erases a
    /// component whose open session is not its own.
    fn sessions_of(&self, write: &GraphWrite) -> Result<SessionsOfAWrite, GraphLogError> {
        let components = self.components.lock_recover();
        let session_of = |component| Some(components.get(component)?.session.clone());
        let own = match &write.session {
            Some(component) => {
                let session = session_of(component).filter(|session| session.is_open());
                let session = session.ok_or_else(|| GraphLogError::NoSession(component.clone()))?;
                Some((component.clone(), session))
            }
            None => None,
        };
        let mut erased = HashMap::new();
        for change in &write.changes {
            let LogChange::Erase(component) = change else {
                continue;
            };
            if write.session.as_ref() == Some(component) {
                continue;
            }
            if let Some(session) = session_of(component) {
                if session.is_open() {
                    return Err(GraphLogError::SessionIsOpen(component.clone()));
                }
                erased.insert(component, session);
            }
        }
        Ok((own, erased.into_values().collect()))
    }

    /// Does work that blocks. It goes on when the caller is gone, and `hold` is held
    /// until it is over.
    async fn blocking<H: Send + 'static, T: Send + 'static>(
        &self,
        mut hold: H,
        work: impl FnOnce(&Database, &mut H) -> T + Send + 'static,
    ) -> Result<T, JoinError> {
        let database = self.database.clone();
        spawn_blocking(move || {
            let done = work(&database, &mut hold);
            // In this order: who gets the hold next can open the log again.
            drop(database);
            drop(hold);
            done
        })
        .await
    }

    async fn read<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Database) -> Result<T, IndexError> + Send + 'static,
    ) -> Result<T, GraphLogError> {
        let turn = self.turn.clone().read_owned().await;
        self.database.is_in_use()?;
        let read = self.blocking(turn, |database, _| work(database)).await;
        Ok(read.map_err(IndexError::other)??)
    }
}

#[async_trait]
impl GraphLog for RocksDbGraphLog {
    /// A write that the store has survives the end of the process and a loss of
    /// power. An applied write that the store does not have yet survives the end of
    /// the process.
    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_POWER_LOSS
    }

    fn stored_through(&self) -> u64 {
        self.database.stored()
    }

    /// Syncs the write-ahead log if no sync has covered the write yet. The sync
    /// covers every write that was applied when it began, and other writes go on
    /// while it runs.
    async fn stored(&self, number: u64) -> Result<u64, GraphLogError> {
        let database = &self.database;
        if number <= database.stored() {
            return Ok(database.stored());
        }
        // A write that was cut is decided first.
        drop(self.turn.read().await);
        let log_file = self.log_file.clone().lock_owned().await;
        if number <= database.stored() {
            return Ok(database.stored());
        }
        database.is_in_use()?;
        if number > database.applied() {
            return Err(GraphLogError::NotWritten(number));
        }
        let synced = self.blocking(log_file, |database, log_file| database.sync(log_file));
        synced
            .await
            .unwrap_or_else(|error| Err(database.lost(error)))
    }

    async fn write(&self, write: GraphWrite) -> Result<(), GraphLogError> {
        let turn = self.turn.clone().write_owned().await;
        self.database.is_in_use()?;
        let next = self.database.applied() + 1;
        if write.number != next {
            return Err(GraphLogError::OutOfOrder {
                given: write.number,
                next,
            });
        }
        // Until this write is over, no session begins: `begin` takes the turn too.
        let (own, erased) = self.sessions_of(&write)?;
        if let Some((_, own)) = &own {
            own.finish_calls().await;
        }
        let mut log_file = None;
        if self.database.sync_writes {
            log_file = Some(self.log_file.clone().lock_owned().await);
        }
        let written = self.blocking((turn, log_file), move |database, (_, log_file)| {
            // A call that reads an index waits until the write is decided.
            let _erased: Vec<_> = erased.iter().map(|session| session.take()).collect();
            let GraphWrite {
                number, changes, ..
            } = write;
            match &own {
                Some((component, own)) => {
                    let committed = own.take().commit(|transaction| {
                        let transaction = transaction
                            .map_err(|error| database.failed(GraphLogError::NotApplied(error)))?;
                        database.commit(transaction, number, changes)
                    });
                    // The caller can have rolled it back after it stopped waiting.
                    committed.ok_or_else(|| GraphLogError::NoSession(component.clone()))??;
                }
                None => database.commit(database.db.transaction(), number, changes)?,
            }
            if let Some(log_file) = log_file {
                database.sync(log_file)?;
            }
            Ok(())
        });
        let written = written.await;
        written.unwrap_or_else(|error| Err(self.database.lost(error)))
    }

    async fn get(&self, part: &LogPart, key: &[u8]) -> Result<Option<Vec<u8>>, GraphLogError> {
        let key = key_of(part, key);
        self.read(move |database| {
            let value = database.db.get_cf(&database.log()?, key);
            value.map_err(IndexError::other)
        })
        .await
    }

    async fn scan(
        &self,
        part: &LogPart,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, GraphLogError> {
        let first = match after {
            // The next key there can be.
            Some(after) if after >= prefix => [key_of(part, after), vec![0]].concat(),
            _ => key_of(part, prefix),
        };
        let of_prefix = key_of(part, prefix);
        let of_part = key_of(part, b"").len();
        self.read(move |database| {
            let options = up_to_the_end_of(&of_prefix);
            let from = IteratorMode::From(&first, Direction::Forward);
            let log = database.log()?;
            let entries = database.db.iterator_cf_opt(&log, options, from);
            let page = entries.take(limit.max(1)).map(|entry| {
                let (key, value) = entry.map_err(IndexError::other)?;
                Ok((key[of_part..].to_vec(), value.into_vec()))
            });
            page.collect()
        })
        .await
    }

    async fn indexes(&self, component: &ComponentId) -> Result<IndexSet, GraphLogError> {
        self.database.is_in_use()?;
        let mut components = self.components.lock_recover();
        let indexes = components.entry(component.clone()).or_insert_with(|| {
            ComponentIndexes::new(component, &self.database, &self.turn, &self.options)
        });
        Ok(indexes.set())
    }

    async fn close(&self) -> Result<(), GraphLogError> {
        let _turn = self.turn.write().await;
        let _log_file = self.log_file.lock().await;
        self.database.close("its owner closed it".to_owned());
        let sessions: Vec<_> = {
            let components = self.components.lock_recover();
            let sessions = components.values().map(|it| it.session.clone());
            sessions.collect()
        };
        for session in sessions {
            session.roll_back();
            session.finish_calls().await;
        }
        Ok(())
    }
}
