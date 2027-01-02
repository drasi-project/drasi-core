// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    future::Future,
    time::{Duration, Instant},
};

use drasi_core::graph::{StateStore, StoreInventory};
use rocksdb::{TransactionOptions, WriteOptions};
use tempfile::TempDir;

use super::*;
use crate::index_session::end_of;

mod indexes;
mod shared_cases;

type Log = Arc<dyn GraphLog>;

const GRAPH: &str = "shop";

fn store(root: &Path, sync_writes: bool) -> RocksDbGraphStateStore {
    let options = crate::testing::options().with_sync_writes(sync_writes);
    RocksDbGraphStateStore::new(root, options)
}

async fn open(root: &Path) -> Log {
    let opened = store(root, false).open_log(GRAPH).await;
    opened.expect("the log opens")
}

/// The log as its own type, to reach the database.
fn open_database(root: &Path) -> RocksDbGraphLog {
    let options = crate::testing::options();
    RocksDbGraphLog::open(root, GRAPH.to_owned(), options).expect("the database opens")
}

fn component(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

fn put(part: &LogPart, key: &[u8], value: &[u8]) -> LogChange {
    LogChange::Put {
        part: part.clone(),
        key: key.to_vec(),
        value: value.to_vec(),
    }
}

fn plain(number: u64, changes: Vec<LogChange>) -> GraphWrite {
    GraphWrite {
        number,
        session: None,
        changes,
    }
}

/// A write that has its number as the value of two keys in two parts.
fn numbered(number: u64) -> GraphWrite {
    let value = number.to_be_bytes();
    let part = LogPart::Component(component(1));
    plain(
        number,
        vec![put(&LogPart::Flow, b"n", &value), put(&part, b"n", &value)],
    )
}

/// The number that the last write left, checked to be the same in both parts.
async fn number_in(log: &dyn GraphLog) -> u64 {
    let part = LogPart::Component(component(1));
    let flow = log.get(&LogPart::Flow, b"n").await.expect("a read");
    assert_eq!(flow, log.get(&part, b"n").await.expect("a read"));
    flow.map_or(0, |bytes| {
        u64::from_be_bytes(bytes.try_into().expect("a number"))
    })
}

async fn keys(log: &dyn GraphLog, part: &LogPart, prefix: &[u8]) -> Vec<Vec<u8>> {
    let mut keys: Vec<Vec<u8>> = Vec::new();
    loop {
        let after = keys.last().map(Vec::as_slice);
        let page = log.scan(part, prefix, after, 100).await.expect("a page");
        if page.is_empty() {
            return keys;
        }
        keys.extend(page.into_iter().map(|(key, _)| key));
    }
}

#[test]
fn an_id_that_begins_with_another_id_has_other_keys() {
    let (short, long) = (component_prefix(b"ab"), component_prefix(b"abc"));
    assert!(!long.starts_with(&short) && !short.starts_with(&long));
    // The same bytes, cut at another place.
    assert_ne!([&short[..], b"cd"].concat(), [&long[..], b"d"].concat());
    assert!(!short.starts_with(&key_of(&LogPart::Flow, b"")));
    // The keys of a part are the ones from its beginning to its end.
    assert!(
        end_of(vec![255, 255]).is_empty(),
        "nothing comes after them"
    );
    assert_eq!(end_of(vec![1, 7, 255, 255]), [1, 8]);
    assert_eq!(end_of(vec![0]), [1]);
}

#[tokio::test]
async fn the_parts_are_apart_and_an_erasure_takes_one() {
    let root = TempDir::new().expect("a folder");
    let log = open(root.path()).await;
    // The ids follow each other, and the last bytes of `b` are 255.
    let ids = [component(0xfe), component(0xff), component(0x100)];
    let [a, b, c] = ids.clone().map(LogPart::Component);
    let parts = [&LogPart::Flow, &a, &b, &c];
    // More keys than one round of a deletion takes.
    let mut all: Vec<Vec<u8>> = (0..300_u16).map(|n| n.to_be_bytes().to_vec()).collect();
    all.extend([vec![], vec![0xff], vec![0xff, 0xff], vec![0xff, 0xff, 1]]);
    all.sort();
    let put_all = |part| all.iter().map(move |key| put(part, key, b"value"));
    let changes = parts.into_iter().flat_map(put_all).collect();
    log.write(plain(1, changes)).await.expect("a write");
    for part in parts {
        assert_eq!(keys(&*log, part, b"").await, all, "the order of the bytes");
        let last = keys(&*log, part, b"\xff\xff").await;
        assert_eq!(last, [vec![0xff, 0xff], vec![0xff, 0xff, 1]]);
    }

    // A later change of a write sees what an earlier one did.
    let erasure = vec![
        put(&b, b"early", b"value"),
        LogChange::Erase(ids[1].clone()),
        put(&b, b"late", b"value"),
        LogChange::DeletePrefix {
            part: c.clone(),
            prefix: vec![0xff],
        },
        LogChange::Delete {
            part: c.clone(),
            key: vec![],
        },
    ];
    log.write(plain(2, erasure)).await.expect("the erasure");
    drop(log);
    let log = open(root.path()).await;
    assert_eq!(keys(&*log, &b, b"").await, [b"late"]);
    assert_eq!(keys(&*log, &a, b"").await, all);
    assert_eq!(keys(&*log, &LogPart::Flow, b"").await, all);
    let left = keys(&*log, &c, b"").await;
    assert_eq!(left, all[1..=300]);
}

#[tokio::test]
async fn a_restart_and_an_end_without_close_find_every_write() {
    let root = TempDir::new().expect("a folder");
    let mut number = 0;
    for closes in [true, false, true, false] {
        let log = open(root.path()).await;
        assert_eq!(log.stored_through(), number);
        assert_eq!(number_in(&*log).await, number);
        for _ in 0..3 {
            number += 1;
            log.write(numbered(number)).await.expect("a write");
        }
        assert_eq!(log.stored_through(), number - 3, "no sync was asked for");
        if closes {
            log.close().await.expect("the log closes");
            log.close().await.expect("it is closed already");
            let late = log.write(numbered(number + 1)).await;
            assert!(matches!(late, Err(GraphLogError::Closed(_))), "{late:?}");
            let late = log.get(&LogPart::Flow, b"n").await;
            assert!(matches!(late, Err(GraphLogError::Closed(_))), "{late:?}");
        }
    }
    assert_eq!(open(root.path()).await.stored_through(), number);
}

#[tokio::test]
async fn one_sync_answers_for_every_applied_write() {
    let root = TempDir::new().expect("a folder");
    let log = open(root.path()).await;
    for number in 1..=5 {
        log.write(numbered(number)).await.expect("a write");
    }
    assert_eq!(log.stored_through(), 0);
    assert_eq!(log.stored(2).await.expect("the second write"), 5);
    log.write(numbered(6)).await.expect("a write");
    assert_eq!(log.stored(5).await.expect("no sync is needed"), 5);
    assert_eq!(log.stored(6).await.expect("the sixth write"), 6);

    let synced = store(root.path(), true).open_log("synced").await;
    let synced = synced.expect("the log opens");
    for number in 1..=3 {
        synced.write(numbered(number)).await.expect("a write");
        assert_eq!(synced.stored_through(), number, "each write is synced");
    }
}

/// A sync has this lock while it runs.
#[tokio::test]
async fn a_write_goes_on_while_a_sync_runs() {
    let root = TempDir::new().expect("a folder");
    let log = open_database(root.path());
    log.write(numbered(1)).await.expect("a write");
    let syncs = log.log_file.lock().await;
    let mut stored = log.stored(1);
    assert!(futures::poll!(&mut stored).is_pending());
    log.write(numbered(2)).await.expect("it does not wait");
    assert!(futures::poll!(&mut stored).is_pending());
    assert_eq!(log.stored_through(), 0);
    drop(syncs);
    assert_eq!(stored.await.expect("one sync for both"), 2);
}

#[test]
fn a_sync_takes_every_file_that_can_have_grown() {
    let folder = TempDir::new().expect("a folder");
    for name in ["LOG", "000009.sst", "000004.log", "000007.log", "x.log"] {
        std::fs::write(folder.path().join(name), b"bytes").expect("a file");
    }
    let sync = |from| sync_log_files(folder.path(), from).expect("a sync");
    assert_eq!((sync(0), sync(4), sync(7)), (7, 7, 7));
    // Its tables have the writes of a file that is gone.
    assert_eq!(sync(8), 8);
}

/// A component that nobody asked the indexes of has no session, and neither has one
/// that is in no step.
#[tokio::test]
async fn a_component_that_is_in_no_step_has_no_session() {
    let root = TempDir::new().expect("a folder");
    let log = open(root.path()).await;
    for _ in 0..2 {
        let mut write = numbered(1);
        write.session = Some(component(1));
        let refused = log.write(write).await.expect_err("a refusal");
        assert!(
            matches!(&refused, GraphLogError::NoSession(id) if *id == component(1)),
            "{refused:?}"
        );
        drop(log.indexes(&component(1)).await.expect("the indexes"));
    }
    log.write(numbered(1)).await.expect("the log goes on");
}

/// The log of a graph is beside the databases of single components, and no
/// inventory takes it for one of them.
#[tokio::test]
async fn the_log_is_beside_the_databases_of_components() {
    let root = TempDir::new().expect("a folder");
    let store = store(root.path(), false);
    let long = "g".repeat(300);
    for graph in [GRAPH, &long] {
        let log = store.open_log(graph).await.expect("the log opens");
        log.write(numbered(1)).await.expect("a write");
        let bundle = store.create_indexes(graph, &component(1)).await;
        bundle.expect("the indexes of a memory graph");
        drop(log);
        let log = store.open_log(graph).await.expect("the log opens");
        assert_eq!(number_in(&*log).await, 1);
    }
    match store.inventory().await.expect("the inventory") {
        StoreInventory::Listed { owners, unmapped } => {
            assert_eq!((owners.len(), unmapped), (2, Vec::new()));
        }
        StoreInventory::Unlisted => panic!("RocksDB lists its owners"),
    }
    let refused = store.open_log("not an id").await.err();
    assert!(
        matches!(refused, Some(GraphLogError::Store(_))),
        "{refused:?}"
    );
}

/// The next opening after a failure has the writes before it and goes on.
async fn goes_on_from_one(root: &Path, log: RocksDbGraphLog) {
    for number in [2, 3] {
        let next = log.write(numbered(number)).await;
        assert!(
            matches!(&next, Err(GraphLogError::Closed(why)) if !why.is_empty()),
            "{next:?}"
        );
    }
    assert_eq!(log.stored(1).await.expect("the store has it"), 1);
    log.close().await.expect("the log closes");
    drop(log);
    let log = open(root).await;
    assert_eq!((log.stored_through(), number_in(&*log).await), (1, 1));
    log.write(numbered(2)).await.expect("the log goes on");
}

/// Another transaction holds a key of the write, so RocksDB refuses a change of it.
#[tokio::test]
async fn a_write_that_rocksdb_refuses_is_not_applied() {
    let root = TempDir::new().expect("a folder");
    let log = open_database(root.path());
    log.write(numbered(1)).await.expect("a write");
    assert_eq!(log.stored(1).await.expect("the store has it"), 1);

    let other = log.database.db.transaction();
    other.put(LAST_WRITE, b"held").expect("a lock");
    let error = log.write(numbered(2)).await.expect_err("a failure");
    assert!(matches!(error, GraphLogError::NotApplied(_)), "{error:?}");
    drop(other);
    assert_eq!(log.database.applied(), 1);
    goes_on_from_one(root.path(), log).await;
}

/// A commit that fails: the time of its transaction is over.
#[tokio::test]
async fn a_commit_that_fails_is_unknown() {
    let root = TempDir::new().expect("a folder");
    let log = open_database(root.path());
    log.write(numbered(1)).await.expect("a write");
    assert_eq!(log.stored(1).await.expect("the store has it"), 1);

    let mut options = TransactionOptions::default();
    options.set_expiration(1);
    let db = &log.database.db;
    let expired = db.transaction_opt(&WriteOptions::default(), &options);
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_millis(3) {
        std::hint::spin_loop();
    }
    let committed = log.database.commit(expired, 2, numbered(2).changes);
    let error = committed.expect_err("a failure");
    assert!(matches!(error, GraphLogError::Unknown(_)), "{error:?}");
    goes_on_from_one(root.path(), log).await;
}

/// The caller of a write is gone after one poll. The write is whole or not there,
/// and after `close` the log can be opened at once.
#[tokio::test]
async fn a_write_that_is_cut_is_whole() {
    let root = TempDir::new().expect("a folder");
    let mut number = 0;
    for round in 0..60 {
        let log = open(root.path()).await;
        assert_eq!(log.stored_through(), number);
        let cut = |number| {
            let mut write = Box::pin(log.write(numbered(number)));
            let waker = futures::task::noop_waker();
            let mut context = std::task::Context::from_waker(&waker);
            let _ = write.as_mut().poll(&mut context);
        };
        cut(number + 1);
        let seen = number_in(&*log).await;
        match log.write(numbered(number + 1)).await {
            Ok(()) => assert_eq!(seen, number),
            Err(GraphLogError::OutOfOrder { given, next }) => {
                assert_eq!((given, next, seen), (number + 1, number + 2, given));
            }
            Err(error) => panic!("the write is given again: {error:?}"),
        }
        number += 1;
        assert_eq!(number_in(&*log).await, number);

        cut(number + 1);
        if round % 2 == 0 {
            // It waits for the write that was cut.
            let through = log.stored(number + 1).await.expect("the cut write");
            assert_eq!(through, number + 1);
        }
        log.close().await.expect("the log closes");
        drop(log);
        number = open(root.path()).await.stored_through();
    }
}

const CHILD: &str = "DRASI_GRAPH_LOG_CHILD";

/// Runs this test program again for one test, as another process.
fn child(root: &Path, test: &str, does: &str) -> std::process::Output {
    let program = std::env::current_exe().expect("this program");
    let mut command = std::process::Command::new(program);
    command.args(["--exact", &format!("graph_log::tests::{test}")]);
    command.env(CHILD, does).env("DRASI_GRAPH_LOG_ROOT", root);
    command.output().expect("another process")
}

/// One owner over all processes, and a process that ends in the middle: the writes
/// that it applied are there, with no sync.
#[tokio::test]
async fn another_process_has_a_log_of_its_own() {
    if let Ok(does) = std::env::var(CHILD) {
        let root = std::env::var("DRASI_GRAPH_LOG_ROOT").expect("the folder");
        let opened = store(Path::new(&root), false).open_log(GRAPH).await;
        if does == "is-refused" {
            let refused = opened.err();
            assert!(
                matches!(&refused, Some(GraphLogError::AlreadyOpen(id)) if id == GRAPH),
                "{refused:?}"
            );
            return;
        }
        let log = opened.expect("the log opens");
        for number in 2..=20 {
            log.write(numbered(number)).await.expect("a write");
        }
        assert_eq!(log.stored_through(), 1);
        std::process::abort();
    }

    let test = "another_process_has_a_log_of_its_own";
    let root = TempDir::new().expect("a folder");
    let log = open(root.path()).await;
    log.write(numbered(1)).await.expect("a write");
    let refused = store(root.path(), false).open_log(GRAPH).await.err();
    assert!(
        matches!(&refused, Some(GraphLogError::AlreadyOpen(id)) if id == GRAPH),
        "{refused:?}"
    );
    // The same database under another path.
    let other_path = root.path().join(".").join("..");
    let other_path = other_path.join(root.path().file_name().expect("a name"));
    let refused = store(&other_path, false).open_log(GRAPH).await.err();
    assert!(
        matches!(&refused, Some(GraphLogError::AlreadyOpen(id)) if id == GRAPH),
        "{refused:?}"
    );
    let refused = child(root.path(), test, "is-refused");
    assert!(refused.status.success(), "{refused:?}");
    drop(log);

    let ended = child(root.path(), test, "ends-in-the-middle");
    assert!(!ended.status.success(), "{ended:?}");
    let log = open(root.path()).await;
    assert_eq!((log.stored_through(), number_in(&*log).await), (20, 20));
}

/// Prints how long 10,000 writes of one small value take. It judges nothing.
#[tokio::test]
#[ignore = "prints times for a person"]
#[allow(clippy::print_stdout, reason = "the times are its result")]
async fn speed_of_ten_thousand_writes() {
    const WRITES: u64 = 10_000;
    let write = |number: u64| {
        let key = (number % 100).to_be_bytes();
        plain(number, vec![put(&LogPart::Flow, &key, &[7; 100])])
    };
    for sync_writes in [false, true] {
        let root = TempDir::new().expect("a folder");
        let log = store(root.path(), sync_writes).open_log(GRAPH).await;
        let log = log.expect("the log opens");
        let begun = Instant::now();
        for number in 1..=WRITES {
            log.write(write(number)).await.expect("a write");
        }
        let written = begun.elapsed();
        log.stored(WRITES).await.expect("the last write");
        let stored = begun.elapsed();
        println!("syncWrites {sync_writes}: applied {written:?}, stored {stored:?}");
    }

    // One task syncs again and again while the writes go on.
    let root = TempDir::new().expect("a folder");
    let log = open(root.path()).await;
    let begun = Instant::now();
    let syncs = async {
        let (mut syncs, mut stored) = (0, 0);
        while stored < WRITES {
            match log.stored(stored + 1).await {
                Ok(through) => (syncs, stored) = (syncs + 1, through),
                Err(GraphLogError::NotWritten(_)) => tokio::task::yield_now().await,
                Err(error) => panic!("{error:?}"),
            }
        }
        syncs
    };
    let writes = async {
        for number in 1..=WRITES {
            log.write(write(number)).await.expect("a write");
        }
        begun.elapsed()
    };
    let (syncs, written) = tokio::join!(syncs, writes);
    let stored = begun.elapsed();
    println!("syncs beside the writes: applied {written:?}, stored {stored:?}, {syncs} syncs");
}
