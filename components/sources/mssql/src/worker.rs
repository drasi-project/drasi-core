// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The polling worker: one per activation. It owns one SQL Server session
//! (reused across polls), reads bounded CDC pages after its read cursor and
//! emits their changes, one envelope at a time, into a capacity-one channel
//! that `next` drains.
//!
//! - **Pause** is honoured at a page boundary: never while a query is in
//!   flight. The worker then acknowledges, holds any queued changes and reads
//!   nothing until Resume. A reconnecting worker acknowledges a pause and
//!   reopens nothing until Resume.
//! - **Stop** abandons a query in flight at once, in both modes, and drops
//!   its connection: a read blocked on an unresponsive server never holds
//!   the stop (Tiberius cannot send a TDS ATTENTION, so SQL Server ends the
//!   request when it notices the closed connection). The read cursor has not
//!   moved, so nothing is lost. An idle `Drain` closes the session
//!   gracefully; `Abort` cancels the task.
//! - **Reconnect:** a transport failure (by type or SQL Server error number)
//!   drops the session and reconnects with jittered backoff until
//!   `reconnectBudgetMs` is spent (each reopen bounded by the connect and
//!   command timeouts; nothing reopens while paused), revalidating the
//!   binding, then resumes at
//!   the read cursor. Everything before that cursor is already queued in
//!   this worker, so nothing is lost or replayed; after a restart the source
//!   resumes at the progress owner's committed cursor instead. Typed
//!   permanent failures never reconnect.
//! - **Progress:** the source's progress is its port view, which confirms
//!   the oldest position its active subscribers saved. Its numbering starts
//!   above the view's reserved floor; the worker follows the confirmation
//!   through its subscription, and a failed, reset or regressed view fails
//!   the source. A stopped or restarting subscriber neither fails nor holds
//!   the source; a returning one catches up on its own session
//!   (`drasi_mssql_common::cdc::catch_up`), never through this worker.
//! - **Progress records:** a start whose owner has no cursor and that
//!   resolves an origin (`startPosition: current`) first emits a
//!   progress-only record there and holds every change until the owner has
//!   committed a cursor, so the origin is durable before anything is
//!   published. While the selected tables are idle, an empty page's boundary
//!   is emitted as a progress record at most once per `idle_progress`
//!   interval, so committed cursors follow CDC retention instead of
//!   stranding at the last change.

use crate::progress::Owner;
use anyhow::{Context, Result};
use drasi_contracts::pause::{PauseGate, PauseState};
use drasi_contracts::{
    reconnect::{reconnect_loop, Reconnect, ReconnectStatus, Reconnection},
    ComponentId, GraphChangeCodec, OutputEnvelope, PortId, SourceProgressUpdates, StreamId,
};
use drasi_mssql_common::cdc::{
    error::is_transient, CdcConnector, CdcSession, CdcSettings, Change, Cursor, Poller,
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch};

/// What the worker should do when the host stops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shutdown {
    Running,
    Drain,
    Abort,
}

/// Least time between two idle progress records.
pub(crate) const IDLE_PROGRESS: Duration = Duration::from_secs(30);

/// State shared by the component, its worker and its schema reader.
pub(crate) struct Shared {
    /// The live settings; in-place updates change the polling fields.
    pub settings: RwLock<CdcSettings>,
    /// The last logical sequence allocated, across activations.
    pub sequence: AtomicU64,
}

/// One queued emission.
pub(crate) enum Output {
    Change(Change),
    /// A progress-only record at a position that holds no further change.
    Progress(Cursor),
}

impl Shared {
    pub(crate) fn settings(&self) -> Result<CdcSettings> {
        Ok(self
            .settings
            .read()
            .map_err(|_| anyhow::anyhow!("SQL Server settings lock poisoned"))?
            .clone())
    }
}

pub(crate) struct Worker {
    pub source: ComponentId,
    pub stream: StreamId,
    pub connector: Arc<dyn CdcConnector>,
    pub session: Option<Box<dyn CdcSession>>,
    pub poller: Poller,
    pub shared: Arc<Shared>,
    /// The owner's committed progress, followed across the activation.
    pub progress: Box<dyn SourceProgressUpdates>,
    pub owner: Owner,
    /// The read cursor: everything at or before it is queued or emitted.
    /// `None` reads from each capture instance's retained minimum.
    pub cursor: Option<Cursor>,
    pub queue: VecDeque<Output>,
    /// Holds polling until the owner has committed a cursor (after an origin
    /// record).
    pub holding: bool,
    /// The last position emitted, change or progress record.
    pub emitted: Option<Cursor>,
    pub last_emission: tokio::time::Instant,
    pub idle_progress: Duration,
    pub pause: PauseGate,
    pub shutdown: watch::Receiver<Shutdown>,
    pub port: PortId,
}

impl Worker {
    fn stopping(&self) -> bool {
        *self.shutdown.borrow() != Shutdown::Running
    }

    /// Runs until Stop (`Ok`) or a permanent failure.
    pub(crate) async fn run(&mut self, sender: mpsc::Sender<OutputEnvelope>) -> Result<()> {
        loop {
            if self.stopping() {
                return Ok(());
            }
            // The loop top is a page boundary: acknowledge any pause here.
            if self.pause.sync() == PauseState::Paused {
                tokio::select! {
                    _ = self.pause.changed() => {}
                    _ = self.shutdown.changed() => {}
                }
                continue;
            }
            if !self.queue.is_empty() {
                tokio::select! {
                    biased;
                    _ = self.shutdown.changed() => {}
                    _ = self.pause.pause_requested() => {}
                    permit = sender.reserve() => {
                        let permit = permit.context("SQL Server output closed")?;
                        let output = self.queue.pop_front().context("queued SQL Server change")?;
                        permit.send(self.encode(output)?);
                    }
                }
                continue;
            }
            let snapshot = self.progress.snapshot()?;
            let observation = self.owner.observe(&snapshot)?;
            let settings = self.shared.settings()?;
            if self.holding {
                if observation.committed.is_none() {
                    self.idle(settings.poll_interval()).await;
                    continue;
                }
                self.holding = false;
                log::info!("SQL Server progress owner committed the origin; streaming changes");
            }
            let Some(polled) = self.until_stopped(|worker| worker.poll(&settings)).await else {
                // The abandoned query's connection is out of step: drop it.
                self.session = None;
                return Ok(());
            };
            match polled {
                Ok(page) => {
                    if page.changes.is_empty() {
                        if self.idle_progress_due(&page.boundary)? {
                            self.queue
                                .push_back(Output::Progress(page.boundary.clone()));
                        } else {
                            self.idle(settings.poll_interval()).await;
                        }
                    } else {
                        self.queue
                            .extend(page.changes.into_iter().map(Output::Change));
                    }
                    self.cursor = Some(page.boundary);
                }
                Err(error) => {
                    let reconnection = Reconnection {
                        database: "SQL Server",
                        budget: settings.reconnect_budget(),
                        reopen_timeout: settings
                            .connect_timeout()
                            .saturating_add(settings.command_timeout()),
                        deliberate: false,
                    };
                    let reconnected = self
                        .until_stopped(|worker| reconnect_loop(worker, error, reconnection))
                        .await;
                    if reconnected.transpose()?.is_none() {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Runs `work` unless Stop arrives first, which drops it (and any query
    /// it has in flight) and returns `None`.
    async fn until_stopped<'a, T, F>(
        &'a mut self,
        work: impl FnOnce(&'a mut Self) -> F,
    ) -> Option<T>
    where
        F: std::future::Future<Output = T> + 'a,
    {
        let mut shutdown = self.shutdown.clone();
        tokio::select! {
            biased;
            _ = shutdown.wait_for(|mode| *mode != Shutdown::Running) => None,
            value = work(self) => Some(value),
        }
    }

    async fn poll(&mut self, settings: &CdcSettings) -> Result<drasi_mssql_common::cdc::Poll> {
        if self.session.is_none() {
            self.session = Some(self.connector.connect().await?);
        }
        let session = self
            .session
            .as_mut()
            .context("SQL Server session is not open")?;
        self.poller
            .poll(session.as_mut(), settings, self.cursor.as_ref())
            .await
    }

    /// Sleeps for `delay`, returning early on a pause request or Stop.
    async fn idle(&mut self, delay: Duration) {
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = self.pause.pause_requested() => {}
            _ = self.shutdown.changed() => {}
        }
    }

    /// Opens a session and revalidates the catalog binding.
    async fn reopen(&mut self) -> Result<()> {
        let settings = self.shared.settings()?;
        let mut session = self.connector.connect().await?;
        self.poller
            .refresh(session.as_mut(), &settings, true)
            .await?;
        self.session = Some(session);
        Ok(())
    }

    /// Closes the session gracefully after a Drain stop.
    pub(crate) async fn close(&mut self, timeout: Duration) {
        if let Some(session) = self.session.take() {
            match tokio::time::timeout(timeout, session.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::debug!("SQL Server session close failed: {error:#}"),
                Err(_) => log::debug!("SQL Server session close timed out"),
            }
        }
    }

    /// Whether an empty page's `boundary` should be committed: it is past
    /// the last emitted position and the selected tables have been quiet for
    /// at least `idle_progress`.
    fn idle_progress_due(&self, boundary: &Cursor) -> Result<bool> {
        if self.last_emission.elapsed() < self.idle_progress {
            return Ok(false);
        }
        Ok(match &self.emitted {
            Some(emitted) => boundary.compare(emitted)? == std::cmp::Ordering::Greater,
            None => true,
        })
    }

    fn encode(&mut self, output: Output) -> Result<OutputEnvelope> {
        let sequence = self
            .shared
            .sequence
            .fetch_add(1, Ordering::AcqRel)
            .checked_add(1)
            .context("SQL Server sequence exhausted")?;
        self.last_emission = tokio::time::Instant::now();
        match output {
            Output::Change(change) => {
                self.emitted = Some(change.position.clone());
                envelope(&self.source, &self.stream, &self.port, sequence, change)
            }
            Output::Progress(cursor) => {
                let envelope =
                    progress_envelope(&self.source, &self.stream, &self.port, sequence, &cursor)?;
                self.emitted = Some(cursor);
                Ok(envelope)
            }
        }
    }
}

impl Reconnect for Worker {
    fn pause_gate(&mut self) -> &mut PauseGate {
        &mut self.pause
    }

    fn is_transient(&self, error: &anyhow::Error) -> bool {
        is_transient(error)
    }

    async fn disconnect(&mut self) {
        // Dropping the session closes a connection whose state is unknown.
        self.session = None;
    }

    async fn reopen(&mut self) -> Result<()> {
        Worker::reopen(self).await
    }

    fn report(&mut self, status: ReconnectStatus) {
        let source = &self.source;
        match status {
            ReconnectStatus::Reconnecting(error) => {
                log::warn!("SQL Server source {source} is reconnecting: {error}")
            }
            ReconnectStatus::Ready => log::info!("SQL Server source {source} is streaming"),
        }
    }
}

/// Encodes a progress-only record at `cursor`.
pub(crate) fn progress_envelope(
    source: &ComponentId,
    stream: &StreamId,
    port: &PortId,
    sequence: u64,
    cursor: &Cursor,
) -> Result<OutputEnvelope> {
    Ok(OutputEnvelope {
        execution_context: drasi_contracts::telemetry::ExecutionContext::current(),
        port: port.clone(),
        envelope: GraphChangeCodec::encode_source_progress(
            source,
            stream.clone(),
            sequence,
            cursor.encode()?.into(),
            chrono::Utc::now(),
        )?,
    })
}

/// Encodes one change with its CDC position and, for updates and deletes,
/// its full before image.
pub(crate) fn envelope(
    source: &ComponentId,
    stream: &StreamId,
    port: &PortId,
    sequence: u64,
    change: Change,
) -> Result<OutputEnvelope> {
    Ok(OutputEnvelope {
        execution_context: drasi_contracts::telemetry::ExecutionContext::current(),
        port: port.clone(),
        envelope: change.encode(source, stream, sequence)?,
    })
}
