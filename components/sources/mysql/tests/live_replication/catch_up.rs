// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A returning subscriber catches up through a second, finite binlog reader
//! from the position it saved, beside the live reader and without touching
//! it. When the server no longer retains that position, only the catch-up
//! reports `ResetRequired`.

use super::*;
use drasi_lib::computation::v1::{
    BootstrapPreparation, OutputEnvelope, QuerySourceProgress, SourceCatchUp, SourceProgressReader,
    SourceTransactionCodec,
};
use drasi_mysql_common::replication::MySqlCatchUp;
use futures_util::StreamExt;
use std::sync::Arc;

fn source_id() -> Result<ComponentId> {
    Ok(ComponentId::try_new(
        "93512f85-f44f-5305-95b6-2da879375a03",
    )?)
}

/// The logical sequence and cursor of a transaction envelope.
fn cursor(
    envelope: &drasi_lib::computation::v1::ChangeEnvelope,
    settings: &MySqlConfig,
) -> Result<(u64, Vec<u8>)> {
    let (_, sequence) = SourceTransactionCodec::replay_progress(envelope)?
        .context("a MySQL transaction carries its replay progress")?;
    let transaction = SourceTransactionCodec::decode(envelope, settings.transactions)?;
    Ok((sequence, transaction.position().to_vec()))
}

/// The element IDs a transaction envelope changes.
fn changed(
    envelope: &drasi_lib::computation::v1::ChangeEnvelope,
    settings: &MySqlConfig,
) -> Result<Vec<String>> {
    Ok(
        SourceTransactionCodec::decode(envelope, settings.transactions)?
            .into_changes()
            .iter()
            .map(|change| change.get_reference().element_id.to_string())
            .collect(),
    )
}

async fn dump_threads(admin: &mut connection::Connection) -> Result<Vec<String>> {
    let rows = admin
        .query("SELECT ID FROM information_schema.PROCESSLIST WHERE COMMAND LIKE 'Binlog Dump%'")
        .await?;
    rows.values
        .iter()
        .map(|row| Ok(catalog::field(row, 0)?.to_owned()))
        .collect()
}

/// Waits until the server lists exactly `expected` dump threads.
async fn settle_dump_threads(
    admin: &mut connection::Connection,
    expected: &[String],
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let found = dump_threads(admin).await?;
        if found == expected {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "binlog dump threads {found:?}, expected {expected:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The `id` of each row a transaction envelope inserts.
fn inserted(
    envelope: &drasi_lib::computation::v1::ChangeEnvelope,
    settings: &MySqlConfig,
) -> Result<Vec<i64>> {
    Ok(
        SourceTransactionCodec::decode(envelope, settings.transactions)?
            .into_changes()
            .iter()
            .filter_map(|change| match change {
                SourceChange::Insert { element } => match element.get_properties().get("id") {
                    Some(drasi_core::models::ElementValue::Integer(id)) => Some(*id),
                    _ => None,
                },
                _ => None,
            })
            .collect(),
    )
}

/// Reads from `live` until it emits the transaction inserting row `id`.
async fn until_changes(
    live: &mut MySqlSource,
    settings: &MySqlConfig,
    id: i64,
) -> Result<Vec<OutputEnvelope>> {
    let mut emitted = Vec::new();
    loop {
        let output = next(live).await?;
        let done = inserted(&output.envelope, settings)?.contains(&id);
        emitted.push(output);
        if done {
            return Ok(emitted);
        }
    }
}

fn catch_up(
    database: &Database,
    owner: &Arc<QuerySourceProgress>,
    after: (u64, Vec<u8>),
) -> Result<MySqlCatchUp> {
    MySqlCatchUp::new(
        source_id()?,
        StreamId::try_new("changes")?,
        database.settings.clone(),
        SourceProgressReader::from(owner.clone()).read_only(),
        SourceCatchUp {
            source: source_id()?,
            sequence: after.0,
            position: Some(after.1.into()),
        },
    )
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn a_second_binlog_reader_catches_up_without_touching_the_live_reader() -> Result<()> {
    let mut database = Database::new(MySqlRetention::UntilProcessed).await?;
    database
        .admin
        .execute("CREATE TABLE other (id INT PRIMARY KEY)")
        .await?;
    let settings = database.settings.clone();
    // The live reader's progress is ready once its query has started.
    let path = tempfile::tempdir()?;
    let owner = progress()?;
    let mut query = query(path.path(), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut live = source(settings.clone(), owner.clone())?;
    live.start(&lifecycle_ctx::start()).await?;
    for statement in [
        "INSERT INTO items VALUES (1, 'one')",
        "INSERT INTO other VALUES (1)",
        "UPDATE items SET value='uno' WHERE id=1",
        "INSERT INTO items VALUES (2, 'two')",
    ] {
        database.admin.execute(statement).await?;
    }
    let emitted = until_changes(&mut live, &settings, 2).await?;
    anyhow::ensure!(emitted.len() >= 4, "{} transactions", emitted.len());
    let live_threads = dump_threads(&mut database.admin).await?;
    anyhow::ensure!(live_threads.len() == 1, "{live_threads:?}");

    // The subscriber saved the first transaction; everything after it is
    // replayed, in order, with the live source's own cursors.
    let first = cursor(&emitted[0].envelope, &settings)?;
    let reader = catch_up(&database, &owner, first.clone())?;
    anyhow::ensure!(reader.prepare().await? == BootstrapPreparation::Ready);
    let mut changes = reader.snapshot().await?.changes;
    let opened = changes.next().await.context("a replayed transaction")??;
    // A change committed after the reader read the head is the live
    // reader's alone.
    database
        .admin
        .execute("INSERT INTO items VALUES (3, 'later')")
        .await?;
    let mut replayed = vec![opened];
    while let Some(record) = changes.next().await {
        replayed.push(record?);
    }
    drop(changes);
    let expected = emitted[1..]
        .iter()
        .map(|output| cursor(&output.envelope, &settings))
        .collect::<Result<Vec<_>>>()?;
    let found = replayed
        .iter()
        .map(|envelope| cursor(envelope, &settings))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(
        found, expected,
        "the catch-up replays exactly the missed transactions"
    );
    for (envelope, output) in replayed.iter().zip(&emitted[1..]) {
        assert_eq!(
            changed(envelope, &settings)?,
            changed(&output.envelope, &settings)?
        );
    }
    let [handover] = reader
        .complete_snapshot()?
        .try_into()
        .map_err(|_| anyhow::anyhow!("one handover watermark"))?;
    let last = expected.last().context("last transaction")?;
    assert_eq!(handover.sequence, last.0);
    assert_eq!(handover.position.as_deref(), Some(last.1.as_slice()));
    reader.stop().await?;

    // The live reader kept its dump thread and its place.
    settle_dump_threads(&mut database.admin, &live_threads).await?;
    let later = until_changes(&mut live, &settings, 3).await?;
    assert_eq!(later.len(), 1, "the live reader neither repeats nor skips");

    // A subscriber already at the head replays nothing and keeps its
    // position as the handover.
    let head = cursor(&later[0].envelope, &settings)?;
    let reader = catch_up(&database, &owner, head.clone())?;
    anyhow::ensure!(reader.prepare().await? == BootstrapPreparation::Ready);
    let mut changes = reader.snapshot().await?.changes;
    anyhow::ensure!(changes.next().await.is_none(), "nothing to replay");
    drop(changes);
    let handover = reader.complete_snapshot()?;
    assert_eq!(handover[0].sequence, head.0);
    assert_eq!(handover[0].position.as_deref(), Some(head.1.as_slice()));

    // A stopped catch-up closes its reader at once.
    let reader = catch_up(&database, &owner, first.clone())?;
    anyhow::ensure!(reader.prepare().await? == BootstrapPreparation::Ready);
    let mut changes = reader.snapshot().await?.changes;
    changes.next().await.context("a replayed transaction")??;
    reader.stop().await?;
    assert!(
        changes.next().await.is_some_and(|record| record.is_err()),
        "a stopped catch-up ends its stream with an error"
    );
    drop(changes);
    settle_dump_threads(&mut database.admin, &live_threads).await?;

    // Each subscriber's own cursor is checked: one bound to other facts, or
    // whose sequence does not match it, fails only that catch-up.
    let mut foreign: binlog::Position = serde_json::from_slice(&first.1)?;
    foreign.binding = [0; 32];
    let error = catch_up(&database, &owner, (first.0, serde_json::to_vec(&foreign)?))?
        .prepare()
        .await
        .expect_err("a cursor bound to other facts");
    assert!(
        error.chain().any(|cause| matches!(
            cause.downcast_ref::<drasi_mysql_common::replication::errors::SourceFailure>(),
            Some(drasi_mysql_common::replication::errors::SourceFailure::SchemaChanged(_))
        )),
        "{error:#}"
    );
    assert!(catch_up(&database, &owner, (first.0 + 1, first.1.clone()))?
        .prepare()
        .await
        .is_err());

    // History gone: only the catch-up asks for a reset; the live reader
    // streams on.
    database.admin.execute("FLUSH BINARY LOGS").await?;
    database
        .admin
        .execute("INSERT INTO items VALUES (4, 'rotated')")
        .await?;
    until_changes(&mut live, &settings, 4).await?;
    let logs = database.admin.query("SHOW BINARY LOGS").await?;
    let latest = catalog::field(logs.values.last().context("latest binlog")?, 0)?.to_owned();
    database
        .admin
        .execute(&format!("PURGE BINARY LOGS TO '{latest}'"))
        .await?;
    let reader = catch_up(&database, &owner, first)?;
    assert_eq!(reader.prepare().await?, BootstrapPreparation::ResetRequired);
    database
        .admin
        .execute("INSERT INTO items VALUES (5, 'after purge')")
        .await?;
    let after_purge = until_changes(&mut live, &settings, 5).await?;
    assert_eq!(
        after_purge.len(),
        1,
        "the live reader neither repeats nor skips"
    );
    settle_dump_threads(&mut database.admin, &live_threads).await?;

    live.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.admin.close().await?;
    Ok(())
}
