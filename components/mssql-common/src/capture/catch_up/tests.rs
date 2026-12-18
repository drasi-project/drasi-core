// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Catch-up from CDC history against the in-memory database.

use super::*;
use crate::capture::memory::{lsn, MemoryDatabase};
use std::time::Duration;

const SOURCE: &str = "585da1dd-2d7d-5cec-bcf7-e84ac13a88f8";
const SUBSCRIBER: &str = "18f30619-401b-516d-805d-3b849c066b31";

struct Reader(ComponentId);
impl drasi_contracts::SourceProgressProvider for Reader {
    fn graph_id(&self) -> &str {
        "graph"
    }
    fn component_id(&self) -> &ComponentId {
        &self.0
    }
    fn snapshot(&self) -> Result<Arc<drasi_contracts::SourceProgressSnapshot>> {
        Ok(Default::default())
    }
    fn subscribe(&self) -> Result<Box<dyn drasi_contracts::SourceProgressUpdates>> {
        anyhow::bail!("not subscribed")
    }
}

fn settings() -> CdcSettings {
    let mut settings = CdcSettings::new("app");
    settings.max_rows = 2;
    settings
}

fn database() -> MemoryDatabase {
    let db = MemoryDatabase::new();
    db.add_table("Items", 7);
    for n in 1..=5 {
        db.change(7, 10 + n, 1, 2, n as i64, n as i64);
    }
    db
}

async fn binding(db: &MemoryDatabase) -> [u8; 32] {
    let mut session = db.connect().await.unwrap();
    Poller::open(session.as_mut(), &settings(), SOURCE)
        .await
        .unwrap()
        .catalog
        .binding
}

fn catch_up(db: &MemoryDatabase, sequence: u64, position: Option<Cursor>) -> CatchUp {
    let db = db.clone();
    let connectors: ConnectorFactory =
        Arc::new(move |_, _| Arc::new(db.clone()) as Arc<dyn CdcConnector>);
    let source = ComponentId::try_new(SOURCE).unwrap();
    CatchUp::new(
        source.clone(),
        StreamId::try_new("items/out").unwrap(),
        settings(),
        connectors,
        crate::capture::provider::fixed_credentials(
            CdcSettings::new("app").literal_authentication(),
        ),
        SourceProgressView::new(Arc::new(Reader(ComponentId::try_new(SUBSCRIBER).unwrap()))),
        SourceCatchUp {
            source,
            sequence,
            position: position.map(|cursor| cursor.encode().unwrap().into()),
        },
    )
    .unwrap()
}

fn position(envelope: &ChangeEnvelope) -> Cursor {
    Cursor::decode(envelope.system().source_position().expect("position")).unwrap()
}

async fn step<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .expect("test step timed out")
}

/// The provider replays exactly the changes after the saved position up to
/// the head taken at its start, numbered on from the saved sequence, and
/// completes at that head. A change committed during the read is the live
/// stream's, not the catch-up's.
async fn reads_from_the_saved_position_to_the_head() {
    let db = database();
    let binding = binding(&db).await;
    let saved = Cursor::boundary(binding, lsn(12));
    let provider = catch_up(&db, 40, Some(saved));
    assert_eq!(
        step(provider.prepare(None)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let mut snapshot = step(provider.snapshot(None)).await.unwrap();
    let first = step(next_record(&mut snapshot)).await.unwrap().unwrap();
    db.change(7, 16, 1, 2, 6, 6);
    let mut records = vec![first];
    while let Some(record) = step(next_record(&mut snapshot)).await {
        records.push(record.unwrap());
    }
    let read: Vec<_> = records
        .iter()
        .map(|record| (record.system().sequence(), position(record).lsn))
        .collect();
    assert_eq!(read, [(41, lsn(13)), (42, lsn(14)), (43, lsn(15))]);
    let watermarks = step(provider.complete_snapshot()).await.unwrap();
    assert_eq!(watermarks.len(), 1);
    let watermark = &watermarks[0];
    assert_eq!(
        (
            watermark.source_id.as_ref().map(ComponentId::as_str),
            watermark.sequence
        ),
        (Some(SOURCE), 43)
    );
    assert_eq!(
        Cursor::decode(watermark.position.as_deref().unwrap()).unwrap(),
        Cursor::boundary(binding, lsn(15)),
        "the head taken at the start"
    );
    step(provider.stop()).await.unwrap();
    drop(snapshot);
    assert_eq!(db.with(|s| s.open_sessions), 0, "its own session is closed");
}

#[tokio::test]
async fn reads_from_the_saved_position_to_the_head_current_thread() {
    reads_from_the_saved_position_to_the_head().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reads_from_the_saved_position_to_the_head_multi_thread() {
    reads_from_the_saved_position_to_the_head().await
}

/// A position CDC cleanup passed, one taken under another binding, and a
/// checkpoint without a position cannot be caught up: `prepare` asks for a
/// reset, so only that subscriber resets or fails. A position still retained
/// is ready, and one at the head replays nothing.
#[tokio::test]
async fn history_that_is_gone_asks_only_that_subscriber_to_reset() {
    let db = database();
    let binding = binding(&db).await;
    db.cleanup(14);
    for (case, position) in [
        ("behind cleanup", Some(Cursor::boundary(binding, lsn(12)))),
        ("another binding", Some(Cursor::boundary([9; 32], lsn(15)))),
        ("no position", None),
    ] {
        let provider = catch_up(&db, 1, position);
        assert_eq!(
            step(provider.prepare(None)).await.unwrap(),
            BootstrapPreparation::ResetRequired,
            "{case}"
        );
        step(provider.stop()).await.unwrap();
    }
    let retained = catch_up(&db, 7, Some(Cursor::boundary(binding, lsn(15))));
    assert_eq!(
        step(retained.prepare(None)).await.unwrap(),
        BootstrapPreparation::Ready
    );
    let mut snapshot = step(retained.snapshot(None)).await.unwrap();
    assert!(step(next_record(&mut snapshot)).await.is_none());
    let watermark = step(retained.complete_snapshot()).await.unwrap();
    assert_eq!(
        watermark[0].sequence, 7,
        "nothing replayed, nothing numbered"
    );
    step(retained.stop()).await.unwrap();
    assert_eq!(db.with(|s| s.open_sessions), 0);
}

/// Stop abandons a read blocked on an unresponsive server at once and drops
/// its session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_abandons_a_blocked_read_and_drops_its_session() {
    let db = database();
    let binding = binding(&db).await;
    let provider = Arc::new(catch_up(&db, 1, Some(Cursor::boundary(binding, lsn(11)))));
    step(provider.prepare(None)).await.unwrap();
    let mut snapshot = step(provider.snapshot(None)).await.unwrap();
    db.block();
    let reading = tokio::spawn(async move {
        let next = next_record(&mut snapshot).await;
        (next.map(|record| record.is_err()), snapshot)
    });
    step(db.wait_blocked()).await;
    step(provider.stop()).await.unwrap();
    let (failed, snapshot) = step(reading).await.unwrap();
    assert_eq!(failed, Some(true), "the blocked read ends with the stop");
    drop(snapshot);
    assert_eq!(db.with(|s| (s.open_sessions, s.waiting)), (0, 0));
    db.release();
    assert!(step(provider.complete_snapshot()).await.is_err());
}
