// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The replication worker: reads pgoutput, emits whole commits (or their
//! rows), and sends standby feedback that follows the host's committed
//! progress.
//!
//! The worker also implements pause (stop reading and emitting at a
//! transaction boundary while feedback continues), reconnection after a
//! transport failure in every mode, and the final feedback of a Drain stop.
//!
//! **Progress records.** Standby feedback only follows committed cursors, so
//! a publication whose selected tables are quiet would make the server
//! retain WAL without bound. While nothing is open or queued and no output
//! has been emitted for `idle_progress`, the worker emits a progress record
//! (an empty transaction for whole-transaction outputs) at a boundary proven
//! to hold no unhandled change: a commit without selected changes, or the
//! WAL end of a primary keepalive minus one. Every transaction committing at
//! or after a keepalive's WAL end is still to be sent, and the decoder skips
//! only commits at or below its cursor. Once the progress owner commits the
//! record, feedback and the slot advance with it.
//!
//! **Stopped subscribers.** While the port view says no running subscriber
//! holds the source's history (`history_unheld`), the slot keeps at most
//! `stoppedHistoryLimitBytes` of WAL behind the server's WAL end. Beyond
//! it, feedback confirms the oldest WAL this run has handled as released.
//! The slot's confirmed position records the release: a returning
//! subscriber behind it is told its history is gone and takes a new
//! snapshot or fails, and the source itself resumes there.

use crate::rows::RowEmission;
use crate::whole::WholeEmission;
use anyhow::{Context, Result};
use drasi_contracts::pause::{PauseGate, PauseState};
use drasi_contracts::reconnect::BackoffPolicy;
use drasi_contracts::{OutputEnvelope, SourceProgressUpdates, SourceTransactionError, StreamId};
use drasi_postgres_common::{
    decoder::PgOutputDecoder,
    protocol::BackendMessage,
    replication::{
        checkpoint, connect, ensure_binding, ensure_retained, is_transient, rows::row_checkpoint,
        slot_positions, source_binding, start_streaming, validate_retention, Connection, Decoded,
        PostgresTransactionConfig, Transactions,
    },
    types::StandbyStatusUpdate,
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};

/// Offset of the WAL payload in an XLogData (`w`) message: the tag plus
/// start, end and send-time fields.
const XLOG_DATA_HEADER: usize = 25;
/// Length of a primary keepalive (`k`) message: the tag, WAL end, send time
/// and reply-requested flag.
const KEEPALIVE_LEN: usize = 18;
/// Offset of the keepalive's reply-requested flag.
const KEEPALIVE_REPLY: usize = 17;
/// First reconnect backoff ceiling; doubles per attempt.
const RECONNECT_BASE: Duration = Duration::from_millis(250);
/// Largest reconnect backoff ceiling.
const RECONNECT_MAX: Duration = Duration::from_secs(30);
/// Least quiet time before a progress record, as for the MySQL and SQL
/// Server sources.
pub(crate) const IDLE_PROGRESS: Duration = Duration::from_secs(30);

/// The single progress owner's updates and the reset generation the worker
/// started under.
pub(crate) struct WorkerProgress {
    pub updates: Box<dyn SourceProgressUpdates>,
    pub generation: u64,
}

impl WorkerProgress {
    async fn changed(&mut self) -> Result<()> {
        self.updates.changed().await
    }
}

/// The output a worker produces.
pub(crate) enum Emission {
    Rows(RowEmission),
    Whole(WholeEmission),
}

pub(crate) struct Worker {
    pub connection: Option<Connection>,
    pub stream: StreamId,
    pub transactions: Transactions,
    pub progress: WorkerProgress,
    pub confirmed: u64,
    pub next_feedback: Instant,
    pub config: PostgresTransactionConfig,
    pub emission: Emission,
    /// Outputs waiting for the channel, in order.
    pub queue: VecDeque<OutputEnvelope>,
    pub last_emission: Instant,
    pub idle_progress: Duration,
    pub pause: PauseGate,
    /// Live `reconnectBudgetMs`; `0` disables reconnection.
    pub reconnect_budget_ms: Arc<AtomicU64>,
    /// The server's WAL end, as its last message reported it.
    pub wal_end: u64,
    /// The WAL this run released while every subscriber was stopped: the
    /// slot confirmed it beyond the port view.
    pub released: u64,
}

impl Worker {
    fn paused(&self) -> bool {
        self.pause.is_pause_requested()
    }

    /// Whether reading may stop here: between transactions, or while a row
    /// transaction streams.
    fn at_boundary(&self) -> bool {
        !self.transactions.in_transaction()
            || matches!(&self.emission, Emission::Rows(rows) if rows.at_boundary())
    }

    fn assembly_deadline(&self) -> Option<Instant> {
        match &self.emission {
            Emission::Rows(rows) => rows.deadline(),
            Emission::Whole(whole) => whole.deadline(),
        }
    }

    /// Whether a progress record is due: nothing is queued and no output has
    /// been emitted for `idle_progress`.
    fn idle_due(&self) -> bool {
        self.queue.is_empty() && self.last_emission.elapsed() >= self.idle_progress
    }

    pub async fn feedback(&mut self) -> Result<()> {
        let snapshot = self.progress.updates.snapshot()?;
        anyhow::ensure!(
            snapshot.failure.is_none(),
            "PostgreSQL consumer progress is fenced"
        );
        anyhow::ensure!(
            snapshot.reset_generation == self.progress.generation,
            "PostgreSQL consumer was reset; explicit source reconstruction is required"
        );
        let next = if snapshot.ready {
            match &self.emission {
                Emission::Rows(rows) => rows.confirmed(&snapshot, &self.transactions)?,
                Emission::Whole(_) => checkpoint(
                    &snapshot,
                    &self.transactions.source,
                    self.transactions.binding,
                )?,
            }
        } else {
            None
        };
        // Feedback follows the port view's confirmation only: the oldest
        // position its active subscribers saved, so a stopped subscriber
        // holds no WAL. It can be beyond what this run emitted (a sibling's
        // position saved before a restart), which every active subscriber
        // has handled. A slot's confirmation never moves back, so a lower
        // view keeps the feedback where it is.
        if let Some(next) = next.filter(|next| *next > self.confirmed) {
            self.confirmed = next;
        }
        // A coordinated source's returning subscribers each learn from a
        // copy of the slot whether their history is still retained.
        if snapshot.ready && snapshot.history_unheld && self.transactions.managed_slot.is_some() {
            self.release_stopped_history();
        }
        let io_deadline = Instant::now() + self.config.timeout();
        let assembly_deadline = self.assembly_deadline();
        let deadline = assembly_deadline.map_or(io_deadline, |deadline| deadline.min(io_deadline));
        let result = tokio::time::timeout_at(
            deadline,
            self.connection
                .as_mut()
                .context("PostgreSQL connection is not open")?
                .send_standby_status(StandbyStatusUpdate {
                    write_lsn: self.confirmed,
                    flush_lsn: self.confirmed,
                    apply_lsn: self.confirmed,
                    reply_requested: false,
                }),
        )
        .await;
        if result.is_err() && assembly_deadline.is_some_and(|deadline| deadline <= Instant::now()) {
            return Err(SourceTransactionError::Deadline.into());
        }
        result.context("PostgreSQL feedback timed out")??;
        self.next_feedback = Instant::now() + self.config.feedback_interval();
        Ok(())
    }

    /// While every subscriber is stopped, keep at most
    /// `stoppedHistoryLimitBytes` of WAL behind the server's WAL end: confirm
    /// the oldest handled WAL beyond it as released. Only WAL this run has
    /// handled (every commit at or below the decoder's cursor) is released.
    fn release_stopped_history(&mut self) {
        let Some(keep_from) = self
            .wal_end
            .checked_sub(self.config.stopped_history_limit_bytes)
        else {
            return;
        };
        let target = keep_from.min(self.transactions.resume);
        if target <= self.confirmed {
            return;
        }
        log::warn!(
            "PostgreSQL source {}: every subscriber is stopped and the slot keeps more than {} bytes of WAL; \
             releasing WAL before {}. A subscriber that returns behind it takes a new snapshot or fails",
            self.transactions.source,
            self.config.stopped_history_limit_bytes,
            drasi_postgres_common::connection::format_lsn(target)
        );
        self.confirmed = target;
        self.released = target;
    }

    /// Streams until a permanent failure. A transport failure reconnects at
    /// the committed cursor with jittered exponential backoff until
    /// `reconnectBudgetMs` is spent.
    pub async fn run(&mut self, sender: mpsc::Sender<OutputEnvelope>) -> Result<()> {
        loop {
            let error = match self.run_connected(sender.clone()).await {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            let budget = match self.reconnect_budget_ms.load(Ordering::Relaxed) {
                0 => return Err(error),
                millis => Duration::from_millis(millis),
            };
            if !is_transient(&error) {
                return Err(error);
            }
            self.connection.take();
            let mut backoff =
                BackoffPolicy::with_budget(RECONNECT_BASE, RECONNECT_MAX, budget).start();
            let mut failure = error;
            loop {
                let Some(delay) = backoff.next_delay() else {
                    return Err(failure.context("PostgreSQL reconnect budget exhausted"));
                };
                let attempt = backoff.attempt();
                log::warn!(
                    "PostgreSQL connection interrupted; reconnect attempt {attempt} in {delay:?}: {failure:#}"
                );
                self.idle(delay).await;
                match tokio::time::timeout(self.config.timeout(), self.reopen()).await {
                    Ok(Ok(())) => {
                        log::info!("PostgreSQL replication reconnected after {attempt} attempt(s)");
                        break;
                    }
                    Ok(Err(error)) if is_transient(&error) => failure = error,
                    Ok(Err(error)) => return Err(error),
                    Err(elapsed) => {
                        failure =
                            anyhow::Error::new(elapsed).context("PostgreSQL reconnect timed out")
                    }
                }
            }
        }
    }

    /// Sleeps without a connection, acknowledging any pause meanwhile:
    /// nothing is read or emitted while reconnecting.
    async fn idle(&mut self, delay: Duration) {
        let until = Instant::now() + delay;
        loop {
            self.pause.sync();
            tokio::select! {
                _ = tokio::time::sleep_until(until) => return,
                _ = self.pause.changed() => {}
            }
        }
    }

    /// Reopens replication at the committed cursor, after a transport
    /// failure. Output after the cursor is replayed; consumers deduplicate by
    /// their committed positions, as after a restart. Queued output is
    /// dropped.
    async fn reopen(&mut self) -> Result<()> {
        use drasi_postgres_common::replication::rows::RowPosition;
        let progress = self.progress.updates.snapshot()?;
        anyhow::ensure!(
            progress.ready
                && progress.failure.is_none()
                && progress.reset_generation == self.progress.generation,
            "PostgreSQL progress owner is not ready for safe reconnection"
        );
        let (resume, floor, position) = if matches!(self.emission, Emission::Rows(_)) {
            let position = row_checkpoint(
                &progress,
                &self.transactions.source,
                self.transactions.binding,
            )?;
            let floor = position
                .as_ref()
                .map_or(self.confirmed, RowPosition::resume_floor);
            let resume = position
                .as_ref()
                .map_or(floor, |position| position.commit_lsn);
            (resume, floor, position)
        } else {
            let committed = checkpoint(
                &progress,
                &self.transactions.source,
                self.transactions.binding,
            )?
            .unwrap_or(self.confirmed);
            (committed, committed, None)
        };
        // The view's oldest position is never before what it confirmed,
        // unless this run released the history before it while every
        // subscriber was stopped: replication then resumes at the release.
        let (resume, floor, position) = if floor < self.confirmed && self.released > floor {
            (self.confirmed, self.confirmed, None)
        } else {
            anyhow::ensure!(
                floor >= self.confirmed,
                "PostgreSQL committed cursor moved backwards"
            );
            (resume, floor, position)
        };
        let mut connection = connect(&self.config).await?;
        validate_retention(&mut connection, &self.config).await?;
        let (keys, binding) = source_binding(
            &mut connection,
            &self.config,
            &self.transactions.source,
            &self.stream,
        )
        .await?;
        ensure_binding(self.transactions.binding, binding)?;
        let (retained, slot_confirmed) = slot_positions(&mut connection, &self.config).await?;
        ensure_retained(retained, slot_confirmed, resume, floor)?;
        start_streaming(&mut connection, &self.config, resume).await?;
        let decoder = PgOutputDecoder::strict(self.config.max_protocol_bytes);
        self.queue.clear();
        match &mut self.emission {
            Emission::Rows(rows) => {
                let partial = position
                    .as_ref()
                    .is_some_and(|position| !position.complete());
                self.transactions
                    .restart(decoder, keys, decoder_resume(resume, partial)?);
                // Replayed partial rows report at least what the slot
                // already confirmed, below their commit.
                let previous = position
                    .as_ref()
                    .map_or(floor, RowPosition::feedback_lsn)
                    .max(slot_confirmed.min(floor))
                    .max(self.confirmed.min(floor));
                rows.rewind(position, previous);
            }
            Emission::Whole(whole) => {
                self.transactions.restart(decoder, keys, resume);
                whole.rewind();
            }
        }
        self.connection = Some(connection);
        self.next_feedback = Instant::now();
        Ok(())
    }

    /// Final feedback for a Drain stop, then an orderly protocol close.
    /// Failures are logged: the cursor is already committed by the host.
    pub async fn drain(&mut self) {
        let timeout = self.config.timeout();
        if self.connection.is_none() {
            return;
        }
        if let Err(error) = tokio::time::timeout(timeout, self.feedback())
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            log::debug!("PostgreSQL final feedback was not sent: {error:#}");
        }
        if let Some(connection) = self.connection.take() {
            let _ = tokio::time::timeout(timeout, connection.close()).await;
        }
    }

    /// Applies one pgoutput message.
    fn handle(&mut self, payload: &[u8]) -> Result<()> {
        let Some(decoded) = self.transactions.decode(payload)? else {
            return Ok(());
        };
        let idle = self.idle_due();
        let transactions = &self.transactions;
        match (decoded, &mut self.emission) {
            (Decoded::Begin(info), Emission::Rows(rows)) => rows.begin(&info)?,
            (Decoded::Begin(_), Emission::Whole(whole)) => whole.begin()?,
            (Decoded::Changes(changes), Emission::Rows(rows)) => {
                rows.push(changes, transactions, &mut self.queue)?
            }
            (Decoded::Changes(changes), Emission::Whole(whole)) => whole.push(changes)?,
            (Decoded::Commit(info), Emission::Rows(rows)) => {
                rows.commit(&info, idle, transactions, &mut self.queue)?
            }
            (Decoded::Commit(info), Emission::Whole(whole)) => {
                if let Some(envelope) = whole.commit(
                    info.commit_lsn,
                    info.commit_timestamp,
                    idle,
                    transactions.binding,
                    transactions.managed_slot.as_deref(),
                )? {
                    self.queue.push_back(envelope);
                }
            }
        }
        Ok(())
    }

    /// A keepalive reports the server's WAL end: every commit before it has
    /// been sent. While idle, commit the range up to it as a progress record.
    fn keepalive(&mut self, wal_end: u64) -> Result<()> {
        let Some(lsn) = wal_end.checked_sub(1) else {
            return Ok(());
        };
        if self.transactions.in_transaction() || lsn <= self.transactions.resume || !self.idle_due()
        {
            return Ok(());
        }
        let timestamp = chrono::Utc::now();
        let envelope = match &mut self.emission {
            Emission::Rows(rows) => rows.progress(lsn, timestamp, &self.transactions)?,
            Emission::Whole(whole) => whole.progress(
                lsn,
                timestamp,
                self.transactions.binding,
                self.transactions.managed_slot.as_deref(),
            )?,
        };
        self.transactions.advance(lsn);
        self.queue.push_back(envelope);
        Ok(())
    }

    async fn run_connected(&mut self, sender: mpsc::Sender<OutputEnvelope>) -> Result<()> {
        loop {
            if let Emission::Whole(whole) = &mut self.emission {
                whole.check_deadline()?;
            }
            if self
                .assembly_deadline()
                .is_some_and(|deadline| deadline <= Instant::now())
            {
                return Err(SourceTransactionError::Deadline.into());
            }
            let boundary = self.at_boundary();
            // Only a boundary acknowledges a pause; elsewhere the worker
            // finishes the open transaction first.
            let paused = if boundary {
                self.pause.sync() == PauseState::Paused
            } else {
                self.paused()
            };
            // Park at a boundary while paused. Feedback continues so the
            // server's wal_sender_timeout does not disconnect us.
            if boundary && paused {
                tokio::select! {
                    _ = tokio::time::sleep_until(self.next_feedback) => self.feedback().await?,
                    changed = self.progress.changed() => {
                        changed?;
                        self.feedback().await?;
                    }
                    _ = self.pause.changed() => {}
                }
                continue;
            }
            if !self.queue.is_empty() && !paused {
                tokio::select! {
                    permit = sender.reserve() => {
                        permit.context("PostgreSQL output closed")?
                            .send(self.queue.pop_front().context("queued PostgreSQL output")?);
                        self.last_emission = Instant::now();
                    }
                    _ = tokio::time::sleep_until(self.next_feedback) => self.feedback().await?,
                    changed = self.progress.changed() => {
                        changed?;
                        self.feedback().await?;
                    }
                    _ = self.pause.changed() => {}
                }
                continue;
            }
            let deadline = self.assembly_deadline();
            // At a boundary, a pause request interrupts the read so the next
            // loop parks without waiting for WAL or feedback.
            tokio::select! {
                biased;
                _ = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => return Err(SourceTransactionError::Deadline.into()),
                _ = self.pause.pause_requested(), if boundary => {}
                _ = tokio::time::sleep_until(self.next_feedback) => self.feedback().await?,
                changed = self.progress.changed() => {
                    changed?;
                    self.feedback().await?;
                }
                message = self.connection.as_mut().context("PostgreSQL connection is not open")?.read_replication_message() => {
                    match message? {
                        BackendMessage::CopyData(data) => match data.first() {
                            Some(b'w') => {
                                anyhow::ensure!(data.len() > XLOG_DATA_HEADER, "truncated PostgreSQL XLogData");
                                let mut wal_end = [0; 8];
                                wal_end.copy_from_slice(&data[9..17]);
                                self.wal_end = self.wal_end.max(u64::from_be_bytes(wal_end));
                                self.handle(&data[XLOG_DATA_HEADER..])?;
                            }
                            Some(b'k') => {
                                anyhow::ensure!(data.len() == KEEPALIVE_LEN && data[KEEPALIVE_REPLY] <= 1, "invalid PostgreSQL keepalive");
                                let mut wal_end = [0; 8];
                                wal_end.copy_from_slice(&data[1..9]);
                                let wal_end = u64::from_be_bytes(wal_end);
                                self.wal_end = self.wal_end.max(wal_end);
                                self.keepalive(wal_end)?;
                                if data[KEEPALIVE_REPLY] == 1 { self.feedback().await?; }
                            }
                            _ => anyhow::bail!("unknown PostgreSQL CopyData frame"),
                        },
                        BackendMessage::NoticeResponse(notice) => log::info!("PostgreSQL: {}", notice.message),
                        BackendMessage::ErrorResponse(error) => return Err(anyhow::Error::new(error).context("PostgreSQL replication failed")),
                        message => anyhow::bail!("unexpected PostgreSQL replication message: {message:?}"),
                    }
                }
            }
        }
    }
}

/// The decoder skips commits at or below its resume position; a partial
/// row cursor must replay its own commit.
pub(crate) fn decoder_resume(resume: u64, partial: bool) -> Result<u64> {
    if partial {
        resume
            .checked_sub(1)
            .context("invalid partial PostgreSQL cursor")
    } else {
        Ok(resume)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_cursors_replay_their_commit() {
        assert_eq!(decoder_resume(10, false).unwrap(), 10);
        assert_eq!(decoder_resume(10, true).unwrap(), 9);
        assert!(decoder_resume(0, true).is_err());
    }
}
