// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::lifecycle_ctx;

use super::*;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_host_sdk::computation::{
    PluginBootstrapProxy, PluginSourceBootstrapProgress, PluginSourceBootstrapResource,
};
use futures_util::StreamExt;

fn seed(path: &Path, sql: &str) -> Result<()> {
    let connection = rusqlite::Connection::open(path.join("source.db"))?;
    connection.execute_batch(sql)?;
    Ok(())
}

/// A single-owner journal source that initializes its query from the paired
/// coordinated snapshot.
fn coordinated(path: &Path, port: u16) -> Value {
    let mut settings = config(path, port);
    settings["coordinatedSnapshot"] = json!(true);
    settings
}

struct Paired {
    source: PluginComponentProxy,
    provider: Arc<PluginBootstrapProxy>,
    coordinator: Arc<PluginSourceBootstrapResource>,
}

/// The source and its query's paired provider, both opened from the
/// coordinator of the source's own configuration and actual progress owner,
/// exactly as the graph pairs them.
async fn pair(settings: Value, owner: Arc<QuerySourceProgress>) -> Result<Paired> {
    let factory = source_factory(drasi_source_sqlite::SQLITE_REPLAY)?;
    let coordinator = factory.create_source_bootstrap(
        id(SOURCE_ID),
        settings.clone(),
        scope(),
        PluginSourceBootstrapProgress::Single(owner.clone()),
    )?;
    let mut source = factory.create_component_with_source_bootstrap(
        id(SOURCE_ID),
        settings,
        scope(),
        coordinator.clone(),
        PluginSourceBootstrapProgress::Single(owner.clone()),
    )?;
    source.initialize(&lifecycle_ctx::initialize()).await?;
    let provider = bootstrap_factory(drasi_bootstrap_sqlite::COORDINATED_BOOTSTRAP)?
        .create_paired_query_provider(
            owner.component_id().clone(),
            json!({}),
            scope(),
            owner,
            coordinator.clone(),
            None,
        )?;
    Ok(Paired {
        source,
        provider,
        coordinator,
    })
}

async fn paired(
    settings: Value,
    owner: Arc<QuerySourceProgress>,
) -> Result<(PluginComponentProxy, Arc<PluginBootstrapProxy>)> {
    let paired = pair(settings, owner).await?;
    Ok((paired.source, paired.provider))
}

/// Sees each snapshot stream the paired provider opens.
#[async_trait]
trait SnapshotObserver: Send + Sync {
    async fn opened(
        &self,
        snapshot: ComputationBootstrapSnapshot,
    ) -> Result<ComputationBootstrapSnapshot>;
}

/// Forwards every operation to the actual paired provider.
struct Observed<O> {
    inner: Arc<PluginBootstrapProxy>,
    observer: O,
}

#[async_trait]
impl<O: SnapshotObserver> ComputationBootstrapProvider for Observed<O> {
    fn validate_query_scope(&self, instance: &str, graph: &str, query: &ComponentId) -> Result<()> {
        self.inner.validate_query_scope(instance, graph, query)
    }
    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        self.inner.recovery_reader()
    }
    async fn prepare_with_state(&self, state: &dyn BootstrapState) -> Result<BootstrapPreparation> {
        self.inner.prepare_with_state(state).await
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        self.inner.has_pending_snapshot()
    }
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn snapshot_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> Result<ComputationBootstrapSnapshot> {
        let snapshot = self.inner.snapshot_with_state(state).await?;
        self.observer.opened(snapshot).await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot().await
    }
    fn completion_state(&self) -> Result<Option<Bytes>> {
        self.inner.completion_state()
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}

#[tokio::test(flavor = "current_thread")]
async fn physical_rowids_match_snapshot_live_rekeys_and_recovery() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    seed(directory.path(),
        "CREATE TABLE items(id INTEGER,rowid TEXT,_rowid_ TEXT,value TEXT);
         INSERT INTO items(oid,id,rowid,_rowid_,value) VALUES(7,1,'user-rowid','user-alias','before');")?;
    let settings = coordinated(directory.path(), port);
    let owner = progress();
    let (mut producer, snapshot) = paired(settings.clone(), owner.clone()).await?;
    let mut consumer = query(directory.path(), owner)
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"before"})]
    );
    producer.start(&lifecycle_ctx::start()).await?;
    sql.execute(&["UPDATE items SET oid=9,value='after'"])
        .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"after"})]
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    drop(producer);
    drop(consumer);
    let owner = progress();
    let (mut producer, snapshot) = paired(settings, owner.clone()).await?;
    let mut consumer = query(directory.path(), owner)
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    producer.start(&lifecycle_ctx::start()).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"after"})]
    );
    sql.execute(&["DELETE FROM items WHERE oid=9"]).await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert!(
        rows(&consumer).is_empty(),
        "snapshot and live rowids must name the same element"
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn custom_snapshot_keys_match_live_rekeys_and_reopen() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    seed(
        directory.path(),
        "CREATE TABLE items(id INTEGER PRIMARY KEY, code TEXT UNIQUE, value TEXT);
         INSERT INTO items VALUES(1,'initial:key','before');",
    )?;
    let mut settings = coordinated(directory.path(), port);
    settings["tableKeys"] = json!([{"table": "items", "keyColumns": ["code"]}]);
    let owner = progress();
    let (mut producer, snapshot) = paired(settings.clone(), owner.clone()).await?;
    let mut consumer = query(directory.path(), owner)
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"before"})]
    );
    producer.start(&lifecycle_ctx::start()).await?;
    sql.execute(&["UPDATE items SET code='changed:key',value='after'"])
        .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"after"})]
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    drop(producer);
    drop(consumer);

    let owner = progress();
    let (mut producer, snapshot) = paired(settings, owner.clone()).await?;
    let mut consumer = query(directory.path(), owner)
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    producer.start(&lifecycle_ctx::start()).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"after"})]
    );
    sql.execute(&["UPDATE items SET code='final:key',value='reopened'"])
        .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"reopened"})]
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn empty_snapshot_commits_a_real_zero_boundary_before_the_first_live_transaction(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    let owner = progress();
    let (mut producer, snapshot) =
        paired(coordinated(directory.path(), port), owner.clone()).await?;
    let mut consumer = query(directory.path(), owner.clone())
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    assert!(rows(&consumer).is_empty());
    let checkpoint = &owner.snapshot().checkpoints[&SourceProgressKey::Source(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
    )];
    assert_eq!(checkpoint.sequence, 0);
    assert!(
        checkpoint.source_position.is_some(),
        "zero is a real initialized journal position, not a fabricated cursor"
    );
    producer.start(&lifecycle_ctx::start()).await?;
    sql.execute(&[
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
        "INSERT INTO items VALUES(1,'first')",
    ])
    .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(
        rows(&consumer),
        [serde_json::json!({"id":1,"value":"first"})]
    );
    assert_eq!(
        owner.snapshot().checkpoints[&SourceProgressKey::Source(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID")
        )]
            .sequence,
        1
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn snapshot_and_live_changes_share_keys_and_resume_without_reinitializing() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    seed(
        directory.path(),
        "CREATE TABLE items(id INTEGER,a BLOB,b TEXT,value TEXT,PRIMARY KEY(a,b)) WITHOUT ROWID;
        INSERT INTO items VALUES(1,X'61','a:b|c','one'),(2,'a','a:b|c','two'),
        (3,X'62','three','three'),(4,X'63','four','four');",
    )?;
    let mut settings = coordinated(directory.path(), port);
    settings["maxTransactionChanges"] = json!(2);
    settings["pageSize"] = json!(2);
    let owner = progress();
    let (mut producer, snapshot) = paired(settings.clone(), owner.clone()).await?;
    let mut consumer = query(directory.path(), owner.clone())
        .await?
        .with_bootstrap(snapshot);
    {
        // The source waits for its query's initialization and admits no SQL
        // before it.
        let start = producer.start(lifecycle_ctx::held(lifecycle_ctx::start()));
        tokio::pin!(start);
        assert!(timeout(Duration::from_millis(100), &mut start)
            .await
            .is_err());
        assert!(
            sql.query("SELECT 1").await.is_err(),
            "SQL is admitted before initialization"
        );
        tokio::try_join!(
            start,
            consumer.start(lifecycle_ctx::held(lifecycle_ctx::start()))
        )?;
    }
    assert_eq!(
        rows(&consumer).len(),
        4,
        "snapshot is streamed, not capped at one transaction's row count"
    );
    assert!(owner.snapshot().bootstrap_complete);
    assert_eq!(
        owner.snapshot().checkpoints[&SourceProgressKey::Source(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID")
        )]
            .sequence,
        0
    );
    sql.execute(&[
        "UPDATE items SET value='final' WHERE id=1",
        "DELETE FROM items WHERE id=2",
    ])
    .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(
        rows(&consumer),
        [
            serde_json::json!({"id":1,"value":"final"}),
            serde_json::json!({"id":3,"value":"three"}),
            serde_json::json!({"id":4,"value":"four"}),
        ]
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    drop(producer);
    drop(consumer);

    let owner = progress();
    let (mut producer, snapshot) = paired(settings, owner.clone()).await?;
    let mut consumer = query(directory.path(), owner)
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    producer.start(&lifecycle_ctx::start()).await?;
    assert_eq!(rows(&consumer).len(), 3);
    assert!(
        timeout(Duration::from_millis(30), producer.next())
            .await
            .is_err(),
        "a completed snapshot must not replay as new input"
    );
    sql.execute(&["UPDATE items SET value='resumed' WHERE id=3"])
        .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(rows(&consumer).len(), 3);
    assert!(rows(&consumer).contains(&serde_json::json!({"id":3,"value":"resumed"})));
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

/// A subscriber whose state was erased subscribes again: it takes a new
/// snapshot at the existing journal's head, and the source starts from that
/// journal.
#[tokio::test(flavor = "current_thread")]
async fn an_erased_subscriber_resubscribes_from_the_existing_journal() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    let sql = Sql::new(port)?;
    seed(directory.path(), "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'initial');")?;
    let owner = progress();
    let (mut producer, snapshot) =
        paired(coordinated(directory.path(), port), owner.clone()).await?;
    let mut consumer = query(directory.path(), owner.clone())
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    producer.start(&lifecycle_ctx::start()).await?;
    sql.execute(&["INSERT INTO items VALUES(2,'live')"]).await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    consumer.dispose(&lifecycle_ctx::erase()).await?;
    drop(producer);
    drop(consumer);

    let owner = progress();
    let (mut producer, snapshot) =
        paired(coordinated(directory.path(), port), owner.clone()).await?;
    let mut consumer = query(directory.path(), owner.clone())
        .await?
        .with_bootstrap(snapshot);
    consumer.start(&lifecycle_ctx::start()).await?;
    assert_eq!(
        rows(&consumer),
        [
            serde_json::json!({"id":1,"value":"initial"}),
            serde_json::json!({"id":2,"value":"live"}),
        ]
    );
    assert_eq!(
        owner.snapshot().checkpoints[&SourceProgressKey::Source(id(SOURCE_ID))].sequence,
        1,
        "the new snapshot covers the journal head"
    );
    producer.start(&lifecycle_ctx::start()).await?;
    sql.execute(&["UPDATE items SET value='resumed' WHERE id=1"])
        .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(
        rows(&consumer),
        [
            serde_json::json!({"id":1,"value":"resumed"}),
            serde_json::json!({"id":2,"value":"live"}),
        ]
    );
    producer.stop(&lifecycle_ctx::stop()).await?;
    consumer.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn coordinated_journals_reject_mode_changes_and_missing_initialization_identity() -> Result<()>
{
    for fault in ["plain", "marker", "journal", "binding"] {
        let directory = tempfile::tempdir()?;
        let port = port()?;
        seed(directory.path(), "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'initial');")?;
        let owner = progress();
        let (producer, snapshot) =
            paired(coordinated(directory.path(), port), owner.clone()).await?;
        let mut consumer = query(directory.path(), owner)
            .await?
            .with_bootstrap(snapshot);
        consumer.start(&lifecycle_ctx::start()).await?;
        consumer.stop(&lifecycle_ctx::stop()).await?;
        drop(producer);
        drop(consumer);
        match fault {
            "marker" => seed(directory.path(), "DROP TABLE __drasi_journal_bootstrap_v1")?,
            "journal" => seed(directory.path(), "DROP TABLE __drasi_journal_bootstrap_v1; DROP TABLE __drasi_journal_outbox_v1; DROP TABLE __drasi_journal_state_v1")?,
            _ => {}
        }
        let owner = progress();
        let mut settings = coordinated(directory.path(), port);
        if fault == "binding" {
            settings["tables"] = json!(["items"]);
        }
        let (mut producer, snapshot) = paired(settings, owner.clone()).await?;
        let mut consumer = query(directory.path(), owner.clone())
            .await?
            .with_bootstrap(snapshot);
        let error = if fault == "binding" {
            consumer
                .start(&lifecycle_ctx::start())
                .await
                .expect_err("changed or missing initial source binding")
        } else {
            consumer.start(&lifecycle_ctx::start()).await?;
            if fault == "plain" {
                producer = replay_source(config(directory.path(), port), owner).await?;
            }
            producer
                .start(&lifecycle_ctx::start())
                .await
                .expect_err("lost initialization identity or mode change")
        };
        let expected = match fault {
            "plain" | "marker" => "initialization mode cannot change",
            "journal" => "journal is missing for an existing consumer cursor",
            _ => "snapshot binding changed",
        };
        assert!(
            format!("{error:#}").contains(expected),
            "{fault}: {error:#}"
        );
        producer.stop(&lifecycle_ctx::stop()).await?;
        consumer.stop(&lifecycle_ctx::stop()).await?;
        let connection = rusqlite::Connection::open(directory.path().join("source.db"))?;
        assert_eq!(
            connection.query_row("SELECT count(*) FROM items", [], |row| row
                .get::<_, usize>(0))?,
            1
        );
    }
    Ok(())
}

/// Notifies when the paired provider has opened its snapshot stream.
struct Opened(Arc<tokio::sync::Notify>);

#[async_trait]
impl SnapshotObserver for Opened {
    async fn opened(
        &self,
        snapshot: ComputationBootstrapSnapshot,
    ) -> Result<ComputationBootstrapSnapshot> {
        self.0.notify_one();
        Ok(snapshot)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_snapshot_keeps_its_source_until_blocked_sqlite_cleanup_finishes() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = port()?;
    seed(directory.path(), "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'initial');")?;
    let blocker = rusqlite::Connection::open(directory.path().join("source.db"))?;
    blocker.execute_batch("BEGIN IMMEDIATE")?;
    let mut settings = coordinated(directory.path(), port);
    settings["shutdownTimeoutMs"] = json!(20);
    let owner = progress();
    let Paired {
        source: producer,
        provider,
        coordinator,
    } = pair(settings.clone(), owner.clone()).await?;
    let started = Arc::new(tokio::sync::Notify::new());
    let mut consumer = query(directory.path(), owner.clone())
        .await?
        .with_bootstrap(Arc::new(Observed {
            inner: provider,
            observer: Opened(started.clone()),
        }));
    {
        let start = consumer.start(lifecycle_ctx::held(lifecycle_ctx::start()));
        tokio::pin!(start);
        tokio::select! {
            result = &mut start => anyhow::bail!("snapshot unexpectedly finished while database was locked: {result:?}"),
            _ = started.notified() => {}
        }
    }
    drop(producer);
    let error = consumer
        .stop(&lifecycle_ctx::stop())
        .await
        .expect_err("blocking SQLite still owns its worker");
    assert!(
        format!("{error:#}").contains("ownership is retained"),
        "{error:#}"
    );
    let factory = source_factory(drasi_source_sqlite::SQLITE_REPLAY)?;
    let replacement = || {
        factory.create_component_with_source_bootstrap(
            id(SOURCE_ID),
            settings.clone(),
            scope(),
            coordinator.clone(),
            PluginSourceBootstrapProgress::Single(owner.clone()),
        )
    };
    let error = match replacement() {
        Ok(_) => anyhow::bail!("a replacement source joined a worker that still requires cleanup"),
        Err(error) => error,
    };
    assert!(
        format!("{error:#}").contains("still requires cleanup"),
        "{error:#}"
    );
    blocker.execute_batch("ROLLBACK")?;
    drop(blocker);
    timeout(Duration::from_secs(3), async {
        loop {
            match consumer.stop(&lifecycle_ctx::stop()).await {
                Ok(()) => return Ok(()),
                Err(error) if format!("{error:#}").contains("ownership is retained") => {}
                Err(error) => return Err(error),
            }
        }
    })
    .await??;
    drop(replacement()?);
    Ok(())
}

/// Retains the first opened stream and replaces it with one that never
/// yields; holds the next opened stream until released.
struct Retained {
    calls: std::sync::atomic::AtomicUsize,
    saved: std::sync::Mutex<Option<ComputationBootstrapSnapshot>>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait]
impl SnapshotObserver for Retained {
    async fn opened(
        &self,
        snapshot: ComputationBootstrapSnapshot,
    ) -> Result<ComputationBootstrapSnapshot> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            *self.saved.lock().expect("test snapshot slot") = Some(snapshot);
            self.started.notify_one();
            return Ok(ComputationBootstrapSnapshot {
                changes: Box::pin(futures_util::stream::pending()),
                watermarks: Vec::new(),
            });
        }
        self.started.notify_one();
        self.release.notified().await;
        Ok(snapshot)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn retained_old_snapshot_stream_cannot_cancel_read_from_or_join_its_replacement() -> Result<()>
{
    for poll_old in [false, true] {
        let directory = tempfile::tempdir()?;
        seed(directory.path(), "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'one'),(2,'two'),(3,'three');")?;
        let owner = progress();
        let mut settings = coordinated(directory.path(), port()?);
        settings["outputCapacity"] = json!(1);
        let (_producer, snapshot) = paired(settings, owner.clone()).await?;
        let provider = Arc::new(Observed {
            inner: snapshot,
            observer: Retained {
                calls: std::sync::atomic::AtomicUsize::new(0),
                saved: std::sync::Mutex::new(None),
                started: tokio::sync::Notify::new(),
                release: tokio::sync::Notify::new(),
            },
        });
        let mut consumer =
            query_with_recovery(directory.path(), owner, QueryRecoveryPolicy::AutoReset)
                .await?
                .with_bootstrap(provider.clone());
        {
            let start = consumer.start(lifecycle_ctx::held(lifecycle_ctx::start()));
            tokio::pin!(start);
            tokio::select! {
                result = &mut start => anyhow::bail!("held initial snapshot unexpectedly completed: {result:?}"),
                _ = provider.observer.started.notified() => {}
            }
        }
        consumer.stop(&lifecycle_ctx::stop()).await?;
        {
            let start = consumer.start(lifecycle_ctx::held(lifecycle_ctx::start()));
            tokio::pin!(start);
            tokio::select! {
                result = &mut start => anyhow::bail!("replacement snapshot unexpectedly completed: {result:?}"),
                _ = provider.observer.started.notified() => {}
            }
            let mut previous = provider
                .observer
                .saved
                .lock()
                .expect("test snapshot slot")
                .take()
                .context("old snapshot")?;
            if poll_old {
                let error = timeout(Duration::from_secs(1), previous.changes.next())
                    .await?
                    .context("old stream must report retirement")?
                    .expect_err("old stream cannot return rows");
                assert!(
                    format!("{error:#}").contains("no longer active"),
                    "{error:#}"
                );
            }
            drop(previous);
            provider.observer.release.notify_one();
            timeout(Duration::from_secs(5), start).await??;
        }
        assert_eq!(rows(&consumer).len(), 3);
        consumer.stop(&lifecycle_ctx::stop()).await?;
    }
    Ok(())
}
