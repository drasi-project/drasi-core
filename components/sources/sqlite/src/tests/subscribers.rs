// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Several subscribers of one coordinated journal source, driven through
//! the source's coordinator: late snapshots, catch-up from each subscriber's
//! own journal position, retirement that no stopped subscriber holds back,
//! and scope checks.

use crate::*;
use crate::{
    config::Mode,
    coordinator::Coordinator,
    tests::engine::{Owner, SOURCE_ID},
};
use bytes::Bytes;
use drasi_plugin_sdk::contracts::{
    runtime::workers::WorkerCleanupError, BootstrapPreparation, BootstrapState, BootstrapWatermark,
    ChangeEnvelope, ComponentId, SourceCatchUp, SourceProgressKey, SourceProgressProvider,
    SourceProgressSnapshot, SourceProgressUpdates, SourceProgressView, SourceTransactionCodec,
};
use drasi_plugin_sdk::types::{
    interface::{SourceCheckpoint, StorageDurability},
    models::ElementValue,
};
use drasi_plugin_sdk::{
    testing::{contexts, create_request},
    wire::Scope,
    DurableBootstrapProvider, PluginComponent, PluginSource, SourceBootstrapLiveProgress,
};
use drasi_sqlite_common::capture::journal;
use futures::StreamExt;
use serde_json::json;
use std::{path::Path, sync::Mutex, time::Duration};
use tokio::{sync::watch, time::timeout};
use uuid::Uuid;

const GRAPH: &str = "sqlite-subscribers";
const FIRST: &str = "7a54c1ad-7f0d-59ba-a837-06ff6f0edf87";
const SECOND: &str = "5d09205b-7a42-5d47-945b-8b3a29daf0bc";

/// Subscriber-owned bootstrap state kept in memory.
#[derive(Default)]
struct State(Mutex<Option<Bytes>>);

#[async_trait::async_trait]
impl BootstrapState for State {
    fn durability(&self) -> StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }
    async fn read(&self) -> Result<Option<Bytes>> {
        Ok(self.0.lock().expect("state").clone())
    }
    async fn write(&self, state: Bytes) -> Result<()> {
        *self.0.lock().expect("state") = Some(state);
        Ok(())
    }
}

/// The source's port view, set by the test as the graph would set it from
/// its active subscribers' saved positions.
struct PortView {
    id: ComponentId,
    state: watch::Sender<Arc<SourceProgressSnapshot>>,
}

impl SourceProgressProvider for PortView {
    fn graph_id(&self) -> &str {
        GRAPH
    }
    fn component_id(&self) -> &ComponentId {
        &self.id
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(self.state.borrow().clone())
    }
    fn subscribe(&self) -> Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.state.subscribe()))
    }
}

impl PortView {
    fn new() -> (Arc<Self>, SourceProgressView) {
        let view = Arc::new(Self {
            id: id(SOURCE_ID),
            state: watch::channel(Arc::new(recovered())).0,
        });
        (view.clone(), SourceProgressView::new(view))
    }

    /// The oldest position the active subscribers saved, after the first
    /// snapshot completed.
    fn confirm(&self, epoch: Uuid, sequence: u64) -> Result<()> {
        let mut snapshot = recovered();
        snapshot.bootstrap_complete = true;
        snapshot
            .checkpoints
            .insert(key(), checkpoint(epoch, sequence)?);
        self.state.send_replace(Arc::new(snapshot));
        Ok(())
    }

    /// Every subscriber stopped, the oldest of them at `sequence`: nobody
    /// holds the journal's history.
    fn unheld(&self, epoch: Uuid, sequence: u64) -> Result<()> {
        let mut snapshot = recovered();
        snapshot.bootstrap_complete = true;
        snapshot.history_unheld = true;
        snapshot
            .checkpoints
            .insert(key(), checkpoint(epoch, sequence)?);
        self.state.send_replace(Arc::new(snapshot));
        Ok(())
    }
}

fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("fixture id")
}

fn key() -> SourceProgressKey {
    SourceProgressKey::Source(id(SOURCE_ID))
}

fn checkpoint(epoch: Uuid, sequence: u64) -> Result<SourceCheckpoint> {
    Ok(SourceCheckpoint::new(
        sequence,
        Some(journal::identity(epoch, sequence)?),
    ))
}

fn recovered() -> SourceProgressSnapshot {
    SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        persistent: true,
        ..Default::default()
    }
}

/// A subscriber's own progress: new, or saved at `(epoch, sequence)` after
/// its snapshot.
fn subscriber(query: &str, saved: Option<(Uuid, u64)>) -> Result<SourceProgressView> {
    let mut snapshot = recovered();
    if let Some((epoch, sequence)) = saved {
        snapshot.bootstrap_complete = true;
        snapshot
            .checkpoints
            .insert(key(), checkpoint(epoch, sequence)?);
    }
    Ok(Owner::view(GRAPH, id(query), snapshot))
}

fn request(path: &Path, shutdown_timeout_ms: u64) -> CreateRequest {
    let mut request = create_request(
        &SqliteReplayTransactionsFactory,
        &id(SOURCE_ID),
        json!({
            "stream": "changes",
            "path": path,
            "coordinatedSnapshot": true,
            "maxJournalTransactions": 4,
            "maxTransactionChanges": 8,
            "pageSize": 8,
            "maxTransactionBytes": 65536,
            "maxTransactionDurationMs": 2000,
            "maxSqlBytes": 65536,
            "commandCapacity": 4,
            "outputCapacity": 1,
            "shutdownTimeoutMs": shutdown_timeout_ms,
        }),
    );
    request.scope = Some(Scope {
        instance_id: "instance".into(),
        graph_id: GRAPH.into(),
        generation: 1,
    });
    request
}

fn coordinator(request: &CreateRequest, port: &SourceProgressView) -> Result<Coordinator> {
    Coordinator::new(
        request,
        parse(Mode::Replay, request)?,
        SourceBootstrapProgress::Single(port.clone()),
    )
}

/// The coordinated source, constructed and initialized: its subscribers'
/// providers serve only while it exists.
async fn create(
    coordinator: &Coordinator,
    request: &CreateRequest,
    port: &SourceProgressView,
) -> Result<SqliteSource> {
    let mut source = coordinator.source(
        request,
        ControlSender::default(),
        SourceBootstrapLiveProgress::Single(port.clone()),
    )?;
    source.initialize(&contexts::initialize()).await?;
    Ok(source)
}

async fn start(source: &mut SqliteSource) -> Result<()> {
    source.start(&mut contexts::start()).await?;
    Ok(())
}

async fn stop(source: &mut SqliteSource) -> Result<()> {
    source
        .stop(&contexts::stop(
            drasi_plugin_sdk::lifecycle::StopMode::Drain,
        ))
        .await?;
    Ok(())
}

/// The journal sequence of a transaction envelope, live or caught up.
fn sequence(envelope: &ChangeEnvelope) -> Result<u64> {
    let limits = drasi_plugin_sdk::contracts::SourceTransactionLimits {
        max_changes: std::num::NonZeroUsize::new(8).expect("limit"),
        max_bytes: std::num::NonZeroUsize::new(65536).expect("limit"),
        max_duration_ms: std::num::NonZeroU64::new(2000).expect("deadline"),
    };
    let transaction = SourceTransactionCodec::decode(envelope, limits)?;
    Ok(journal::position_of(transaction.position())?.1)
}

/// The next live transaction's journal sequence.
async fn live(source: &mut SqliteSource) -> Result<u64> {
    let output = timeout(Duration::from_secs(3), source.next())
        .await??
        .context("source ended")?;
    sequence(&output.envelope)
}

/// A subscriber's snapshot: its rows and its handover.
async fn snapshot(
    coordinator: &Coordinator,
    query: &str,
    progress: SourceProgressView,
    state: &State,
) -> Result<(Vec<ChangeEnvelope>, BootstrapWatermark)> {
    let provider = coordinator.open(&id(query), progress, None)?;
    let result = async {
        anyhow::ensure!(
            provider.prepare(Some(state)).await? == BootstrapPreparation::Ready,
            "a new subscriber's snapshot is prepared"
        );
        let read = provider.snapshot(Some(state)).await?;
        let rows = read.changes.collect::<Vec<_>>().await;
        let rows = rows.into_iter().collect::<Result<Vec<_>>>()?;
        let mut watermarks = provider.complete_snapshot().await?;
        if let Some(completed) = provider.completion_state()? {
            state.write(completed).await?;
        }
        anyhow::ensure!(watermarks.len() == 1, "one handover");
        Ok((rows, watermarks.remove(0)))
    }
    .await;
    provider.stop().await?;
    result
}

/// The journal position a handover names.
fn handover(watermark: &BootstrapWatermark) -> Result<(Uuid, u64)> {
    let (epoch, sequence) =
        journal::position_of(watermark.position.as_deref().context("handover position")?)?;
    anyhow::ensure!(sequence == watermark.sequence, "handover numbering");
    Ok((epoch, sequence))
}

/// A returning subscriber's catch-up after `(epoch, after)`: the journal
/// sequences it received and its handover, or `None` when the journal no
/// longer retains every change after its position.
async fn catch_up(
    coordinator: &Coordinator,
    query: &str,
    state: &State,
    epoch: Uuid,
    after: u64,
) -> Result<Option<(Vec<u64>, u64)>> {
    let provider = open_catch_up(coordinator, query, epoch, after)?;
    let result = read_catch_up(provider.as_ref(), state).await;
    provider.stop().await?;
    result
}

fn open_catch_up(
    coordinator: &Coordinator,
    query: &str,
    epoch: Uuid,
    after: u64,
) -> Result<Arc<dyn DurableBootstrapProvider>> {
    let saved = checkpoint(epoch, after)?;
    coordinator.open_catch_up(
        &id(query),
        subscriber(query, Some((epoch, after)))?,
        None,
        &SourceCatchUp::new(id(SOURCE_ID), &saved),
    )
}

async fn read_catch_up(
    provider: &dyn DurableBootstrapProvider,
    state: &State,
) -> Result<Option<(Vec<u64>, u64)>> {
    let before = state.read().await?;
    match provider.prepare(Some(state)).await? {
        BootstrapPreparation::Ready => {}
        BootstrapPreparation::ResetRequired => return Ok(None),
        other => anyhow::bail!("unexpected catch-up preparation {other:?}"),
    }
    let read = provider.snapshot(Some(state)).await?;
    let records = read.changes.collect::<Vec<_>>().await;
    let sequences = records
        .iter()
        .map(|record| {
            sequence(
                record
                    .as_ref()
                    .map_err(|error| anyhow::anyhow!("{error:#}"))?,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let watermarks = provider.complete_snapshot().await?;
    anyhow::ensure!(watermarks.len() == 1, "one handover");
    anyhow::ensure!(
        provider.completion_state()? == before,
        "a catch-up leaves the subscriber's snapshot state unchanged"
    );
    Ok(Some((sequences, handover(&watermarks[0])?.1)))
}

/// Rows of a snapshot as `(id, value)`.
fn rows(changes: &[ChangeEnvelope]) -> Result<Vec<(i64, String)>> {
    let mut rows = Vec::new();
    for change in changes {
        for change in GraphChangeCodec::decode_changes(change)? {
            let drasi_plugin_sdk::types::models::SourceChange::Insert { element } = change else {
                anyhow::bail!("a snapshot holds only inserts");
            };
            let properties = element.properties();
            let id = match properties.get("id") {
                Some(ElementValue::Integer(id)) => *id,
                other => anyhow::bail!("row id {other:?}"),
            };
            let value = match properties.get("value") {
                Some(ElementValue::String(value)) => value.to_string(),
                other => anyhow::bail!("row value {other:?}"),
            };
            rows.push((id, value));
        }
    }
    rows.sort();
    Ok(rows)
}

fn seed(path: &Path) -> Result<()> {
    rusqlite::Connection::open(path)?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);
         INSERT INTO items VALUES(1,'a'),(2,'b');",
    )?;
    Ok(())
}

macro_rules! both_runtimes {
    ($scenario:ident: $current:ident, $multi:ident) => {
        #[tokio::test(flavor = "current_thread")]
        async fn $current() -> Result<()> {
            $scenario().await
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $multi() -> Result<()> {
            $scenario().await
        }
    };
}

#[tokio::test(flavor = "current_thread")]
async fn paired_providers_refuse_a_foreign_query_or_graph_scope() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    let request = request(&path, 5000);
    let (_port, view) = PortView::new();
    let foreign = Owner::view("wrong", id(SOURCE_ID), recovered());
    assert!(
        coordinator(&request, &foreign).is_err(),
        "a port view of another graph must be refused"
    );
    let coordinator = coordinator(&request, &view)?;
    assert!(!path.exists(), "construction must not touch SQLite");
    let outsider = Owner::view("wrong", id(SECOND), recovered());
    assert!(
        coordinator.open(&id(SECOND), outsider, None).is_err(),
        "a subscriber of another graph must be refused"
    );
    let mismatched = subscriber(FIRST, None)?;
    assert!(
        coordinator.open(&id(SECOND), mismatched, None).is_err(),
        "a subscriber must bring its own progress"
    );
    let saved = checkpoint(Uuid::new_v4(), 1)?;
    for provider in [
        coordinator.open(&id(FIRST), subscriber(FIRST, None)?, None)?,
        coordinator.open_catch_up(
            &id(FIRST),
            subscriber(FIRST, None)?,
            None,
            &SourceCatchUp::new(id(SOURCE_ID), &saved),
        )?,
    ] {
        provider.validate_subscriber_scope("instance", GRAPH, &id(FIRST))?;
        assert!(provider
            .validate_subscriber_scope("instance", "wrong", &id(FIRST))
            .is_err());
        assert!(provider
            .validate_subscriber_scope("other", GRAPH, &id(FIRST))
            .is_err());
        assert!(provider
            .validate_subscriber_scope("instance", GRAPH, &id(SECOND))
            .is_err());
    }
    assert!(!path.exists(), "binding must not touch SQLite");
    Ok(())
}

/// The first subscriber's snapshot creates the journal; a later one, taken
/// while the source runs, reads the rows at the journal head on the source's
/// own connection, and the live replay sends nothing twice.
async fn late_subscriber_snapshot() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    seed(&path)?;
    let request = request(&path, 5000);
    let (port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let mut source = create(&coordinator, &request, &view).await?;
    let first = State::default();
    let (changes, watermark) =
        snapshot(&coordinator, FIRST, subscriber(FIRST, None)?, &first).await?;
    let (epoch, position) = handover(&watermark)?;
    assert_eq!(position, 0, "the first snapshot starts the journal");
    assert_eq!(rows(&changes)?, [(1, "a".into()), (2, "b".into())]);
    port.confirm(epoch, 0)?;
    start(&mut source).await?;
    let result = async {
        let handle = source.handle();
        handle.execute("INSERT INTO items VALUES(3,'c')").await?;
        assert_eq!(live(&mut source).await?, 1);
        handle
            .execute("UPDATE items SET value='a2' WHERE id=1")
            .await?;
        assert_eq!(live(&mut source).await?, 2);
        let second = State::default();
        let (changes, watermark) =
            snapshot(&coordinator, SECOND, subscriber(SECOND, None)?, &second).await?;
        assert_eq!(handover(&watermark)?, (epoch, 2));
        assert_eq!(
            rows(&changes)?,
            [(1, "a2".into()), (2, "b".into()), (3, "c".into())]
        );
        handle.execute("DELETE FROM items WHERE id=2").await?;
        assert_eq!(live(&mut source).await?, 3, "no repeat, no gap");
        // A subscriber that brings a completed snapshot is not snapshotted
        // again: it catches up instead.
        let provider = coordinator.open(&id(SECOND), subscriber(SECOND, None)?, None)?;
        assert!(provider.prepare(Some(&second)).await.is_err());
        provider.stop().await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    // While the source is stopped, a snapshot reads the file at the head.
    let third = State::default();
    let (changes, watermark) =
        snapshot(&coordinator, SECOND, subscriber(SECOND, None)?, &third).await?;
    assert_eq!(handover(&watermark)?, (epoch, 3));
    assert_eq!(rows(&changes)?, [(1, "a2".into()), (3, "c".into())]);
    PluginSourceBootstrapCoordinator::stop(&coordinator).await
}

both_runtimes!(late_subscriber_snapshot:
    a_late_subscriber_snapshots_at_the_journal_head_while_the_source_runs_current_thread,
    a_late_subscriber_snapshots_at_the_journal_head_while_the_source_runs_multi_thread);

/// Each returning subscriber catches up from its own position, through the
/// running
/// source's read lane even while its live output waits, and directly from
/// the file while it is stopped. The live replay never moves.
async fn catch_up_from_own_positions() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    seed(&path)?;
    let request = request(&path, 5000);
    let (port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let mut source = create(&coordinator, &request, &view).await?;
    let (first, second) = (State::default(), State::default());
    let (_, watermark) = snapshot(&coordinator, FIRST, subscriber(FIRST, None)?, &first).await?;
    let (epoch, _) = handover(&watermark)?;
    snapshot(&coordinator, SECOND, subscriber(SECOND, None)?, &second).await?;
    port.confirm(epoch, 0)?;
    start(&mut source).await?;
    let result = async {
        let handle = source.handle();
        for value in 3..=5 {
            handle
                .execute(format!("INSERT INTO items VALUES({value},'v')"))
                .await?;
            assert_eq!(live(&mut source).await?, value - 2);
        }
        assert_eq!(
            catch_up(&coordinator, FIRST, &first, epoch, 1).await?,
            Some((vec![2, 3], 3))
        );
        assert_eq!(
            catch_up(&coordinator, SECOND, &second, epoch, 3).await?,
            Some((vec![], 3))
        );
        // SECOND confirmed 1, so the bounded journal keeps accepting writes.
        port.confirm(epoch, 1)?;
        // The output channel holds one change and the worker holds the
        // next: the live output waits, but a catch-up does not.
        handle.execute("INSERT INTO items VALUES(6,'v')").await?;
        handle.execute("INSERT INTO items VALUES(7,'v')").await?;
        assert_eq!(
            timeout(
                Duration::from_secs(3),
                catch_up(&coordinator, FIRST, &first, epoch, 2)
            )
            .await??,
            Some((vec![3, 4, 5], 5))
        );
        assert_eq!(live(&mut source).await?, 4);
        assert_eq!(live(&mut source).await?, 5);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    // Stopped: the catch-up holds the file, and the source starts once it ends.
    let provider = open_catch_up(&coordinator, SECOND, epoch, 4)?;
    assert_eq!(
        provider.prepare(Some(&second)).await?,
        BootstrapPreparation::Ready
    );
    {
        let mut context = contexts::start();
        let started = source.start(&mut context);
        tokio::pin!(started);
        assert!(
            timeout(Duration::from_millis(100), &mut started)
                .await
                .is_err(),
            "the source waits while a subscriber reads the file"
        );
        let read = provider.snapshot(Some(&second)).await?;
        let records = read.changes.collect::<Vec<_>>().await;
        assert_eq!(records.len(), 1);
        assert_eq!(
            sequence(records[0].as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?)?,
            5
        );
        timeout(Duration::from_secs(3), &mut started).await??;
    }
    provider.stop().await?;
    stop(&mut source).await?;
    PluginSourceBootstrapCoordinator::stop(&coordinator).await
}

both_runtimes!(catch_up_from_own_positions:
    subscribers_catch_up_from_their_own_journal_positions_current_thread,
    subscribers_catch_up_from_their_own_journal_positions_multi_thread);

/// A stopped subscriber holds no history, so the bounded journal keeps
/// accepting writes; its return past the retired records is refused for it
/// alone; a catch-up holds only the records it reads, and only while it
/// reads; and a source whose view is behind the retired records still
/// starts.
async fn stopped_subscriber_holds_nothing() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    seed(&path)?;
    let request = request(&path, 5000);
    let (port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let mut source = create(&coordinator, &request, &view).await?;
    let (first, second) = (State::default(), State::default());
    let (_, watermark) = snapshot(&coordinator, FIRST, subscriber(FIRST, None)?, &first).await?;
    let (epoch, _) = handover(&watermark)?;
    snapshot(&coordinator, SECOND, subscriber(SECOND, None)?, &second).await?;
    port.confirm(epoch, 0)?;
    start(&mut source).await?;
    let result = async {
        let handle = source.handle();
        // FIRST stopped at 0. Only SECOND is active and confirms each change,
        // so twice the journal's bound of four transactions is accepted.
        for value in 1..=8u64 {
            handle
                .execute(format!("INSERT INTO items VALUES({},'v')", value + 2))
                .await?;
            assert_eq!(live(&mut source).await?, value);
            port.confirm(epoch, value)?;
        }
        assert_eq!(
            catch_up(&coordinator, FIRST, &first, epoch, 0).await?,
            None,
            "history the stopped subscriber missed is gone"
        );
        assert_eq!(
            catch_up(&coordinator, FIRST, &first, Uuid::new_v4(), 8).await?,
            None,
            "a position in another journal is not retained"
        );
        // A catch-up holds what it reads, even as the view moves past it.
        handle.execute("INSERT INTO items VALUES(11,'v')").await?;
        assert_eq!(live(&mut source).await?, 9);
        let provider = open_catch_up(&coordinator, FIRST, epoch, 8)?;
        assert_eq!(
            provider.prepare(Some(&first)).await?,
            BootstrapPreparation::Ready
        );
        handle.execute("INSERT INTO items VALUES(12,'v')").await?;
        assert_eq!(live(&mut source).await?, 10);
        port.confirm(epoch, 10)?;
        handle.execute("INSERT INTO items VALUES(13,'v')").await?;
        assert_eq!(live(&mut source).await?, 11);
        let read = provider.snapshot(Some(&first)).await?;
        let records = read.changes.collect::<Vec<_>>().await;
        assert_eq!(records.len(), 1, "the catch-up reads through its head");
        assert_eq!(
            sequence(records[0].as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?)?,
            9
        );
        provider.stop().await?;
        handle.execute("INSERT INTO items VALUES(14,'v')").await?;
        assert_eq!(live(&mut source).await?, 12);
        assert_eq!(
            catch_up(&coordinator, FIRST, &first, epoch, 8).await?,
            None,
            "the released hold retains nothing"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    // A new process whose view is behind the retired records: the source
    // starts from what is retained; the subscriber behind it resets alone.
    port.confirm(epoch, 1)?;
    start(&mut source).await?;
    let result = async {
        assert_eq!(live(&mut source).await?, 11);
        assert_eq!(live(&mut source).await?, 12);
        source
            .handle()
            .execute("INSERT INTO items VALUES(15,'v')")
            .await?;
        assert_eq!(live(&mut source).await?, 13);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    PluginSourceBootstrapCoordinator::stop(&coordinator).await
}

both_runtimes!(stopped_subscriber_holds_nothing:
    a_stopped_subscriber_holds_no_journal_history_current_thread,
    a_stopped_subscriber_holds_no_journal_history_multi_thread);

/// While a subscriber runs and holds the journal's history, a full journal
/// refuses writes. Once every subscriber is stopped, the journal keeps
/// history only up to its limit: a full journal retires its oldest records
/// instead of failing a write, and `stoppedHistoryLimitBytes` retires the
/// oldest beyond it. The retired position records the loss: a subscriber
/// that returns behind it resets, one within it catches up, and a source
/// started again resumes after it.
async fn stopped_subscribers_keep_history_only_to_the_limit() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    seed(&path)?;
    let request = request(&path, 5000);
    let (port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let mut source = create(&coordinator, &request, &view).await?;
    let first = State::default();
    let (_, watermark) = snapshot(&coordinator, FIRST, subscriber(FIRST, None)?, &first).await?;
    let (epoch, _) = handover(&watermark)?;
    port.confirm(epoch, 0)?;
    start(&mut source).await?;
    let result = async {
        let handle = source.handle();
        for value in 1..=4u64 {
            handle
                .execute(format!("INSERT INTO items VALUES({},'v')", value + 2))
                .await?;
            assert_eq!(live(&mut source).await?, value);
        }
        let full = handle.execute("INSERT INTO items VALUES(7,'v')").await;
        assert!(
            full.is_err(),
            "a running subscriber holds the full journal: {full:?}"
        );
        port.unheld(epoch, 0)?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        for value in 5..=8u64 {
            handle
                .execute(format!("INSERT INTO items VALUES({},'v')", value + 2))
                .await?;
            assert_eq!(live(&mut source).await?, value);
        }
        assert_eq!(
            catch_up(&coordinator, FIRST, &first, epoch, 0).await?,
            None,
            "history before the retained records is gone"
        );
        assert_eq!(
            catch_up(&coordinator, FIRST, &first, epoch, 4).await?,
            Some((vec![5, 6, 7, 8], 8)),
            "the newest history is kept"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    // The view is still behind the released records: the source starts after
    // them, and nothing before them is sent again.
    start(&mut source).await?;
    let result = async {
        assert_eq!(live(&mut source).await?, 5);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    PluginSourceBootstrapCoordinator::stop(&coordinator).await
}

both_runtimes!(stopped_subscribers_keep_history_only_to_the_limit:
    every_subscriber_stopped_the_journal_keeps_history_only_to_its_limit_current_thread,
    every_subscriber_stopped_the_journal_keeps_history_only_to_its_limit_multi_thread);

/// `stoppedHistoryLimitBytes` retires history beyond it while every
/// subscriber is stopped, even when the journal is not full.
async fn stopped_history_byte_limit() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    seed(&path)?;
    let mut request = request(&path, 5000);
    request.configuration["stoppedHistoryLimitBytes"] = json!(0);
    let (port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let mut source = create(&coordinator, &request, &view).await?;
    let first = State::default();
    let (_, watermark) = snapshot(&coordinator, FIRST, subscriber(FIRST, None)?, &first).await?;
    let (epoch, _) = handover(&watermark)?;
    port.confirm(epoch, 0)?;
    start(&mut source).await?;
    let result = async {
        let handle = source.handle();
        for value in 1..=2u64 {
            handle
                .execute(format!("INSERT INTO items VALUES({},'v')", value + 2))
                .await?;
            assert_eq!(live(&mut source).await?, value);
        }
        assert!(
            catch_up(&coordinator, FIRST, &first, epoch, 0)
                .await?
                .is_some(),
            "a running subscriber's history is kept"
        );
        port.unheld(epoch, 0)?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while catch_up(&coordinator, FIRST, &first, epoch, 0)
                .await?
                .is_some()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("the stopped subscribers' history was not released")??;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    PluginSourceBootstrapCoordinator::stop(&coordinator).await
}

both_runtimes!(stopped_history_byte_limit:
    every_subscriber_stopped_a_byte_limit_retires_older_history_current_thread,
    every_subscriber_stopped_a_byte_limit_retires_older_history_multi_thread);

/// A large catch-up is read in bounded pages between the worker's other
/// work: while one subscriber's catch-up of 100 transactions is open, and
/// even while its reader is idle mid-page, the live stream keeps delivering
/// new transactions to everyone else.
async fn live_stream_flows_during_a_large_catch_up() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    seed(&path)?;
    let mut request = request(&path, 5000);
    request.configuration["maxJournalTransactions"] = json!(256);
    let (port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let mut source = create(&coordinator, &request, &view).await?;
    let first = State::default();
    let (_, watermark) = snapshot(&coordinator, FIRST, subscriber(FIRST, None)?, &first).await?;
    let (epoch, _) = handover(&watermark)?;
    // Nothing confirms past 0, so the journal keeps all 100 transactions.
    port.confirm(epoch, 0)?;
    start(&mut source).await?;
    let result = async {
        let handle = source.handle();
        for value in 1..=100u64 {
            handle
                .execute(format!("INSERT INTO items VALUES({},'v')", value + 2))
                .await?;
            assert_eq!(live(&mut source).await?, value);
        }
        let provider = open_catch_up(&coordinator, FIRST, epoch, 0)?;
        assert_eq!(
            provider.prepare(Some(&first)).await?,
            BootstrapPreparation::Ready
        );
        let read = provider.snapshot(Some(&first)).await?;
        let mut changes = read.changes;
        let mut caught_up = Vec::new();
        let mut next_live = 101u64;
        // Read the catch-up in steps that end mid-page; after each, the
        // catch-up reader idles while new transactions are committed and
        // delivered live.
        for step in [40usize, 25, 20, 15] {
            for _ in 0..step {
                let record = timeout(Duration::from_secs(3), changes.next())
                    .await?
                    .context("catch-up ended early")?
                    .map_err(|error| anyhow::anyhow!("{error:#}"))?;
                caught_up.push(sequence(&record)?);
            }
            for _ in 0..3 {
                handle
                    .execute(format!(
                        "INSERT INTO items VALUES({},'live')",
                        next_live + 2
                    ))
                    .await?;
                assert_eq!(
                    live(&mut source).await?,
                    next_live,
                    "the live stream waited for the catch-up"
                );
                next_live += 1;
            }
        }
        assert!(
            timeout(Duration::from_secs(3), changes.next())
                .await?
                .is_none(),
            "the catch-up reads through the head it began at"
        );
        drop(changes);
        assert_eq!(caught_up, (1..=100).collect::<Vec<_>>());
        assert_eq!(
            handover(&provider.complete_snapshot().await?[0])?,
            (epoch, 100)
        );
        provider.stop().await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    stop(&mut source).await?;
    result?;
    PluginSourceBootstrapCoordinator::stop(&coordinator).await
}

both_runtimes!(live_stream_flows_during_a_large_catch_up:
    the_live_stream_keeps_flowing_during_a_large_catch_up_current_thread,
    the_live_stream_keeps_flowing_during_a_large_catch_up_multi_thread);

fn cleanup_pending(error: &anyhow::Error) -> bool {
    let message = format!("{error:#}");
    message.contains("requires cleanup") || message.contains("not joined")
}

fn timed_out(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<WorkerCleanupError>(),
        Some(WorkerCleanupError::TimedOut { .. })
    )
}

/// A subscriber's snapshot blocked by an external lock, then cancelled, keeps
/// the source owner until its worker is joined, while a second subscriber's
/// provider is open.
async fn cancelled_worker_retains_the_source_owner() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    let lock = rusqlite::Connection::open(&path)?;
    lock.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'initial'); BEGIN EXCLUSIVE;",
    )?;
    let cleanup_timeout = Duration::from_millis(10);
    let request = request(&path, cleanup_timeout.as_millis() as u64);
    let (_port, view) = PortView::new();
    let coordinator = coordinator(&request, &view)?;
    let replacement = || {
        coordinator.create_source(
            &request,
            ControlSender::default(),
            SourceBootstrapLiveProgress::Single(view.clone()),
        )
    };
    let source = replacement()?;
    let other = coordinator.open(&id(SECOND), subscriber(SECOND, None)?, None)?;
    let provider = coordinator.open(&id(FIRST), subscriber(FIRST, None)?, None)?;
    let state = State::default();
    provider.prepare(Some(&state)).await?;
    {
        let mut snapshot = provider.snapshot(Some(&state)).await?;
        let mut first = snapshot.changes.next();
        // The source is refused for the unjoined snapshot worker, not only
        // for the live source that still owns the coordinator.
        timeout(Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    biased;
                    result = &mut first => anyhow::bail!(
                        "locked snapshot read unexpectedly: {:?}",
                        result.map(|result| result.map(|_| ()))
                    ),
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {}
                }
                match replacement() {
                    Ok(_) => anyhow::bail!("a second source acquired the coordinator"),
                    Err(error) if cleanup_pending(&error) => return Ok(()),
                    Err(_) => {}
                }
            }
        })
        .await??;
        assert!(
            timeout(Duration::from_millis(50), &mut first)
                .await
                .is_err(),
            "the snapshot worker must stay blocked by the external lock"
        );
    }
    drop(source);
    assert!(replacement().is_err());
    assert!(timeout(Duration::from_millis(1), provider.stop())
        .await
        .is_err());
    assert!(
        replacement().is_err(),
        "cancelled cleanup must retain the worker"
    );
    let before = tokio::time::Instant::now();
    let error = provider.stop().await.expect_err("blocked SQLite worker");
    assert!(timed_out(&error), "{error:#}");
    assert!(before.elapsed() >= cleanup_timeout);
    let error = match replacement() {
        Ok(_) => anyhow::bail!("timed-out cleanup must retain the actual worker"),
        Err(error) => error,
    };
    assert!(cleanup_pending(&error), "{error:#}");
    lock.execute_batch("ROLLBACK")?;
    drop(lock);
    timeout(Duration::from_secs(3), async {
        loop {
            match provider.stop().await {
                Ok(()) => return Ok(()),
                Err(error) if timed_out(&error) => {}
                Err(error) => return Err(error),
            }
        }
    })
    .await??;
    other.stop().await?;
    drop(replacement()?);
    Ok(())
}

both_runtimes!(cancelled_worker_retains_the_source_owner:
    a_late_subscribers_cancelled_snapshot_retains_the_source_owner_current_thread,
    a_late_subscribers_cancelled_snapshot_retains_the_source_owner_multi_thread);

/// Orphan pruning: a live journal source reaches the journal its database
/// file keeps for a removed source, and erases it as that source's erasing
/// disposal would; its own journal and user tables are never listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_journal_of_a_removed_source_is_listed_and_erased_through_a_live_one() -> Result<()> {
    use drasi_plugin_sdk::contracts::{OwnedStateEntry, OwnedStateQuery};
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("journal.db");
    let binding = serde_json::to_string(&(
        "coordinated-v1",
        serde_json::to_string(&(1u32, SOURCE_ID, "out", GRAPH, "query", Vec::<String>::new()))?,
    ))?;
    {
        let connection = rusqlite::Connection::open(&path)?;
        connection.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY);
             CREATE TABLE __drasi_journal_state_v1(singleton INTEGER PRIMARY KEY, binding TEXT NOT NULL);
             CREATE TABLE __drasi_journal_outbox_v1(sequence INTEGER PRIMARY KEY);
             CREATE TABLE __drasi_journal_bootstrap_v1(singleton INTEGER PRIMARY KEY);",
        )?;
        connection.execute(
            "INSERT INTO __drasi_journal_state_v1 VALUES(1,?1)",
            [binding],
        )?;
    }
    let inventory = SqliteReplayTransactionsFactory
        .owned_state_inventory()
        .context("journal factory inventory")?;
    let owner = id(SOURCE_ID);
    // The journal's own source is live: nothing to prune.
    let own = request(&path, 1000);
    let live = OwnedStateQuery {
        live: vec![owner.clone()],
        candidates: Vec::new(),
    };
    assert!(inventory.list(&own, &live).await?.is_empty());
    // A new source on the same file, the old one removed.
    let successor = ComponentId::generate();
    let mut reach = request(&path, 1000);
    reach.id = successor.clone();
    let query = OwnedStateQuery {
        live: vec![successor],
        candidates: vec![owner.clone()],
    };
    let entries = inventory.list(&reach, &query).await?;
    assert_eq!(
        entries,
        [OwnedStateEntry {
            key: SOURCE_ID.into(),
            owner: Some(owner),
        }]
    );
    inventory.erase(&reach, &entries[0]).await?;
    inventory.erase(&reach, &entries[0]).await?;
    assert!(inventory.list(&reach, &query).await?.is_empty());
    let tables: Vec<String> = rusqlite::Connection::open(&path)?
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(tables, ["items"], "user tables are never touched");
    assert!(SqliteChangesFactory.owned_state_inventory().is_none());
    assert!(!metadata(Mode::Changes).capabilities.owned_state_inventory);
    Ok(())
}
