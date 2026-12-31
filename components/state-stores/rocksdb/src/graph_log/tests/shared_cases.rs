// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared set of every store of a logged graph, with synced writes and without.

use std::{
    sync::{mpsc, Weak},
    thread::JoinHandle,
};

use shared_tests::graph_log;

use super::*;
use crate::RocksDbMemoryBudget;

/// A store with an archive, as the shared set asks for it.
fn options(sync_writes: bool) -> RocksIndexOptions {
    let budget = RocksDbMemoryBudget::from_total_budget_bytes(crate::testing::BUDGET_BYTES);
    let options = RocksIndexOptions::new(true, false, budget.expect("a budget"));
    options.with_sync_writes(sync_writes)
}

macro_rules! shared_cases {
    ($($case:ident)*) => {
        $(mod $case {
            use super::*;

            async fn run(sync_writes: bool) {
                let root = TempDir::new().expect("a folder");
                let store = RocksDbGraphStateStore::new(root.path(), options(sync_writes));
                graph_log::$case(&store).await;
            }

            #[tokio::test]
            async fn unsynced() {
                run(false).await;
            }

            #[tokio::test]
            async fn synced() {
                run(true).await;
            }
        })*
    };
}

shared_cases! {
    a_log_has_one_owner
    each_part_is_apart
    a_write_is_one_step
    writes_go_in_the_order_of_their_numbers
    the_store_tells_how_far_it_is
    a_step_reads_its_own_changes
    a_restart_finds_every_write
    an_erasure_takes_one_component
    a_write_that_is_cut_is_whole
}

#[tokio::test]
async fn the_log_says_what_its_promise_survives() {
    for sync_writes in [false, true] {
        let root = TempDir::new().expect("a folder");
        let store = RocksDbGraphStateStore::new(root.path(), options(sync_writes));
        let survives = StorageDurability::LOCAL_POWER_LOSS;
        graph_log::the_log_says_what_its_promise_survives(&store, survives).await;
    }
}

/// The store, with a way to the database that it opened last.
struct ReachableStore {
    root: PathBuf,
    options: RocksIndexOptions,
    last: std::sync::Mutex<Weak<Database>>,
    /// Another user of the database, until its log is closed.
    other: std::sync::Mutex<Option<JoinHandle<()>>>,
}

#[async_trait]
impl GraphLogStore for ReachableStore {
    async fn open_log(&self, graph_id: &str) -> Result<Log, GraphLogError> {
        if let Some(other) = self.other.lock_recover().take() {
            other.join().expect("the other user ends");
        }
        let log = RocksDbGraphLog::open(&self.root, graph_id.to_owned(), self.options.clone())?;
        *self.last.lock_recover() = Arc::downgrade(&log.database);
        Ok(Arc::new(log))
    }
}

impl ReachableStore {
    /// Another transaction holds a key that every write changes, so RocksDB refuses
    /// the next one. It holds the key until the log has closed.
    fn fail(&self) {
        let database = self.last.lock_recover().upgrade().expect("an open log");
        let (holds, is_held) = mpsc::channel();
        let other = std::thread::spawn(move || {
            let transaction = database.db.transaction();
            transaction.put(LAST_WRITE, b"held").expect("a lock");
            holds.send(()).expect("the test waits");
            while database.is_in_use().is_ok() {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        is_held.recv().expect("the key is held");
        *self.other.lock_recover() = Some(other);
    }
}

#[tokio::test]
async fn a_failed_write_ends_the_log() {
    for sync_writes in [false, true] {
        let root = TempDir::new().expect("a folder");
        let store = ReachableStore {
            root: root.path().to_owned(),
            options: options(sync_writes),
            last: std::sync::Mutex::default(),
            other: std::sync::Mutex::default(),
        };
        graph_log::a_failed_write_ends_the_log(&store, || store.fail()).await;
    }
}
