// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    error::{SqlitePaused, SqliteStopping},
    handle::{Command, TransactionCommand},
    journal::{Coordination, Handover},
    subscribers::{Held, JournalRead},
    SqliteConfig, SqliteConnectionOptions, SqliteOutput, SqliteParam, SqliteRow,
};
use crate::{row_element as element, value_to_json as json, TableSchema as Table};
use anyhow::{Context, Result};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_contracts::runtime::pause::{PauseGate, PauseState};
use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    ChangeEnvelope, ComponentId, GraphChangeCodec, OutputEnvelope, PortId,
    PreparedSourceTransaction, SourceProgressSnapshot, SourceProgressView,
    SourceTransactionBuilder, SourceTransactionLimits, StreamId,
};
use drasi_core_types::models::SourceChange;
use rusqlite::{
    hooks::{AuthAction, AuthContext, Authorization, PreUpdateCase, TransactionOperation},
    limits::Limit,
    types::Value,
    Batch, Connection, Statement,
};
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};

#[derive(Clone, Debug)]
struct Failure(Arc<anyhow::Error>);
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}
impl std::error::Error for Failure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

mod capture;
mod database;
mod pending;
mod snapshot_work;

use capture::*;
use database::*;
use pending::*;
use snapshot_work::snapshot_rows;
pub use snapshot_work::{snapshot, SnapshotWork};

/// Lifecycle signals for the live worker.
pub struct WorkerControl {
    /// `true` from the start of a Stop: keep serving in-flight requests, but
    /// never wait for output (undeliverable volatile output is dropped and
    /// counted; journal output stays in the journal).
    pub draining: watch::Receiver<bool>,
    /// `true` once in-flight requests have drained: refuse queued commands
    /// and exit.
    pub stop: watch::Receiver<bool>,
    /// `true` when Stop is an Abort: open work is rolled back at once.
    pub abort: watch::Receiver<bool>,
    /// Acknowledges Pause at the loop top, a transaction boundary.
    pub pause: PauseGate,
    /// Whether Stop lets an open transaction scope finish instead of rolling
    /// it back.
    pub drain_transactions: bool,
}

/// How the live worker ended.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WorkerOutcome {
    /// Committed volatile transactions whose output could not be delivered
    /// before Stop. Journal modes never lose output: it stays in the journal.
    pub lost_volatile_transactions: usize,
}

/// Answers every queued command with [`SqliteStopping`] without executing it,
/// then closes the lane so later submissions fail immediately.
fn reject_queued(commands: &mut mpsc::Receiver<Command>) {
    commands.close();
    while let Ok(command) = commands.try_recv() {
        let stopping = || anyhow::Error::new(SqliteStopping);
        match command {
            Command::DescribeSchema { response } => {
                let _ = response.send(Err(stopping()));
            }
            Command::KeyColumns { response, .. } => {
                let _ = response.send(Err(stopping()));
            }
            Command::Query { response, .. } => {
                let _ = response.send(Err(stopping()));
            }
            Command::Transaction { ready, .. } => {
                let _ = ready.send(Err(stopping()));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    config: SqliteConfig,
    options: SqliteConnectionOptions,
    source: ComponentId,
    stream: StreamId,
    sequence: Arc<AtomicU64>,
    mut commands: mpsc::Receiver<Command>,
    outputs: mpsc::Sender<OutputEnvelope>,
    mut control: WorkerControl,
    ready: oneshot::Sender<()>,
    progress: Option<(
        SourceProgressView,
        Arc<SourceProgressSnapshot>,
        Coordination,
    )>,
    mut reads: Option<mpsc::UnboundedReceiver<JournalRead>>,
    bounds: Option<Arc<super::journal::JournalBounds>>,
) -> Result<WorkerOutcome> {
    /// Withdraws the published journal bounds when the worker ends.
    struct Withdraw(Option<Arc<super::journal::JournalBounds>>);
    impl Drop for Withdraw {
        fn drop(&mut self) {
            if let Some(bounds) = &self.0 {
                bounds.clear();
            }
        }
    }
    let _withdraw = Withdraw(bounds.clone());
    let mut updates = progress
        .as_ref()
        .map(|(owner, _, _)| owner.subscribe())
        .transpose()?;
    let mut database = Database::open(config, &options, source.clone(), control.abort.clone())?;
    if let Some((owner, snapshot, coordination)) = progress {
        let schema = database.identity.encode()?;
        database.journal = Some(database.internal(|connection| {
            super::journal::Journal::open(
                connection,
                &database.config,
                source.clone(),
                &stream,
                (&owner, snapshot.as_ref()),
                schema,
                coordination,
            )
        })?);
    }
    if let (Some(journal), Some(bounds)) = (database.journal.as_mut(), bounds) {
        journal.bind_bounds(bounds);
    }
    let runtime = tokio::runtime::Handle::current();
    let _ = ready.send(());
    let mut pending = None;
    let mut lost = 0usize;
    let mut holds = Holds::default();
    loop {
        if let Some(progress) = &mut updates {
            // A re-read resends what was taken for output as well.
            if database.feedback(progress.snapshot()?.as_ref(), holds.floor())? {
                pending = None;
            }
        }
        // The loop top is always a transaction boundary: acknowledge Pause
        // and Resume here, so a paused worker never holds an open write.
        let pausing = control.pause.sync() == PauseState::Paused;
        let draining = *control.draining.borrow_and_update();
        if draining {
            // Never wait for output while stopping: deliver what fits now.
            if let Some(output) = pending.take() {
                match outputs.try_reserve() {
                    Ok(permit) => permit.send(output),
                    Err(_) if database.journal.is_none() => lost += 1,
                    Err(_) => {}
                }
            }
        } else if pending.is_none() && !pausing {
            pending = database.replay(&stream, &sequence)?;
        }
        let wake = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = control.stop.wait_for(|stopped| *stopped) => Wake::Stop,
                _ = control.pause.changed() => Wake::Pause,
                changed = control.draining.changed(), if !draining => match changed {
                    Ok(()) => Wake::Pause,
                    Err(_) => Wake::Stop,
                },
                changed = async {
                    match &mut updates {
                        Some(progress) => progress.changed().await.context("SQLite consumer progress closed"),
                        None => std::future::pending().await,
                    }
                } => Wake::Progress(changed),
                permit = outputs.reserve(), if pending.is_some() && !pausing && !draining => Wake::Output(permit),
                // Writes wait while output is pending (one envelope of
                // buffered memory). A paused worker still answers reads and
                // refuses writes, and a draining worker never holds output,
                // so callers never wait on held output.
                // Subscribers' reads never wait on held output.
                read = async {
                    match &mut reads {
                        Some(reads) => reads.recv().await,
                        None => std::future::pending().await,
                    }
                } => Wake::Read(read),
                command = commands.recv(), if pending.is_none() || pausing || draining => Wake::Command(command),
            }
        });
        let command = match wake {
            Wake::Stop | Wake::Command(None) => {
                reject_queued(&mut commands);
                let mut outcome = WorkerOutcome {
                    lost_volatile_transactions: lost,
                };
                if let Some(output) = pending.take() {
                    let delivered = !*control.abort.borrow()
                        && match outputs.try_reserve() {
                            Ok(permit) => {
                                permit.send(output);
                                true
                            }
                            Err(_) => false,
                        };
                    if !delivered && database.journal.is_none() {
                        outcome.lost_volatile_transactions += 1;
                    }
                }
                database.rollback()?;
                return Ok(outcome);
            }
            Wake::Pause => continue,
            Wake::Progress(result) => {
                result?;
                continue;
            }
            Wake::Output(result) => {
                result
                    .context("SQLite output closed")?
                    .send(pending.take().context("SQLite pending output missing")?);
                continue;
            }
            Wake::Read(None) => {
                reads = None;
                continue;
            }
            Wake::Read(Some(read)) => {
                holds.serve(&database, &source, &stream, &control, draining, read)?;
                continue;
            }
            Wake::Command(Some(command)) => command,
        };
        match command {
            Command::DescribeSchema { response } => {
                {
                    let mut capture = database.capture.lock_checked("SQLite capture")?;
                    capture.deadline =
                        Instant::now().checked_add(database.config.transactions.duration());
                }
                let result = database.internal(|connection| {
                    crate::schema::describe_source(
                        connection,
                        &database.config.tables,
                        &database.config.table_keys,
                        database.config.transactions.max_changes.get(),
                        database.config.transactions.max_bytes.get(),
                    )
                });
                database.capture.lock_checked("SQLite capture")?.deadline = None;
                let _ = response.send(result);
            }
            Command::KeyColumns { table, response } => {
                let result = (|| -> Result<Vec<String>> {
                    let capture = database.capture.lock_checked("SQLite capture")?;
                    let table = capture
                        .tables
                        .get(&table)
                        .context("SQLite table is not captured by this source")?;
                    Ok(match table.rowid_alias {
                        Some(alias) => vec![alias.into()],
                        None => table.keys.clone(),
                    })
                })();
                let _ = response.send(result);
            }
            Command::Query {
                sql,
                params,
                response,
            } => {
                {
                    let mut capture = database.capture.lock_checked("SQLite capture")?;
                    capture.deadline =
                        Instant::now().checked_add(database.config.transactions.duration());
                }
                let result = database.query(&sql, &params);
                database.capture.lock_checked("SQLite capture")?.deadline = None;
                let _ = response.send(result);
            }
            Command::Transaction { ready, .. } if pausing => {
                let _ = ready.send(Err(anyhow::Error::new(SqlitePaused)));
            }
            Command::Transaction {
                mut commands,
                ready,
                completed,
            } => {
                let deadline = match database.begin() {
                    Ok(deadline) => deadline,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        database.rollback()?;
                        continue;
                    }
                };
                let mut result = if ready.send(Ok(())).is_ok() {
                    scoped(&database, &mut commands, &mut control, deadline)
                } else {
                    Ok(false)
                };
                commands.close();
                let mut output = None;
                if matches!(result, Ok(true)) {
                    result = (|| {
                        let sequence = if database.journal.is_some() {
                            0
                        } else {
                            next_sequence(&sequence)?
                        };
                        output = database.committed(&stream, sequence)?;
                        Ok(true)
                    })();
                }
                if !matches!(result, Ok(true)) {
                    if database.fenced {
                        let failure = Failure(Arc::new(
                            result.err().context("SQLite commit outcome is uncertain")?,
                        ));
                        let _ = completed.send(Err(failure.clone().into()));
                        return Err(failure.into());
                    }
                    if let Err(cleanup) = database.rollback() {
                        let error = match result {
                            Err(error) => drasi_contracts::OperationFailures::new(
                                "SQLite rollback failed",
                                vec![error, cleanup],
                            )
                            .into(),
                            Ok(_) => cleanup,
                        };
                        let failure = Failure(Arc::new(error));
                        let _ = completed.send(Err(failure.clone().into()));
                        return Err(failure.into());
                    }
                }
                if let Err(Err(error)) = completed.send(result.map(|_| ())) {
                    log::warn!("SQLite transaction failed after its caller left: {error:#}");
                }
                pending = output;
            }
        }
    }
}

enum Wake<'a> {
    Stop,
    Pause,
    Progress(Result<()>),
    Output(std::result::Result<mpsc::Permit<'a, OutputEnvelope>, mpsc::error::SendError<()>>),
    Read(Option<JournalRead>),
    Command(Option<Command>),
}

/// The retirement holds of the subscribers catching up from this worker's
/// journal. They end with the worker: a hold never outlives its activation.
#[derive(Default)]
struct Holds {
    next: u64,
    held: BTreeMap<u64, u64>,
}

impl Holds {
    fn floor(&self) -> Option<u64> {
        self.held.values().min().copied()
    }

    /// Serve one subscriber read. Only a failure of the database itself
    /// fails the worker; a failed read is that subscriber's alone.
    fn serve(
        &mut self,
        database: &Database,
        source: &ComponentId,
        stream: &StreamId,
        control: &WorkerControl,
        draining: bool,
        read: JournalRead,
    ) -> Result<()> {
        let stopping = || anyhow::Error::new(SqliteStopping);
        match read {
            JournalRead::Release { hold } => {
                self.held.remove(&hold);
            }
            JournalRead::Snapshot { response, .. } if draining => {
                let _ = response.send(Err(stopping()));
            }
            JournalRead::Hold { response, .. } if draining => {
                let _ = response.send(Err(stopping()));
            }
            JournalRead::Page { response, .. } if draining => {
                let _ = response.send(Err(stopping()));
            }
            JournalRead::Hold {
                epoch,
                after,
                response,
            } => {
                let result = (|| {
                    let journal = database
                        .journal
                        .as_ref()
                        .context("SQLite source has no journal")?;
                    anyhow::ensure!(
                        epoch != journal.epoch || after <= journal.head,
                        "SQLite subscriber position is past the journal head"
                    );
                    if epoch != journal.epoch || after < journal.retired {
                        return Ok(None);
                    }
                    self.next += 1;
                    self.held.insert(self.next, after);
                    Ok(Some(Held {
                        id: self.next,
                        head: journal.head,
                    }))
                })();
                let _ = response.send(result);
            }
            JournalRead::Page {
                after,
                through,
                response,
            } => {
                let result = database.journal.as_ref().map_or_else(
                    || Err(anyhow::anyhow!("SQLite source has no journal")),
                    |journal| {
                        database.internal(|connection| {
                            journal.page(connection, after, through, database.config.transactions)
                        })
                    },
                );
                let _ = response.send(result);
            }
            JournalRead::Snapshot {
                labels,
                outputs,
                shutdown,
                response,
            } => {
                let result =
                    live_snapshot(database, source, stream, control, labels, outputs, shutdown);
                let rolled_back = database.rollback();
                let _ = response.send(result);
                rolled_back?;
            }
        }
        Ok(())
    }
}

/// A late subscriber's snapshot on the running worker's connection. No
/// write runs while it reads, so the rows are the state at the journal head.
fn live_snapshot(
    database: &Database,
    source: &ComponentId,
    stream: &StreamId,
    control: &WorkerControl,
    labels: Option<drasi_contracts::BootstrapLabels>,
    outputs: mpsc::Sender<ChangeEnvelope>,
    mut cancelled: watch::Receiver<bool>,
) -> Result<(uuid::Uuid, u64)> {
    let journal = database
        .journal
        .as_ref()
        .context("SQLite source has no journal")?;
    let (epoch, head) = (journal.epoch, journal.head);
    let (signal, mut shutdown) = watch::channel(false);
    let (mut stop, mut abort, mut draining) = (
        control.stop.clone(),
        control.abort.clone(),
        control.draining.clone(),
    );
    let watcher = tokio::runtime::Handle::current().spawn(async move {
        tokio::select! {
            _ = cancelled.wait_for(|stopped| *stopped) => {}
            _ = stop.wait_for(|stopped| *stopped) => {}
            _ = abort.wait_for(|stopped| *stopped) => {}
            _ = draining.wait_for(|stopped| *stopped) => {}
        }
        signal.send_replace(true);
    });
    let completed = snapshot_rows(
        database,
        source,
        stream,
        &outputs,
        &mut shutdown,
        labels.as_ref(),
    );
    watcher.abort();
    anyhow::ensure!(completed?, "SQLite snapshot was cancelled");
    Ok((epoch, head))
}

fn next_sequence(sequence: &AtomicU64) -> Result<u64> {
    Ok(sequence
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .map_err(|_| anyhow::anyhow!("SQLite sequence exhausted"))?
        + 1)
}
