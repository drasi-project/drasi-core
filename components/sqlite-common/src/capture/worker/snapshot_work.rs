// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Snapshot work run on the worker's connection.

use super::*;

pub struct SnapshotWork {
    pub source: ComponentId,
    pub stream: StreamId,
    pub config: SqliteConfig,
    pub options: SqliteConnectionOptions,
    pub owner: SourceProgressView,
    pub progress: Arc<SourceProgressSnapshot>,
    pub handover: Handover,
    pub outputs: mpsc::Sender<ChangeEnvelope>,
    pub shutdown: watch::Receiver<bool>,
    /// The query's declared labels; only captured tables whose label is
    /// requested are read. `None` reads every captured table.
    pub labels: Option<drasi_contracts::BootstrapLabels>,
}

pub fn snapshot(mut work: SnapshotWork) -> Result<Option<Handover>> {
    let database = Database::open(work.config, &work.options, work.source.clone(), {
        let shutdown = work.shutdown.clone();
        move || *shutdown.borrow()
    })?;
    if *work.shutdown.borrow() {
        return Ok(None);
    }
    let schema = database.identity.encode()?;
    let journal = database.internal(|connection| {
        super::super::journal::Journal::open(
            connection,
            &database.config,
            work.source.clone(),
            &work.stream,
            (&work.owner, work.progress.as_ref()),
            schema,
            Coordination::Snapshot(work.handover.epoch),
        )
    })?;
    // No live worker writes while this snapshot holds the file: the rows it
    // reads are the state at the journal head, which a later subscriber
    // adopts.
    work.handover.epoch = journal.epoch;
    work.handover.position = journal.head;
    if !snapshot_rows(
        &database,
        &work.source,
        &work.stream,
        &work.outputs,
        &mut work.shutdown,
        work.labels.as_ref(),
    )? {
        return Ok(None);
    }
    work.handover.completed = true;
    Ok(Some(work.handover))
}

pub(super) fn snapshot_rows(
    database: &Database,
    source: &ComponentId,
    stream: &StreamId,
    outputs: &mpsc::Sender<ChangeEnvelope>,
    shutdown: &mut watch::Receiver<bool>,
    labels: Option<&drasi_contracts::BootstrapLabels>,
) -> Result<bool> {
    let deadline = database.begin()?;
    let (tables, timestamp) = {
        let capture = database.capture.lock_checked("SQLite capture")?;
        (
            capture.tables.clone(),
            u64::try_from(capture.timestamp.timestamp_millis())?,
        )
    };
    let runtime = tokio::runtime::Handle::current();
    let mut ordinal = 0u64;
    // A table's rows carry its name as their label: select at table level.
    for (name, table) in tables
        .into_iter()
        .filter(|(name, _)| drasi_contracts::labels_select(labels, name))
    {
        let outcome = crate::read_table(
            &database.connection,
            source.as_str(),
            &name,
            &table,
            timestamp,
            |element| {
                if *shutdown.borrow() {
                    return Ok(std::ops::ControlFlow::Break(()));
                }
                database.check_capture()?;
                let change = SourceChange::Insert { element };
                anyhow::ensure!(
                    bincode::serialized_size(&change)?
                        <= database.config.transactions.max_bytes.get() as u64,
                    "SQLite snapshot row exceeds byte limit"
                );
                ordinal = ordinal
                    .checked_add(1)
                    .context("SQLite snapshot ordinal exhausted")?;
                let change =
                    GraphChangeCodec::encode_change(change, stream.clone(), ordinal, None)?;
                let sent = runtime.block_on(async {
                    tokio::time::timeout_at(deadline, async {
                        tokio::select! {
                            biased;
                            _ = shutdown.wait_for(|stopped| *stopped) => Ok::<_, anyhow::Error>(false),
                            permit = outputs.reserve() => {
                                permit.context("SQLite snapshot receiver closed")?.send(change);
                                Ok(true)
                            },
                        }
                    })
                    .await
                    .context("SQLite snapshot deadline exceeded")?
                })?;
                if !sent {
                    return Ok(std::ops::ControlFlow::Break(()));
                }
                Ok(std::ops::ControlFlow::Continue(()))
            },
        )?;
        if outcome.is_break() {
            database.rollback()?;
            return Ok(false);
        }
    }
    database.check_capture()?;
    database.rollback()?;
    Ok(!*shutdown.borrow())
}
